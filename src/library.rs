//! Local library shared by assets and styles. ACLs are separate from note
//! scopes: nothing here is committed to a game or shared by default.
use crate::store::Store;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
};

fn project(root: &Path) -> String {
    // Match the existing private note and index identity.
    blake3::hash(root.as_os_str().as_encoded_bytes())
        .to_hex()
        .to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    Private,
    Project,
    Global,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Access {
    owner: String,
    scope: Scope,
    grants: BTreeSet<String>,
}

impl Access {
    pub fn new(store: &Store, scope: Option<&str>) -> Result<Self> {
        ensure!(store.ready(), "Run braindead init first");
        let scope = match scope.unwrap_or("private") {
            "private" => Scope::Private,
            "project" => Scope::Project,
            _ => bail!("Use private or project. Sharing requires a separate grant"),
        };
        Ok(Self {
            owner: project(&store.root),
            scope,
            grants: BTreeSet::new(),
        })
    }

    pub fn scope(&self) -> &'static str {
        match self.scope {
            Scope::Private => "private",
            Scope::Project => "project",
            Scope::Global => "global",
        }
    }

    pub fn owned(&self, store: &Store) -> bool {
        store.ready() && self.owner == project(&store.root)
    }

    pub fn visible(&self, store: &Store) -> bool {
        self.owned(store)
            || (store.ready()
                && match self.scope {
                    Scope::Private => false,
                    Scope::Project => self.grants.contains(&project(&store.root)),
                    Scope::Global => true,
                })
    }

    pub fn grant(&mut self, store: &Store, data: &Value) -> Result<()> {
        ensure!(
            self.owned(store),
            "Only the owner can share library records"
        );
        ensure!(
            !matches!(self.scope, Scope::Private),
            "Private records cannot be shared"
        );
        ensure!(
            data.as_object().is_some_and(|o| o.len() == 1),
            "Specify exactly one grant"
        );
        if data["global"] == true {
            self.scope = Scope::Global;
            self.grants.clear();
            return Ok(());
        }
        let target = Path::new(
            data["project"]
                .as_str()
                .context("Specify an absolute project path or global=true")?,
        );
        ensure!(target.is_absolute(), "Specify an absolute project path");
        let target = target.canonicalize()?;
        ensure!(target != store.root, "Already the owner");
        let game = Store::open_in(&target, false, Some(store.local_home().to_owned()))?;
        ensure!(
            game.ready() && game.root == target,
            "Specify an initialized game root"
        );
        ensure!(
            matches!(self.scope, Scope::Project),
            "Already shared globally"
        );
        self.grants.insert(project(&target));
        Ok(())
    }
}

fn plain(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also rejects junctions.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

/// Check the open file itself. A regular directory entry can still alias
/// sensitive data elsewhere on the same volume through a hard link.
pub(crate) fn require_single_link(file: &File) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(file.metadata()?.nlink() == 1, "Refusing a hard-linked file");
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: File owns the live handle for this synchronous call, and
        // info is an initialized, exclusively borrowed Win32 output buffer.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        ensure!(info.nNumberOfLinks == 1, "Refusing a hard-linked file");
    }
    Ok(())
}

fn directory(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && plain(&meta) && path.canonicalize()? == path,
        "Unsafe directory"
    );
    Ok(())
}

fn make_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(e) = builder.recursive(false).create(path)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    directory(path)
}

/// Hold one lock across read-modify-write, including checks of linked records.
pub(crate) struct Library {
    root: PathBuf,
    _lock: File,
}

impl Library {
    pub fn open(store: &Store) -> Result<Self> {
        ensure!(store.ready(), "Run braindead init before using the library");
        let home = store.local_home();
        ensure!(
            !store.root.starts_with(home),
            "Keep projects outside library storage"
        );
        fs::create_dir_all(home)?;
        directory(home)?;
        let root = home.join("library");
        make_dir(&root)?;
        let lock = root.join(".lock");
        match fs::symlink_metadata(&lock) {
            Ok(meta) => ensure!(plain(&meta) && meta.is_file(), "Unsafe library lock"),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock)?;
        require_single_link(&file)?;
        file.lock()?;
        Ok(Self { root, _lock: file })
    }

    pub fn dir(&self, name: &str) -> Result<PathBuf> {
        ensure!(
            !name.is_empty() && name.bytes().all(|c| c.is_ascii_lowercase() || c == b'-'),
            "Invalid library area"
        );
        let path = self.root.join(name);
        make_dir(&path)?;
        Ok(path)
    }
}

