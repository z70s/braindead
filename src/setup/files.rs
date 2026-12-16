//! Transactional file helper for the opt-in project-local setup.
//!
//! Every path is absolute and lies below either the chosen game root or the
//! private data home. Symbolic links, junctions, other reparse points and
//! hard-linked files are refused, current content must equal what the caller
//! previewed, unchanged files are never written, and a failed commit puts
//! every touched file and created directory back the way it found them.

use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeSet;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

/// Absolute path, expected current bytes (`None` when the file must be
/// missing) and new bytes (`None` removes the file).
pub(super) type Change = (PathBuf, Option<Vec<u8>>, Option<Vec<u8>>);

/// Upper bound for every file read or written here.
const MAX_FILE: u64 = 2 * 1024 * 1024;

#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[cfg(test)]
thread_local! {
    /// Makes `apply` fail before the work item with this index.
    static FAIL_AT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Read a file below `base` without creating anything. A missing base,
/// directory or file yields `None`; anything unsafe is an error.
pub(super) fn read(base: &Path, path: &Path) -> Result<Option<Vec<u8>>> {
    Ok(inspect(base, path)?.map(|(bytes, _)| bytes))
}

/// Open the private setup lock without reading its contents. On Windows,
/// even a read of an empty file can fail while another process has it locked.
pub(super) fn lock(base: &Path, path: &Path, create: bool) -> Result<Option<fs::File>> {
    let chain = parents(base, path)?;
    for dir in std::iter::once(base).chain(chain.iter().map(PathBuf::as_path)) {
        if !directory(dir)? {
            return Ok(None);
        }
    }
    let missing = match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file() && plain(&meta) && visible(&meta) && meta.len() == 0,
                "Unsafe setup lock"
            );
            false
        }
        Err(e) if e.kind() == ErrorKind::NotFound && create => true,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(missing);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if missing && e.kind() == ErrorKind::AlreadyExists => {
            return lock(base, path, false);
        }
        Err(e) => return Err(e.into()),
    };
    crate::library::require_single_link(&file)?;
    file.lock()?;
    let opened = file.metadata()?;
    let entry = fs::symlink_metadata(path)?;
    ensure!(
        opened.is_file()
            && plain(&opened)
            && visible(&opened)
            && opened.len() == 0
            && plain(&entry)
            && same(&entry, &opened)
            && path.canonicalize()? == path,
        "Unsafe setup lock"
    );
    Ok(Some(file))
}

/// Apply all `changes` and create `dirs` atomically as far as the file
/// system allows: either everything is in place afterwards or everything
/// that was touched is restored.
pub(super) fn commit(
    root: &Path,
    private: &Path,
    changes: Vec<Change>,
    dirs: &[PathBuf],
) -> Result<()> {
    ensure!(
        root.is_absolute() && private.is_absolute(),
        "Setup paths must be absolute"
    );
    ensure!(
        directory(root)?,
        "The game root {} does not exist",
        root.display()
    );
    let outer = pending(private)?;

    let mut needed = BTreeSet::new();
    let mut need_private = false;
    for dir in dirs {
        let base = base_of(root, private, dir)?;
        if dir == base {
            need_private |= base == private;
            continue;
        }
        needed.extend(parents(base, dir)?);
        needed.insert(dir.clone());
    }

    let mut seen = BTreeSet::new();
    let mut work = Vec::new();
    for (path, old, new) in changes {
        let base = base_of(root, private, &path)?;
        let chain = parents(base, &path)?;
        ensure!(
            seen.insert(path.clone()),
            "{} is listed twice",
            path.display()
        );
        for bytes in [&old, &new].into_iter().flatten() {
            ensure!(
                bytes.len() as u64 <= MAX_FILE,
                "{} would exceed 2 MiB",
                path.display()
            );
        }
        let current = inspect(base, &path)?;
        ensure!(
            current.as_ref().map(|(bytes, _)| bytes) == old.as_ref(),
            "{} changed since it was previewed; nothing was written",
            path.display()
        );
        if old == new {
            continue;
        }
        let meta = current.map(|(_, meta)| meta);
        if let Some(meta) = &meta {
            ensure!(
                !meta.permissions().readonly(),
                "{} is read-only; nothing was written",
                path.display()
            );
        }
        if new.is_some() {
            needed.extend(chain);
            need_private |= base == private;
        }
        work.push(Item {
            private: base == private,
            path,
            meta,
            old,
            new,
        });
    }

    // A file must not stand where a directory or another file is expected.
    for path in &seen {
        ensure!(
            !needed.iter().any(|dir| dir.starts_with(path))
                && !seen
                    .iter()
                    .any(|other| other != path && other.starts_with(path)),
            "{} is both a file and a directory in this setup",
            path.display()
        );
    }

    let mut create: Vec<PathBuf> = Vec::new();
    if need_private || needed.iter().any(|dir| dir.starts_with(private)) {
        create.extend(outer.iter().cloned());
    }
    for dir in &needed {
        if (create.iter().any(|missing| dir.starts_with(missing)) || !directory(dir)?)
            && !create.contains(dir)
        {
            create.push(dir.clone());
        }
    }
    if work.is_empty() && create.is_empty() {
        return Ok(());
    }
    owned(&work)?;

    let mut journal = Journal::default();
    if let Err(error) = apply(&create, private, &work, &mut journal) {
        let problems = journal.undo();
        if problems.is_empty() {
            return Err(error.context("Setup failed and was rolled back"));
        }
        return Err(error.context(format!(
            "Setup failed and the rollback is incomplete: {}",
            problems.join("; ")
        )));
    }
    journal.finish()
}

