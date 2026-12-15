//! Bound every file access to the selected game or its separate private cache.
//! A path obtained from a stored catalog gets exactly the same checks as a new one.
use super::{Store, adapters};
use anyhow::{Result, ensure};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

const MARKER_BYTES: usize = 256 * 1024;
pub(super) const MAX_DEPTH: usize = 32;

pub(super) fn allowed(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with(['.', '$'])
        || name.ends_with(['.', ' '])
        || name.contains(['\\', '/', ':', '*', '?', '<', '>', '|', '"'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or("").trim_end();
    !matches!(
        stem,
        "node_modules"
            | "target"
            | "packages"
            | "serverpackages"
            | "devpackages"
            | "vendor"
            | "dist"
            | "build"
            | "out"
            | "logs"
            | "cache"
            | "__pycache__"
            | "trash"
            | "backups"
            | "private"
            | "personal"
            | "userdata"
            | "playerdata"
            | "con"
            | "prn"
            | "aux"
            | "nul"
            | "conin$"
            | "conout$"
            | "thumbs"
            | "env"
            | "id_rsa"
            | "id_ed25519"
            | "key"
            | "keys"
            | "cookie"
            | "cookies"
    ) && ![
        "secret",
        "password",
        "passwd",
        "credential",
        "apikey",
        "api_key",
        "api-key",
        "privatekey",
        "access_token",
        "authtoken",
        "securitytoken",
        "signingkey",
        "roblosecurity",
    ]
    .iter()
    .any(|key| lower.contains(key))
        && !stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
}

pub(super) fn relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && path.split('/').count() <= MAX_DEPTH
        && path.split('/').all(allowed)
}

pub(super) fn plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject reparse points, hidden and system entries including junctions.
        if meta.file_attributes() & 0x406 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn directory(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir() && plain(&meta) && path.canonicalize()? == path,
        "Unsafe directory"
    );
    Ok(())
}

pub(super) fn marker_name(path: &str) -> bool {
    [".project.json", ".project.jsonc"].iter().any(|suffix| {
        path.as_bytes()[path.len().saturating_sub(suffix.len())..]
            .eq_ignore_ascii_case(suffix.as_bytes())
    })
}

fn separate(store: &Store) -> Result<()> {
    let root = &store.root;
    let home = store.local_home();
    ensure!(
        root.is_absolute()
            && root.parent().is_some()
            && home.is_absolute()
            && !home.starts_with(root)
            && !root.starts_with(home),
        "Keep game and local data separate"
    );
    directory(root)
}

pub(super) fn marker(store: &Store) -> Result<String> {
    separate(store)?;
    project_marker(&store.root)
}

#[cfg(not(windows))]
fn marker_files(root: &Path, nested_dir: bool) -> Result<Vec<String>> {
    let mut markers = Vec::new();
    for (n, item) in fs::read_dir(root)?.enumerate() {
        ensure!(
            n < super::MAX_ENTRIES,
            "Too many root entries for project recognition"
        );
        let entry = item?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if nested_dir {
            ensure!(!nested(root, name), "Select the nested game separately");
        } else if marker_name(name) {
            ensure!(markers.len() < 2, "Ambiguous project markers");
            markers.push(name.to_owned());
        }
    }
    Ok(markers)
}

/// Ask the filesystem for marker candidates directly. A warm lookup of a
/// known file in a flat game should not materialize thousands of sibling names.
#[cfg(windows)]
fn marker_files(root: &Path, nested_dir: bool) -> Result<Vec<String>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindFirstFileW, FindNextFileW, WIN32_FIND_DATAW,
    };
    struct Search(HANDLE);
    impl Drop for Search {
        fn drop(&mut self) {
            // SAFETY: this guard exclusively owns a valid FindFirstFileW handle.
            unsafe { FindClose(self.0) };
        }
    }
    if nested_dir {
        for key in [".git", ".braindead"] {
            ensure!(
                root.join(key)
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == ErrorKind::NotFound),
                "Select the nested game separately"
            );
        }
    }
    let pattern: Vec<_> = root
        .join("*.project.json*")
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: pattern is a live NUL-terminated UTF-16 string and data is
    // writable for the entire synchronous call.
    let handle = unsafe { FindFirstFileW(pattern.as_ptr(), &mut data) };
    if handle == INVALID_HANDLE_VALUE {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
            return Ok(Vec::new());
        }
        return Err(error.into());
    }
    let search = Search(handle);
    let mut markers = Vec::new();
    for _ in 0..super::MAX_ENTRIES {
        let len = data
            .cFileName
            .iter()
            .position(|&x| x == 0)
            .unwrap_or(data.cFileName.len());
        let name = String::from_utf16(&data.cFileName[..len])?;
        if nested_dir {
            ensure!(!nested(root, &name), "Select the nested game separately");
        } else if marker_name(&name) {
            ensure!(markers.len() < 2, "Ambiguous project markers");
            markers.push(name);
        }
        // SAFETY: search still owns the live search handle, and data is an
        // exclusively borrowed output buffer.
        if unsafe { FindNextFileW(search.0, &mut data) } == 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                return Ok(markers);
            }
            return Err(error.into());
        }
    }
    anyhow::bail!("Too many root entries for project recognition")
}

