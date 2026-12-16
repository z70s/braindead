//! Private observations of validated hook calls. The two latest events are
//! independent. They cannot establish client authorization or session identity.
use crate::{Store, library::require_single_link};
use anyhow::{Context, Result, ensure};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const MAX_BYTES: u64 = 1024;
const BEGIN: &str = "UserPromptSubmit";
const FINISH: &str = "Stop";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    binding: String,
    micros: i64,
    ok: bool,
    open_count: Option<u16>,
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
        "Unsafe activity storage"
    );
    Ok(())
}

// Reads and replacement checks reject redirected files and multiple names.
// A status request never creates storage, locks or temporary files.
fn existing(path: &Path) -> Result<Option<File>> {
    let m = match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    ensure!(
        m.is_file() && plain(&m) && m.len() <= MAX_BYTES,
        "Invalid hook receipt"
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    require_single_link(&file)?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && plain(&m) && path.canonicalize()? == path,
        "Unsafe hook receipt"
    );
    Ok(Some(file))
}

struct Binding {
    dir: PathBuf,
    host: String,
    key: blake3::Hasher,
}

impl Binding {
    fn new(store: &Store, host: &str, install: &str, exe: &Path) -> Result<Self> {
        ensure!(
            matches!(host, "claude" | "codex") && !install.is_empty(),
            "Invalid hook binding"
        );
        let exe = exe.canonicalize()?;
        ensure!(
            !store.root.starts_with(store.local_home()) && !exe.starts_with(&store.root),
            "Keep hook storage and executable separate from the game"
        );
        let dir = store.auxiliary("workflow")?;
        let mut key = blake3::Hasher::new();
        for field in [
            b"braindead-hook-v1".as_slice(),
            env!("CARGO_PKG_VERSION").as_bytes(),
            host.as_bytes(),
            install.as_bytes(),
            store.root.as_os_str().as_encoded_bytes(),
            exe.as_os_str().as_encoded_bytes(),
        ] {
            key.update(&(field.len() as u64).to_le_bytes());
            key.update(field);
        }
        // Include file identity and change time so an in-place replacement
        // cannot inherit receipts just by preserving its modification time.
        let file = File::open(&exe)?;
        let meta = file.metadata()?;
        ensure!(meta.is_file(), "Missing hook executable");
        key.update(&meta.len().to_le_bytes());
        key.update(
            &meta
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
                .to_le_bytes(),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            key.update(&meta.dev().to_le_bytes());
            key.update(&meta.ino().to_le_bytes());
            key.update(&meta.ctime().to_le_bytes());
            key.update(&meta.ctime_nsec().to_le_bytes());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            let change =
                crate::intel::index::file_change_time(&file).context("No executable stamp")?;
            key.update(&meta.creation_time().to_le_bytes());
            key.update(&change.to_le_bytes());
        }
        Ok(Self {
            dir,
            host: host.to_owned(),
            key,
        })
    }

    fn current(store: &Store, host: &str) -> Result<Option<Self>> {
        let Some(install) = crate::setup::binding(store, host)? else {
            return Ok(None);
        };
        Ok(Some(Self::new(
            store,
            host,
            &install,
            &std::env::current_exe()?,
        )?))
    }

    fn path(&self, event: &str) -> PathBuf {
        self.dir
            .join(format!("activity-v1-{}-{event}.json", self.host))
    }

    fn signature(&self, event: &str) -> String {
        self.key
            .clone()
            .update(event.as_bytes())
            .finalize()
            .to_string()
    }