struct Item {
    path: PathBuf,
    private: bool,
    meta: Option<Metadata>,
    old: Option<Vec<u8>>,
    new: Option<Vec<u8>>,
}

/// One applied file step: the original moved aside and/or new bytes written.
struct Done {
    path: PathBuf,
    backup: Option<PathBuf>,
    written: Option<Vec<u8>>,
}

impl Done {
    fn revert(&self) -> Result<()> {
        if let Some(new) = &self.written {
            let current = load(&self.path)?;
            ensure!(
                current.as_ref().map(|(bytes, _)| bytes) == Some(new),
                "changed again during setup, left in place{}",
                self.kept()
            );
            fs::remove_file(&self.path)?;
        }
        if let Some(backup) = &self.backup {
            match fs::symlink_metadata(&self.path) {
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Ok(_) => bail!("occupied by another file{}", self.kept()),
                Err(e) => return Err(e.into()),
            }
            fs::rename(backup, &self.path)?;
        }
        Ok(())
    }

    fn kept(&self) -> String {
        match &self.backup {
            Some(backup) => format!("; the original is kept at {}", backup.display()),
            None => String::new(),
        }
    }
}

#[derive(Default)]
struct Journal {
    dirs: Vec<PathBuf>,
    files: Vec<Done>,
}

impl Journal {
    fn undo(&mut self) -> Vec<String> {
        let mut problems = Vec::new();
        for done in self.files.drain(..).rev() {
            if let Err(e) = done.revert() {
                problems.push(format!("{}: {e:#}", done.path.display()));
            }
        }
        for dir in self.dirs.drain(..).rev() {
            if let Err(e) = fs::remove_dir(&dir) {
                problems.push(format!("{}: {e}", dir.display()));
            }
        }
        problems
    }

    fn finish(self) -> Result<()> {
        // A retained backup may contain private settings. Make its location
        // explicit if cleanup fails after a successful transaction.
        let mut retained = Vec::new();
        for done in &self.files {
            if let Some(backup) = &done.backup
                && let Err(error) = fs::remove_file(backup)
                && error.kind() != ErrorKind::NotFound
            {
                retained.push(format!("{} ({error})", backup.display()));
            }
        }
        #[cfg(unix)]
        {
            let parents: BTreeSet<&Path> =
                self.files.iter().filter_map(|d| d.path.parent()).collect();
            for parent in parents {
                if let Ok(dir) = fs::File::open(parent) {
                    let _ = dir.sync_all();
                }
            }
        }
        ensure!(
            retained.is_empty(),
            "Setup completed but private backups remain at {}",
            retained.join(", ")
        );
        Ok(())
    }
}