// Use portable components even on Unix. Reject drive paths, alternate streams,
// Windows device aliases and hidden project metadata on every platform.
fn game_file(store: &Store, path: &str) -> Result<PathBuf> {
    ensure!(store.ready(), "Run braindead init first");
    let mut out = store.root.clone();
    let mut parts = path.split(['/', '\\']).peekable();
    while let Some(part) = parts.next() {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let reserved = matches!(
            stem.as_str(),
            "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s));
        ensure!(
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with([' ', '.'])
                && !part.contains([':', '<', '>', '|', '"', '*', '?'])
                && !part.chars().any(char::is_control)
                && !reserved,
            "Use a safe, project-relative file path"
        );
        out.push(part);
        if parts.peek().is_some() {
            directory(&out)?;
            ensure!(
                !out.join(".braindead").try_exists()?,
                "Use the nested game as the project root"
            );
        }
    }
    Ok(out)
}

pub(crate) fn input_path(store: &Store, path: &str) -> Result<PathBuf> {
    let file = game_file(store, path)?;
    let meta = fs::symlink_metadata(&file)?;
    ensure!(
        plain(&meta) && meta.is_file() && file.canonicalize()? == file,
        "Unsafe input file"
    );
    Ok(file)
}

/// Callers must still use create_new or persist_noclobber for the final write.
pub(crate) fn output_path(store: &Store, path: &str) -> Result<PathBuf> {
    let file = game_file(store, path)?;
    match fs::symlink_metadata(&file) {
        Ok(_) => bail!("Destination already exists"),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(file),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_owner_can_share_project_records_with_real_initialized_games() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let open = |p: &Path, init| Store::open_in(p, init, Some(home.path().to_owned()));
        let owner = open(root.path(), true)?;
        let mut private = Access::new(&owner, None)?;
        assert!(private.grant(&owner, &json!({"global":true})).is_err());
        assert!(Access::new(&owner, Some("global")).is_err());
        let mut shared = Access::new(&owner, Some("project"))?;
        let grant = json!({"project":other.path()});
        assert!(shared.grant(&owner, &grant).is_err());
        let target = open(other.path(), true)?;
        assert!(!shared.visible(&target));
        shared.grant(&owner, &grant)?;
        assert!(shared.visible(&target) && !shared.owned(&target));
        assert!(!private.visible(&target));
        assert!(shared.grant(&target, &json!({"global":true})).is_err());
        let third = tempfile::tempdir()?;
        let third = open(third.path(), true)?;
        assert!(!shared.visible(&third));
        shared.grant(&owner, &json!({"global":true}))?;
        assert!(shared.visible(&third));
        Ok(())
    }

    #[test]
    fn hard_links_are_rejected_on_the_open_handle() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("original");
        fs::write(&path, b"example")?;
        let file = File::open(&path)?;
        require_single_link(&file)?;
        fs::hard_link(&path, temp.path().join("alias"))?;
        assert!(require_single_link(&file).is_err());
        Ok(())
    }

    #[test]
    fn paths_reject_traversal_links_and_existing_destinations() -> Result<()> {
        let home = tempfile::tempdir()?;
        let game = tempfile::tempdir()?;
        let store = Store::open_in(game.path(), true, Some(home.path().to_owned()))?;
        for path in [
            "../other",
            "a\\..\\b",
            "C:\\a",
            "/root",
            ".git/config",
            ".braindead/x",
            "NUL.png",
            "a:stream",
            "aux ",
            "foo//b",
            "a.",
            "",
        ] {
            assert!(output_path(&store, path).is_err(), "{path}");
        }
        let path = output_path(&store, "safe.png")?;
        fs::write(&path, b"example")?;
        assert_eq!(input_path(&store, "safe.png")?, path);
        assert!(output_path(&store, "safe.png").is_err());
        fs::create_dir_all(game.path().join("other/.braindead"))?;
        fs::write(game.path().join("other/private.png"), b"private")?;
        assert!(input_path(&store, "other/private.png").is_err());
        assert!(output_path(&store, "other/new.png").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(home.path(), game.path().join("link"))?;
            assert!(output_path(&store, "link/a").is_err());
            std::os::unix::fs::symlink(home.path(), home.path().join("library"))?;
            assert!(Library::open(&store).is_err());
        }
        Ok(())
    }
}