    fn save(&self, event: &str, result: Option<&Value>) -> Result<()> {
        ensure!(matches!(event, BEGIN | FINISH), "Invalid hook event");
        let count = result
            .map(|r| {
                let codes = r["open"].as_array().context("Missing workflow checks")?;
                u16::try_from(codes.len()).context("Too many workflow checks")
            })
            .transpose()?;
        let receipt = Receipt {
            binding: self.signature(event),
            micros: Utc::now().timestamp_micros(),
            ok: result.is_some(),
            open_count: count,
        };
        // The workflow normally created this directory already. If execution
        // failed early, only create the bound private directory under its home.
        let home = self.dir.parent().context("No local home")?;
        directory(home)?;
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if let Err(e) = builder.recursive(false).create(&self.dir)
            && e.kind() != ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        directory(&self.dir)?;
        let path = self.path(event);
        drop(existing(&path)?);
        let mut temp = NamedTempFile::new_in(&self.dir)?;
        temp.write_all(&serde_json::to_vec(&receipt)?)?;
        temp.as_file().sync_all()?;
        directory(&self.dir)?;
        temp.persist(path)?;
        Ok(())
    }

    fn load(&self, event: &str, outdated: &mut bool) -> Result<Value> {
        let Some(file) = existing(&self.path(event))? else {
            return Ok(Value::Null);
        };
        let mut raw = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut raw)?;
        ensure!(raw.len() as u64 <= MAX_BYTES, "Oversized hook receipt");
        let receipt: Receipt = serde_json::from_slice(&raw)?;
        if receipt.binding != self.signature(event) {
            *outdated = true;
            return Ok(Value::Null);
        }
        let at = chrono::DateTime::from_timestamp_micros(receipt.micros)
            .context("Invalid event time")?;
        ensure!(
            receipt.ok == receipt.open_count.is_some() && at <= Utc::now(),
            "Invalid hook receipt"
        );
        Ok(json!({"at":at.to_rfc3339_opts(SecondsFormat::Micros,true),
            "ok":receipt.ok,"open_count":receipt.open_count}))
    }

    fn view(&self) -> Result<Value> {
        if !self.dir.try_exists()? {
            return Ok(empty("never"));
        }
        directory(&self.dir)?;
        let mut outdated = false;
        let begin = self.load(BEGIN, &mut outdated)?;
        let finish = self.load(FINISH, &mut outdated)?;
        let status = if begin["ok"] == false || finish["ok"] == false {
            "error"
        } else if begin["ok"] == true && finish["ok"] == true {
            "observed"
        } else if !begin.is_null() || !finish.is_null() {
            "partial"
        } else if outdated {
            "outdated"
        } else {
            "never"
        };
        Ok(json!({"status":status,"observed":status=="observed","begin":begin,"finish":finish}))
    }
}

fn empty(status: &str) -> Value {
    json!({"status":status,"observed":false,"begin":null,"finish":null})
}

pub(crate) fn inactive() -> Value {
    empty("not_configured")
}

pub(crate) fn status(store: &Store, host: &str) -> Value {
    match Binding::current(store, host) {
        Ok(Some(binding)) => binding.view().unwrap_or_else(|_| empty("unavailable")),
        Ok(None) => inactive(),
        Err(_) => empty("unavailable"),
    }
}