fn apply(create: &[PathBuf], private: &Path, work: &[Item], journal: &mut Journal) -> Result<()> {
    for dir in create {
        make_dir(
            dir,
            dir.starts_with(private) || private.starts_with(dir),
            journal,
        )?;
    }
    for (index, item) in work.iter().enumerate() {
        #[cfg(test)]
        ensure!(FAIL_AT.with(|f| f.get()) != Some(index), "Injected failure");
        #[cfg(not(test))]
        let _ = index;
        let parent = item.path.parent().context("Setup file without a parent")?;
        ensure!(directory(parent)?, "Missing directory {}", parent.display());
        let mut done = Done {
            path: item.path.clone(),
            backup: None,
            written: None,
        };
        if let Some(old) = &item.old {
            let name = item
                .path
                .file_name()
                .context("Setup file without a name")?
                .to_string_lossy();
            let backup = parent.join(format!(
                ".{name}.braindead-{}.bak",
                uuid::Uuid::new_v4().simple()
            ));
            #[cfg(windows)]
            if let Some(new) = &item.new {
                if let Err(error) = replace_preserving_acl(parent, &item.path, &backup, new) {
                    // ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 can leave only
                    // the backup. Enroll it in the normal rollback.
                    if backup.symlink_metadata().is_ok() {
                        done.backup = Some(backup);
                        journal.files.push(done);
                    }
                    return Err(error);
                }
                done.written = Some(new.clone());
            }
            if done.written.is_none() {
                fs::rename(&item.path, &backup)
                    .with_context(|| format!("Cannot move {} aside", item.path.display()))?;
            }
            let replaced = done.written.is_some();
            done.backup = Some(backup.clone());
            journal.files.push(done);
            // Compare what was actually moved, not what was read earlier.
            let moved = load(&backup)?;
            ensure!(
                moved.as_ref().map(|(bytes, _)| bytes) == Some(old),
                "{} changed during setup",
                item.path.display()
            );
            if replaced {
                continue;
            }
        } else {
            journal.files.push(done);
        }
        if let Some(new) = &item.new {
            write_new(parent, &item.path, new, item.meta.as_ref(), item.private)?;
            if let Some(last) = journal.files.last_mut() {
                last.written = Some(new.clone());
            }
        }
    }
    #[cfg(test)]
    ensure!(
        FAIL_AT.with(|f| f.get()) != Some(work.len()),
        "Injected failure"
    );
    Ok(())
}

#[cfg(windows)]
fn replace_preserving_acl(parent: &Path, path: &Path, backup: &Path, new: &[u8]) -> Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".braindead-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    temp.write_all(new)?;
    temp.as_file().sync_all()?;
    let replacement = temp.into_temp_path();
    let from = wide(&replacement);
    let to = wide(path);
    let save = wide(backup);
    // SAFETY: all three buffers are NUL-terminated, distinct sibling paths
    // alive throughout this synchronous call. Flags zero require successful
    // ACL merging. The two reserved pointer parameters must be null.
    let ok = unsafe {
        ReplaceFileW(
            to.as_ptr(),
            from.as_ptr(),
            save.as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error()).with_context(|| {
            format!(
                "Cannot replace {} while preserving its access rights",
                path.display()
            )
        });
    }
    Ok(())
}

fn write_new(
    parent: &Path,
    path: &Path,
    bytes: &[u8],
    original: Option<&Metadata>,
    private: bool,
) -> Result<()> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".braindead-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !private && original.is_none() {
            // Shared project files follow the user's umask like any new file.
            builder.permissions(fs::Permissions::from_mode(0o666));
        }
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut temp = builder
        .tempfile_in(parent)
        .with_context(|| format!("Cannot write in {}", parent.display()))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    #[cfg(unix)]
    {
        if let Some(meta) = original {
            temp.as_file().set_permissions(meta.permissions())?;
        }
    }
    #[cfg(not(unix))]
    let _ = original;
    temp.persist_noclobber(path)
        .map_err(|e| e.error)
        .with_context(|| format!("Cannot write {}", path.display()))?;
    Ok(())
}