pub(super) fn project_marker(root: &Path) -> Result<String> {
    let mut markers = Vec::new();
    let mut rojo = 0;
    for name in marker_files(root, false)? {
        ensure!(
            allowed(&name) && markers.len() < 2,
            "Ambiguous project markers"
        );
        if !name.eq_ignore_ascii_case("renium.project.jsonc") {
            rojo += 1;
        }
        let bytes = read_file(&root.join(&name), MARKER_BYTES, false)?.0;
        ensure!(
            adapters::marker(&name, &bytes),
            "Invalid Roblox project marker"
        );
        markers.push((name, blake3::hash(&bytes).to_hex().to_string()));
    }
    ensure!(
        !markers.is_empty() && rojo <= 1,
        "Use one unambiguous Roblox game root"
    );
    markers.sort();
    Ok(blake3::hash(&serde_json::to_vec(&markers)?)
        .to_hex()
        .to_string())
}

/// Only inspect a small set of direct child directory names and their project
/// markers. Never open game content or infer permission to merge sibling roots.
pub(super) fn choices(store: &Store) -> Result<Vec<String>> {
    separate(store)?;
    let root = &store.root;
    for key in ["HOME", "USERPROFILE"] {
        if let Some(home) = std::env::var_os(key) {
            ensure!(
                Path::new(&home).canonicalize().ok().as_ref() != Some(root),
                "Select a project directory"
            );
        }
    }
    let mut projects = Vec::new();
    let mut dirs = vec![(root.to_owned(), String::new())];
    let mut seen = 0;
    while let Some((base, prefix)) = dirs.pop() {
        for item in fs::read_dir(base)?.take(128) {
            let entry = item?;
            let component = entry.file_name();
            let Some(name) = component.to_str() else {
                continue;
            };
            if !allowed(name) || !entry.file_type()?.is_dir() {
                continue;
            }
            let path = entry.path();
            if directory(&path).is_err() {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            if rel.len() > 128 {
                continue;
            }
            seen += 1;
            if seen > 48 {
                break;
            }
            let mut found = false;
            for sub in fs::read_dir(&path)?.take(48) {
                if sub?.file_name().to_str().is_some_and(marker_name) {
                    found = true;
                    break;
                }
            }
            if found && project_marker(&path).is_ok() {
                projects.push(rel);
            } else if !found
                && prefix.is_empty()
                && matches!(
                    name.to_ascii_lowercase().as_str(),
                    "games" | "projects" | "places" | "experiences"
                )
            {
                dirs.push((path, rel));
            }
        }
        if seen > 48 {
            break;
        }
    }
    projects.sort();
    Ok(projects)
}

pub(crate) fn nested(dir: &Path, name: &str) -> bool {
    name.eq_ignore_ascii_case(".braindead")
        || name.eq_ignore_ascii_case(".git")
        || (marker_name(name)
            && !read_file(&dir.join(name), MARKER_BYTES, false)
                .is_ok_and(|(bytes, _)| adapters::fragment(name, &bytes)))
}

pub(crate) fn check_ancestors(root: &Path, rel: &str) -> Result<()> {
    check_once(root, rel, &mut std::collections::BTreeSet::new())
}

fn check_once(
    root: &Path,
    rel: &str,
    verified: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<()> {
    if rel.is_empty() {
        return Ok(());
    }
    let mut path = root.to_path_buf();
    for name in rel.split('/') {
        path.push(name);
        if verified.contains(&path) {
            continue;
        }
        marker_files(&path, true)?;
        verified.insert(path.clone());
    }
    Ok(())
}

pub(super) fn folder(root: &Path, rel: &str) -> Result<PathBuf> {
    if rel.is_empty() {
        return Ok(root.to_owned());
    }
    ensure!(relative(rel), "Use a safe project-relative directory");
    let mut cur = root.to_owned();
    for part in rel.split('/') {
        cur.push(part);
        directory(&cur)?;
        marker_files(&cur, true)?;
    }
    Ok(cur)
}

pub(super) fn input(
    root: &Path,
    rel: &str,
    max: usize,
    verified: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<(Vec<u8>, u64)> {
    ensure!(relative(rel), "Unsafe source path");
    let (parent, leaf) = rel.rsplit_once('/').unwrap_or(("", rel));
    let dir = folder(root, parent)?;
    check_once(root, parent, verified)?;
    read_file(&dir.join(leaf), max, true)
}

pub(super) fn read_file(path: &Path, max: usize, prefix: bool) -> Result<(Vec<u8>, u64)> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file()
            && plain(&meta)
            && (prefix || meta.len() <= max as u64)
            && path.canonicalize()? == path,
        "Unsafe or oversized file"
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    crate::library::require_single_link(&file)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file()
            && plain(&opened)
            && opened.len() == meta.len()
            && path.canonicalize()? == path,
        "Source changed while opening"
    );
    let want = opened.len().min(max as u64);
    let mut bytes = Vec::with_capacity(want as usize);
    (&file).take(want).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    ensure!(
        bytes.len() as u64 == want
            && after.len() == opened.len()
            && opened.modified().ok() == after.modified().ok(),
        "Source changed while reading"
    );
    Ok((bytes, opened.len()))
}

fn make_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(e) = builder.create(path)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    directory(path)
}

