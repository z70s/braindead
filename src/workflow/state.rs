//! One atomic, private catalog per game. Each task holds only the original
//! hashes of paths changed since it started, so concurrent tasks can share
//! the catalog without moving each other's baseline.
use super::changes::{Catalog, Session};
use crate::{Store, library::require_single_link};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const STATE: &str = "state-v1.json";
const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    owner: String,
    pub files: Catalog,
    pub tasks: BTreeMap<String, Session>,
}

pub(super) struct Locked {
    dir: PathBuf,
    _lock: File,
    previous: Option<blake3::Hash>,
}

fn plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn directory(dir: &Path) -> Result<()> {
    let m = dir.symlink_metadata()?;
    ensure!(
        m.is_dir() && plain(&m) && dir.canonicalize()? == dir,
        "Unsafe workflow storage"
    );
    Ok(())
}

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) => {
            ensure!(
                m.is_file() && plain(&m) && path.canonicalize()? == path,
                "Unsafe workflow file"
            );
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn open(path: &Path, lock: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).create(lock).truncate(false).write(lock);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    require_single_link(&file)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && plain(&meta) && exists(path)?,
        "Unsafe workflow file"
    );
    Ok(file)
}

impl Locked {
    pub fn load(store: &Store) -> Result<(Self, State)> {
        let dir = store.auxiliary("workflow")?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir)?;
        directory(&dir)?;
        let path = dir.join("workflow.lock");
        exists(&path)?;
        let lock = open(&path, true)?;
        lock.lock().context("Cannot lock private workflow state")?;
        directory(&dir)?;
        let path = dir.join(STATE);
        let owner = blake3::hash(store.root.as_os_str().as_encoded_bytes()).to_string();
        let mut previous = None;
        let state = if exists(&path)? {
            let file = open(&path, false)?;
            let mut raw = Vec::new();
            file.take(MAX_BYTES + 1).read_to_end(&mut raw)?;
            ensure!(raw.len() as u64 <= MAX_BYTES, "Workflow state too large");
            let state: State =
                serde_json::from_slice(&raw).context("Invalid private workflow state")?;
            ensure!(
                state.owner == owner,
                "Workflow state belongs to another game"
            );
            state.validate()?;
            previous = Some(blake3::hash(&raw));
            state
        } else {
            State {
                owner,
                files: Catalog::new(),
                tasks: BTreeMap::new(),
            }
        };
        Ok((
            Self {
                dir,
                _lock: lock,
                previous,
            },
            state,
        ))
    }

    pub fn first(&self) -> bool {
        self.previous.is_none()
    }

    pub fn save(&self, state: &State) -> Result<()> {
        let raw = serde_json::to_vec(state)?;
        ensure!(raw.len() as u64 <= MAX_BYTES, "Workflow state too large");
        if self.previous == Some(blake3::hash(&raw)) {
            return Ok(());
        }
        directory(&self.dir)?;
        let path = self.dir.join(STATE);
        exists(&path)?;
        let mut temp = NamedTempFile::new_in(&self.dir)?;
        temp.write_all(&raw)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }
}