fn make_dir(path: &Path, private: bool, journal: &mut Journal) -> Result<()> {
    let parent = path.parent().context("Setup directory without a parent")?;
    ensure!(directory(parent)?, "Missing directory {}", parent.display());
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let mut builder = builder;
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        if private {
            builder.mode(0o700);
        }
    }
    #[cfg(not(unix))]
    let _ = private;
    match builder.create(path) {
        Ok(()) => journal.dirs.push(path.to_path_buf()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => {
            return Err(e).with_context(|| format!("Cannot create {}", path.display()));
        }
    }
    ensure!(directory(path)?, "Unsafe directory {}", path.display());
    Ok(())
}

/// Existing files must belong to the current user, so that replacing them
/// cannot hand their ownership over.
fn owned(work: &[Item]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !work.iter().any(|item| item.meta.is_some()) {
            return Ok(());
        }
        let me = tempfile::tempfile()?.metadata()?.uid();
        for item in work {
            if let Some(meta) = &item.meta {
                ensure!(
                    meta.uid() == me,
                    "{} belongs to another user; nothing was written",
                    item.path.display()
                );
            }
        }
    }
    #[cfg(not(unix))]
    let _ = work;
    Ok(())
}

fn inspect(base: &Path, path: &Path) -> Result<Option<(Vec<u8>, Metadata)>> {
    let chain = parents(base, path)?;
    for dir in std::iter::once(base).chain(chain.iter().map(PathBuf::as_path)) {
        if !directory(dir)? {
            return Ok(None);
        }
    }
    load(path)
}

/// Read a plain, single-linked file of at most 2 MiB.
fn load(path: &Path) -> Result<Option<(Vec<u8>, Metadata)>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("Cannot inspect {}", path.display())),
    };
    ensure!(
        meta.is_file() && plain(&meta) && visible(&meta),
        "Refusing {}: not a plain file",
        path.display()
    );
    ensure!(
        meta.len() <= MAX_FILE,
        "{} is larger than 2 MiB",
        path.display()
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Open a swapped-in link itself instead of its target.
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("Cannot open {}", path.display()))?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file() && plain(&opened) && visible(&opened) && same(&meta, &opened),
        "{} changed while it was read",
        path.display()
    );
    crate::library::require_single_link(&file)
        .with_context(|| format!("Refusing {}", path.display()))?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_FILE,
        "{} is larger than 2 MiB",
        path.display()
    );
    Ok(Some((bytes, opened)))
}

/// `Ok(false)` when missing; an error when present but not a plain,
/// canonical directory.
fn directory(path: &Path) -> Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("Cannot inspect {}", path.display())),
    };
    ensure!(
        meta.is_dir() && plain(&meta) && path.canonicalize()? == path,
        "Unsafe directory {}",
        path.display()
    );
    Ok(true)
}

/// Missing ancestors of the private home including itself, outermost first.
/// The closest existing ancestor must be a plain canonical directory.
fn pending(private: &Path) -> Result<Vec<PathBuf>> {
    ensure!(
        private
            .components()
            .all(|c| !matches!(c, Component::CurDir | Component::ParentDir)),
        "Unsafe private data directory"
    );
    let mut missing = Vec::new();
    for path in private.ancestors() {
        if directory(path)? {
            missing.reverse();
            return Ok(missing);
        }
        missing.push(path.to_path_buf());
    }
    bail!("Unsafe private data directory")
}

fn base_of<'a>(root: &'a Path, private: &'a Path, path: &Path) -> Result<&'a Path> {
    [root, private]
        .into_iter()
        .filter(|base| path.starts_with(base))
        .max_by_key(|base| base.components().count())
        .with_context(|| {
            format!(
                "{} lies outside the game and the private data directory",
                path.display()
            )
        })
}

/// Directories strictly between `base` and `path`, outermost first.
fn parents(base: &Path, path: &Path) -> Result<Vec<PathBuf>> {
    ensure!(
        base.is_absolute() && path.is_absolute(),
        "Setup paths must be absolute"
    );
    ensure!(
        base.components()
            .all(|c| !matches!(c, Component::CurDir | Component::ParentDir)),
        "Unsafe setup base {}",
        base.display()
    );
    let rest = path
        .strip_prefix(base)
        .ok()
        .with_context(|| format!("{} lies outside {}", path.display(), base.display()))?;
    let parts: Vec<_> = rest.components().collect();
    ensure!(
        !parts.is_empty() && parts.iter().all(|c| matches!(c, Component::Normal(_))),
        "Unsafe setup path {}",
        path.display()
    );
    let mut current = base.to_path_buf();
    let mut dirs = Vec::new();
    for part in &parts[..parts.len() - 1] {
        current.push(part);
        dirs.push(current.clone());
    }
    Ok(dirs)
}