pub(super) struct Cache {
    dir: PathBuf,
    pub(super) owner: String,
}

impl Cache {
    pub(super) fn stamp(&self, name: &str) -> Option<u128> {
        self.dir
            .join(name)
            .symlink_metadata()
            .ok()?
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_nanos())
    }

    pub(super) fn open(store: &Store, write: bool) -> Result<Self> {
        let home = store.local_home();
        let owner = blake3::hash(store.root.as_os_str().as_encoded_bytes())
            .to_hex()
            .to_string();
        let base = home.join("onboard");
        let dir = base.join(&owner);
        let mut missing = Vec::new();
        for path in home.ancestors() {
            match path.symlink_metadata() {
                Ok(_) => {
                    // The store canonicalizes the closest existing ancestor.
                    ensure!(path.canonicalize()? == path, "Unsafe data directory");
                    break;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => missing.push(path),
                Err(e) => return Err(e.into()),
            }
        }
        if write {
            for path in missing.into_iter().rev() {
                make_dir(path)?;
            }
        }
        for path in [home, &base, &dir] {
            if write {
                make_dir(path)?;
            } else if path.try_exists()? {
                directory(path)?;
            }
        }
        Ok(Self { dir, owner })
    }

    pub(super) fn read(&self, name: &str, max: usize) -> Result<Option<Vec<u8>>> {
        let path = self.dir.join(name);
        match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
            Ok(_) => Ok(Some(read_file(&path, max, false)?.0)),
        }
    }

    pub(super) fn lock(&self) -> Result<File> {
        directory(&self.dir)?;
        let path = self.dir.join("lock");
        match path.symlink_metadata() {
            Ok(m) => ensure!(m.is_file() && plain(&m), "Invalid catalog lock"),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        crate::library::require_single_link(&file)?;
        file.try_lock().map_err(|error| {
            let message = match &error {
                std::fs::TryLockError::WouldBlock => "Catalog busy",
                std::fs::TryLockError::Error(e) if e.kind() == ErrorKind::Unsupported => {
                    "Catalog locking is not supported on this filesystem"
                }
                _ => "Cannot lock private catalog",
            };
            anyhow::Error::new(error).context(message)
        })?;
        Ok(file)
    }

    pub(super) fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        directory(&self.dir)?;
        let path = self.dir.join(name);
        match path.symlink_metadata() {
            Ok(m) => ensure!(m.is_file() && plain(&m), "Unsafe private catalog"),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let mut temp = NamedTempFile::new_in(&self.dir)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }
}