pub(super) fn record(store: &Store, host: &str, event: &str, result: Option<&Value>) -> Result<()> {
    if let Some(binding) = Binding::current(store, host)? {
        binding.save(event, result)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<(tempfile::TempDir, Store, PathBuf)> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("private-game-marker");
        fs::create_dir(&root)?;
        let store = Store::open_in(&root, true, Some(tmp.path().join("memory")))?;
        let exe = tmp.path().join("synthetic-adapter");
        fs::write(&exe, "fixture")?;
        Ok((tmp, store, exe))
    }

    #[test]
    fn status_is_read_only_and_an_unconfigured_command_is_not_an_observation() -> Result<()> {
        let (_tmp, store, exe) = fixture()?;
        let scope = Binding::new(&store, "codex", "install-key", &exe)?;
        assert_eq!(scope.view()?, empty("never"));
        assert_eq!(status(&store, "codex"), inactive());
        record(&store, "codex", BEGIN, Some(&json!({"open":[]})))?;
        assert!(!store.local_home().exists());
        assert!(!store.root.join(".codex").exists());
        Ok(())
    }

    #[test]
    fn events_are_independent_bounded_and_do_not_reveal_workflow_contents() -> Result<()> {
        let (_tmp, store, exe) = fixture()?;
        fs::create_dir(store.local_home())?;
        let scope = Binding::new(&store, "claude", "install-key", &exe)?;
        let result = json!({"task":"private-session","query":"private-prompt",
            "open":["tests_missing","private-signal"],"complete":false,
            "brief":{"memory":"private-note"}});
        scope.save(BEGIN, Some(&result))?;
        assert_eq!(scope.view()?["status"], "partial");
        scope.save(FINISH, Some(&result))?;
        let observed = scope.view()?;
        assert_eq!(observed["status"], "observed");
        assert_eq!(observed["observed"], true);
        assert_eq!(observed["finish"]["open_count"], 2);
        assert_eq!(observed["begin"]["ok"], true);
        for event in [BEGIN, FINISH] {
            let raw = fs::read_to_string(scope.path(event))?;
            assert!(raw.len() < 256);
            for value in [
                "private-",
                "tests_missing",
                "install-key",
                "synthetic-adapter",
            ] {
                assert!(!raw.contains(value) && !observed.to_string().contains(value));
            }
        }
        scope.save(FINISH, None)?;
        let failed = scope.view()?;
        assert_eq!(failed["status"], "error");
        assert_eq!(failed["observed"], false);
        assert_eq!(failed["begin"], observed["begin"]);
        assert_eq!(failed["finish"]["ok"], false);
        assert!(failed["finish"]["open_count"].is_null());
        assert!(scope.save("../invalid", None).is_err());
        assert_eq!(fs::read_dir(&scope.dir)?.count(), 2);
        Ok(())
    }

    #[test]
    fn receipts_do_not_cross_installs_hosts_games_or_binary_replacements() -> Result<()> {
        let (tmp, store, exe) = fixture()?;
        fs::create_dir(store.local_home())?;
        let original = Binding::new(&store, "codex", "one", &exe)?;
        let ok = json!({"open":[]});
        for event in [BEGIN, FINISH] {
            original.save(event, Some(&ok))?;
        }
        let update = Binding::new(&store, "codex", "two", &exe)?;
        assert_eq!(update.view()?, empty("outdated"));
        assert_eq!(
            Binding::new(&store, "claude", "one", &exe)?.view()?,
            empty("never")
        );
        let copy = tmp.path().join("second-adapter");
        fs::copy(&exe, &copy)?;
        assert_eq!(
            Binding::new(&store, "codex", "one", &copy)?.view()?,
            empty("outdated")
        );
        let game = tmp.path().join("second-game");
        fs::create_dir(&game)?;
        let other = Store::open_in(&game, true, Some(store.local_home().to_owned()))?;
        let foreign = Binding::new(&other, "codex", "one", &exe)?;
        fs::create_dir(&foreign.dir)?;
        fs::copy(original.path(BEGIN), foreign.path(BEGIN))?;
        assert_eq!(foreign.view()?, empty("outdated"));
        fs::write(&exe, "new fixture")?;
        let replaced = Binding::new(&store, "codex", "one", &exe)?;
        assert_eq!(replaced.view()?, empty("outdated"));
        replaced.save(FINISH, Some(&ok))?;
        let latest = replaced.view()?;
        assert_eq!(latest["status"], "partial");
        assert!(latest["begin"].is_null());
        Ok(())
    }

    #[test]
    fn malformed_or_linked_receipts_cannot_be_trusted() -> Result<()> {
        let (tmp, store, exe) = fixture()?;
        let scope = Binding::new(&store, "codex", "one", &exe)?;
        fs::create_dir_all(&scope.dir)?;
        let path = scope.path(BEGIN);
        fs::write(&path, "invalid json")?;
        assert!(scope.view().is_err());
        fs::write(&path, vec![0; MAX_BYTES as usize + 1])?;
        assert!(scope.view().is_err());
        fs::remove_file(&path)?;
        let outside = tmp.path().join("outside");
        fs::write(&outside, "untouched")?;
        fs::hard_link(&outside, &path)?;
        assert!(scope.view().is_err());
        assert!(scope.save(BEGIN, None).is_err());
        assert_eq!(fs::read_to_string(outside)?, "untouched");
        Ok(())
    }
}