fn plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also covers junctions.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

/// Replacing a hidden or system file would silently drop that attribute.
fn visible(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x6 != 0 {
            return false;
        }
    }
    #[cfg(not(windows))]
    let _ = meta;
    true
}

fn same(before: &Metadata, opened: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != opened.dev() || before.ino() != opened.ino() {
            return false;
        }
    }
    before.len() == opened.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        private: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("game");
        fs::create_dir(&root).unwrap();
        Fixture {
            _dir: dir,
            root,
            private: base.join("home").join("data"),
        }
    }

    fn change(path: &Path, old: Option<&str>, new: Option<&str>) -> Change {
        (
            path.to_path_buf(),
            old.map(|s| s.as_bytes().to_vec()),
            new.map(|s| s.as_bytes().to_vec()),
        )
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn read_reports_missing_without_creating_anything() {
        let f = fixture();
        let receipt = f.private.join("setup").join("receipt.json");
        assert_eq!(read(&f.private, &receipt).unwrap(), None);
        assert_eq!(read(&f.root, &f.root.join("AGENTS.md")).unwrap(), None);
        assert!(!f.private.parent().unwrap().exists());
        assert!(names(&f.root).is_empty());
    }

    #[test]
    fn commit_creates_files_and_directories_then_skips_unchanged() {
        let f = fixture();
        let agents = f.root.join("AGENTS.md");
        let receipt = f.private.join("setup").join("receipt.json");
        let entries = f.root.join(".braindead").join("entries");
        commit(
            &f.root,
            &f.private,
            vec![
                change(&agents, None, Some("guide")),
                change(&receipt, None, Some("{}")),
            ],
            std::slice::from_ref(&entries),
        )
        .unwrap();
        assert_eq!(fs::read(&agents).unwrap(), b"guide");
        assert_eq!(read(&f.private, &receipt).unwrap().unwrap(), b"{}");
        assert!(entries.is_dir());
        assert_eq!(names(&f.root), [".braindead", "AGENTS.md"]);

        // An unchanged run must not write: a read-only file would refuse it.
        let mut perms = fs::metadata(&agents).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&agents, perms.clone()).unwrap();
        commit(
            &f.root,
            &f.private,
            vec![change(&agents, Some("guide"), Some("guide"))],
            std::slice::from_ref(&entries),
        )
        .unwrap();
        let err = commit(
            &f.root,
            &f.private,
            vec![change(&agents, Some("guide"), Some("other"))],
            &[],
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("read-only"));
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&agents, perms).unwrap();
        assert_eq!(fs::read(&agents).unwrap(), b"guide");
    }

    #[test]
    fn user_edits_block_the_whole_commit() {
        let f = fixture();
        let agents = f.root.join("AGENTS.md");
        let readme = f.root.join("README.md");
        fs::write(&agents, "user text").unwrap();
        let err = commit(
            &f.root,
            &f.private,
            vec![
                change(&readme, None, Some("new")),
                change(&agents, Some("old text"), Some("guide")),
            ],
            &[f.root.join(".braindead")],
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("changed since it was previewed"));
        assert_eq!(fs::read(&agents).unwrap(), b"user text");
        assert_eq!(names(&f.root), ["AGENTS.md"]);
        assert!(!f.private.parent().unwrap().exists());

        // A file the user created after the preview is not overwritten.
        let err = commit(
            &f.root,
            &f.private,
            vec![change(&agents, None, Some("guide"))],
            &[],
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("changed since it was previewed"));
        assert_eq!(fs::read(&agents).unwrap(), b"user text");
    }

    #[test]
    fn failure_after_several_changes_rolls_everything_back() {
        let f = fixture();
        let agents = f.root.join("AGENTS.md");
        let old = f.root.join("old.md");
        let hook = f.root.join(".claude").join("settings.json");
        let receipt = f.private.join("receipt.json");
        fs::write(&agents, "before").unwrap();
        fs::write(&old, "remove me").unwrap();
        let changes = || {
            vec![
                change(&agents, Some("before"), Some("after")),
                change(&hook, None, Some("{}")),
                change(&old, Some("remove me"), None),
                change(&receipt, None, Some("{}")),
            ]
        };
        let dirs = [f.root.join(".braindead").join("entries")];
        for at in 0..=4 {
            FAIL_AT.with(|c| c.set(Some(at)));
            let err = commit(&f.root, &f.private, changes(), &dirs).unwrap_err();
            FAIL_AT.with(|c| c.set(None));
            assert!(format!("{err:#}").contains("rolled back"), "{err:#}");
            assert_eq!(fs::read(&agents).unwrap(), b"before");
            assert_eq!(fs::read(&old).unwrap(), b"remove me");
            assert_eq!(names(&f.root), ["AGENTS.md", "old.md"]);
            assert!(!f.private.parent().unwrap().exists());
        }
        commit(&f.root, &f.private, changes(), &dirs).unwrap();
        assert_eq!(fs::read(&agents).unwrap(), b"after");
        assert!(!old.exists());
        assert_eq!(fs::read(&hook).unwrap(), b"{}");
        assert_eq!(names(&f.root), [".braindead", ".claude", "AGENTS.md"]);
        assert_eq!(names(&f.private), ["receipt.json"]);
    }

    #[test]
    fn hard_links_are_refused() {
        let f = fixture();
        let outside = f.root.parent().unwrap().join("secret.txt");
        fs::write(&outside, "secret").unwrap();
        let link = f.root.join("AGENTS.md");
        fs::hard_link(&outside, &link).unwrap();
        assert!(read(&f.root, &link).is_err());
        assert!(
            commit(
                &f.root,
                &f.private,
                vec![change(&link, Some("secret"), Some("x"))],
                &[],
            )
            .is_err()
        );
        assert_eq!(fs::read(&outside).unwrap(), b"secret");
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_in_the_file_or_its_parents_are_refused() {
        let f = fixture();
        let outside = f.root.parent().unwrap().join("elsewhere");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("a.md"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, f.root.join("linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("a.md"), f.root.join("b.md")).unwrap();
        assert!(read(&f.root, &f.root.join("linked").join("a.md")).is_err());
        assert!(read(&f.root, &f.root.join("b.md")).is_err());
        assert!(
            commit(
                &f.root,
                &f.private,
                vec![change(&f.root.join("linked").join("c.md"), None, Some("x"))],
                &[],
            )
            .is_err()
        );
        assert_eq!(names(&outside), ["a.md"]);
    }

    #[test]
    fn unsafe_paths_and_large_files_are_refused() {
        let f = fixture();
        let escape = f.root.join("..").join("x.md");
        assert!(read(&f.root, &escape).is_err());
        assert!(read(&f.root, &f.root).is_err());
        assert!(
            commit(
                &f.root,
                &f.private,
                vec![change(&escape, None, Some("x"))],
                &[]
            )
            .is_err()
        );
        let foreign = f.root.parent().unwrap().join("x.md");
        assert!(
            commit(
                &f.root,
                &f.private,
                vec![change(&foreign, None, Some("x"))],
                &[]
            )
            .is_err()
        );
        let big = vec![b'a'; MAX_FILE as usize + 1];
        let target = f.root.join("big.md");
        assert!(
            commit(
                &f.root,
                &f.private,
                vec![(target.clone(), None, Some(big.clone()))],
                &[]
            )
            .is_err()
        );
        fs::write(&target, &big).unwrap();
        assert!(read(&f.root, &target).is_err());
        let twice = vec![
            change(&f.root.join("a"), None, Some("x")),
            change(&f.root.join("a").join("b"), None, Some("y")),
        ];
        assert!(commit(&f.root, &f.private, twice, &[]).is_err());
        assert_eq!(names(&f.root), ["big.md"]);
    }
}
