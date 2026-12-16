//! Explicit, project-local setup. Never edit host trust or user-wide settings.
mod document;
mod files;
mod git;
mod managed;
#[cfg(test)]
mod tests;

use crate::{GuideChange, Store, hook::activity};
use anyhow::{Context, Result, ensure};
use files::Change;
use managed::Installation;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) fn read_setup_file(root: &Path, path: &Path) -> Result<Option<Vec<u8>>> {
    files::read(root, path)
}

/// Activity is meaningful only for our intact, current installation.
pub(crate) fn binding(store: &Store, host: &str) -> Result<Option<String>> {
    let installation = Installation::read(store, host)?;
    if installation.status != "installed" || installation.collision(store)? {
        return Ok(None);
    }
    Ok(installation.binding())
}

fn add(changes: &mut Vec<Change>, updates: Vec<GuideChange>) {
    changes.extend(
        updates
            .into_iter()
            .map(|(path, before, after)| (path, before, Some(after))),
    );
}

pub(crate) fn run(root: &Path, host: &str, action: &str, agents: bool) -> Result<Value> {
    ensure!(
        matches!(action, "preview" | "status" | "apply" | "remove")
            && (!agents || matches!(action, "preview" | "apply")),
        "Invalid setup action"
    );
    ensure!(root.is_absolute(), "Use an absolute game root");
    let store = Store::open(root, false)?;
    ensure!(
        root.canonicalize()? == store.root,
        "Select the exact game root"
    );
    if matches!(action, "preview" | "status") {
        return execute(&store, host, action, agents, false);
    }

    // Both hosts share the guides, Git excludes and initialization files.
    // On first use, validate the entire request before creating private state.
    // A competing first installation might finish during this provisional
    // read, so never commit a plan computed before acquiring the lock.
    Store::check_setup(&store.root)?;
    let home = store.local_home();
    let owner = blake3::hash(store.root.as_os_str().as_encoded_bytes());
    let dir = home.join(format!("setup-{owner}"));
    let path = dir.join("setup.lock");
    let _guard = match files::lock(home, &path, false)? {
        Some(file) => file,
        None => match execute(&store, host, action, agents, false) {
            Ok(report) if report["would_change"] == false => return Ok(report),
            Ok(_) => {
                files::commit(&store.root, home, Vec::new(), &[dir])?;
                files::lock(home, &path, true)?.context("Cannot create setup lock")?
            }
            Err(error) => files::lock(home, &path, false)?.ok_or(error)?,
        },
    };
    let current = Store::open(root, false)?;
    ensure!(
        current.root == store.root && current.local_home() == home,
        "Project or private storage changed during setup"
    );
    execute(&current, host, action, agents, true)
}

fn execute(store: &Store, host: &str, action: &str, agents: bool, commit: bool) -> Result<Value> {
    let root = &store.root;
    let installation = Installation::read(store, host)?;
    let remove = action == "remove";
    let write = remove || action == "apply";
    let mut changes = Vec::new();
    let mut dirs = Vec::<PathBuf>::new();
    let entries = root.join(".braindead").join("entries");
    let mut initialized = store.ready() && entries.is_dir();
    if remove {
        Store::check_setup(root)?;
    } else {
        add(&mut changes, crate::init_changes(root)?);
        if !initialized {
            dirs.push(entries)
        }
    }
    let guides = if agents {
        let (files, status) = crate::guide_plan(root)?;
        add(&mut changes, files);
        status
    } else {
        Value::Null
    };
    let config = installation.config;
    let mut status = installation.status;
    if !remove && installation.collision(store)? {
        status = "conflict";
    }
    let git_exclude = if remove {
        "preserved"
    } else {
        git::plan(root, config, &mut changes)?
    };
    let warning = match (status, git_exclude) {
        ("conflict", _) => {
            Some("Conflicting, edited or duplicate Braindead hooks. Review the project settings.")
        }
        ("unmanaged", _) => {
            Some("These hooks were installed manually. Setup cannot update or remove them.")
        }
        (_, "blocked") => Some(
            "The host settings are tracked or Git privacy could not be verified. Keep the file untracked and ignored before applying setup.",
        ),
        _ => None,
    };
    if let Some(reason) = warning {
        ensure!(!write, "{reason}");
        changes.clear();
        dirs.clear();
    } else {
        installation.plan(remove, &mut changes)?;
    }
    let plan: Vec<_> = dirs
        .iter()
        .chain(changes.iter().map(|(path, _, _)| path))
        .filter_map(|path| path.strip_prefix(root).ok())
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .collect();
    let pending = !changes.is_empty() || !dirs.is_empty();
    if commit && pending {
        files::commit(root, store.local_home(), changes, &dirs)?;
        status = if remove { "absent" } else { "installed" };
        initialized = initialized || !remove;
    }
    let observed = if status == "installed" && initialized {
        // An apply may just have created project storage.
        match Store::open(root, false) {
            Ok(current) => activity::status(&current, host),
            Err(_) => json!({"status":"unavailable","observed":false}),
        }
    } else {
        activity::inactive()
    };
    Ok(json!({
        "action":action,"host":host,"config":config,"initialized":initialized,"status":status,
        "installed":matches!(status,"installed"|"unmanaged"),
        "managed":matches!(status,"installed"|"outdated"),"activity":observed,
        "changed":commit && pending, "would_change":!commit && pending, "plan":plan,
        "guides":guides,"git_exclude":git_exclude,
        "notice":warning.or_else(|| remove.then_some("Local Git exclusions, game storage and agent guides are preserved.")),
        "trust":"Review the selected project and its hooks in the host. Setup never changes trust."
    }))
}
