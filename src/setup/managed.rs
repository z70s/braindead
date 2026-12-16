//! Ownership comes only from a root-bound private receipt. A recognizable
//! command, even a byte-identical manual installation, never grants ownership.
use super::{document::Document, files};
use crate::{Store, hook};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

const EVENTS: [&str; 2] = ["UserPromptSubmit", "Stop"];
const INVALID: &str = "Invalid host hook settings";
const CONFLICT: &str = "Edited, duplicate or unowned Braindead hooks. Review the project settings before installing or removing hooks.";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    schema: u8,
    owner: String,
    host: String,
    generation: String,
    digest: String,
    created_file: bool,
    created_hooks: bool,
    created_events: [bool; 2],
}

pub(super) struct Installation {
    pub status: &'static str,
    pub config: &'static str,
    path: PathBuf,
    receipt: PathBuf,
    raw: Option<Vec<u8>>,
    proof: Option<Vec<u8>>,
    old: Option<Receipt>,
    document: Document,
    wanted: Value,
    positions: [usize; 2],
    owner: String,
    host: String,
}

fn signature(group: &Value) -> String {
    blake3::hash(group.to_string().as_bytes()).to_string()
}

fn resembles(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("hook")
        && (lower.contains("braindead") || lower.contains("--host") && lower.contains("--root"))
}

fn candidate(handler: &Value) -> bool {
    ["command", "commandWindows", "command_windows"]
        .iter()
        .any(|key| handler[*key].as_str().is_some_and(resembles))
        || handler["args"].as_array().is_some_and(|args| {
            args.iter().any(|a| a == "hook") && args.iter().any(|a| a == "--host")
        })
}

// Resolve existing directory aliases before looking at any settings. A missing
// final component still matters: setup may be about to create that directory.
fn separate_profiles(root: &Path, profiles: impl IntoIterator<Item = PathBuf>) -> Result<()> {
    const UNSAFE: &str =
        "Keep the game and project hook settings separate from global host profiles";
    for profile in profiles {
        ensure!(
            profile.is_absolute(),
            "Use absolute host profile directories"
        );
        let canonical = match profile.canonicalize() {
            Ok(dir) => dir,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A dangling alias could become a global profile after setup.
                ensure!(
                    profile
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                    UNSAFE
                );
                let parent = profile.parent().context(UNSAFE)?;
                match parent.canonicalize() {
                    Ok(dir) => dir.join(profile.file_name().context(UNSAFE)?),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => anyhow::bail!(UNSAFE),
                }
            }
            Err(_) => anyhow::bail!(UNSAFE),
        };
        let project_config = canonical.parent() == Some(root)
            && canonical
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    let name = name.trim_end_matches(['.', ' ']);
                    name.eq_ignore_ascii_case(".codex") || name.eq_ignore_ascii_case(".claude")
                });
        ensure!(canonical != root && !project_config, UNSAFE);
    }
    Ok(())
}

pub(super) fn check_profiles(
    root: &Path,
    variable: impl Fn(&str) -> Option<PathBuf>,
    home: Option<PathBuf>,
) -> Result<()> {
    let homes = ["HOME", "USERPROFILE"]
        .into_iter()
        .filter_map(&variable)
        .chain(home);
    let defaults = homes.flat_map(|home| [home.join(".codex"), home.join(".claude")]);
    let overrides = ["CODEX_HOME", "CLAUDE_CONFIG_DIR"]
        .into_iter()
        .filter_map(&variable);
    separate_profiles(root, defaults.chain(overrides))
}

// Look only for collisions in this project's other supported host settings.
// Never load global settings, resolve includes or evaluate commands.
fn other_source(store: &Store, host: &str) -> Result<bool> {
    let path = if host == "codex" {
        store.root.join(".codex").join("config.toml")
    } else {
        store.root.join(".claude").join("settings.json")
    };
    let Some(raw) = files::read(&store.root, &path)? else {
        return Ok(false);
    };
    let text = std::str::from_utf8(&raw).context("Host settings must be UTF-8")?;
    if host == "codex" {
        return Ok(text
            .lines()
            .any(|line| !line.trim_start().starts_with('#') && resembles(line)));
    }
    if !text.contains("hook") {
        return Ok(false);
    }
    let doc = Document::parse(&raw)?;
    Ok(doc
        .data
        .get("hooks")
        .is_some_and(|hooks| resembles(&hooks.to_string())))
}

impl Installation {
    pub fn read(store: &Store, host: &str) -> Result<Self> {
        check_profiles(
            &store.root,
            |key| {
                std::env::var_os(key)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            },
            std::env::home_dir(),
        )?;
        let config = match host {
            "codex" => ".codex/hooks.json",
            "claude" => ".claude/settings.local.json",
            _ => anyhow::bail!("Unknown hook host"),
        };
        let owner = blake3::hash(store.root.as_os_str().as_encoded_bytes()).to_string();
        let path = store.root.join(config);
        let receipt = store
            .local_home()
            .join(format!("setup-{owner}"))
            .join(format!("{host}-v1.json"));
        let raw = files::read(&store.root, &path)?;
        let proof = files::read(store.local_home(), &receipt)?;
        let old: Option<Receipt> = proof
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()
            .map_err(|_| anyhow::anyhow!("Invalid private hook ownership receipt"))?;
        if let Some(record) = &old {
            ensure!(
                record.schema == 1
                    && record.owner == owner
                    && record.host == host
                    && uuid::Uuid::parse_str(&record.generation).is_ok()
                    && blake3::Hash::from_hex(&record.digest).is_ok(),
                "Invalid private hook ownership receipt"
            );
        }
        let document = Document::parse(raw.as_deref().unwrap_or(b"{}\n"))?;
        let wanted = hook::setup(store, host)?["hooks"][EVENTS[0]][0].clone();
        let mut status = "absent";
        let mut positions = [0; 2];
        let mut seen = [false; 2];
        let mut matching = [false; 2];
        if let Some(hooks) = document.data.get("hooks") {
            for (event, groups) in hooks.as_object().context(INVALID)? {
                for (pos, group) in groups.as_array().context(INVALID)?.iter().enumerate() {
                    let handlers = group["hooks"].as_array().context(INVALID)?;
                    ensure!(handlers.iter().all(Value::is_object), INVALID);
                    if !handlers.iter().any(candidate) {
                        continue;
                    }
                    let Some(slot) = EVENTS.iter().position(|name| event == name) else {
                        status = "conflict";
                        continue;
                    };
                    if seen[slot] || old.as_ref().is_some_and(|r| r.digest != signature(group)) {
                        status = "conflict";
                    }
                    seen[slot] = true;
                    positions[slot] = pos;
                    matching[slot] = group == &wanted;
                }
            }
        }
        if status != "conflict" {
            status = match (seen, old.is_some(), matching) {
                ([false, false], false, _) => "absent",
                ([true, true], true, [true, true]) => "installed",
                ([true, true], true, _) => "outdated",
                ([true, true], false, [true, true]) => "unmanaged",
                _ => "conflict",
            };
        }
        Ok(Self {
            status,
            config,
            path,
            receipt,
            raw,
            proof,
            old,
            document,
            wanted,
            positions,
            owner,
            host: host.to_string(),
        })
    }

    pub fn binding(&self) -> Option<String> {
        self.old
            .as_ref()
            .filter(|_| self.status == "installed")
            .map(|r| r.generation.clone())
    }

    pub fn collision(&self, store: &Store) -> Result<bool> {
        Ok(self.status == "conflict" || other_source(store, &self.host)?)
    }

    pub fn plan(mut self, remove: bool, changes: &mut Vec<files::Change>) -> Result<()> {
        ensure!(!matches!(self.status, "conflict" | "unmanaged"), CONFLICT);
        if matches!(
            (remove, self.status),
            (false, "installed") | (true, "absent")
        ) {
            return Ok(());
        }
        let mut receipt = self.old.unwrap_or_else(|| Receipt {
            schema: 1,
            owner: self.owner,
            host: self.host,
            generation: String::new(),
            digest: String::new(),
            created_file: self.raw.is_none(),
            created_hooks: self.document.data.get("hooks").is_none(),
            created_events: EVENTS.map(|event| self.document.data["hooks"].get(event).is_none()),
        });
        for (i, key) in EVENTS.into_iter().enumerate() {
            let index = if self.status == "absent" {
                self.document.data["hooks"][key]
                    .as_array()
                    .map_or(0, Vec::len)
            } else {
                self.positions[i]
            };
            self.document.edit(
                &["hooks", key, &index.to_string()],
                (!remove).then_some(&self.wanted),
            )?;
            if remove
                && receipt.created_events[i]
                && self.document.data["hooks"][key]
                    .as_array()
                    .is_some_and(Vec::is_empty)
            {
                self.document.edit(&["hooks", key], None)?;
            }
        }
        if remove
            && receipt.created_hooks
            && self.document.data["hooks"]
                .as_object()
                .is_some_and(serde_json::Map::is_empty)
        {
            self.document.edit(&["hooks"], None)?;
        }
        let empty = remove
            && receipt.created_file
            && self
                .document
                .data
                .as_object()
                .is_some_and(serde_json::Map::is_empty);
        let contents = (!empty).then(|| self.document.into_bytes());
        let next = if remove {
            None
        } else {
            receipt.digest = signature(&self.wanted);
            receipt.generation = uuid::Uuid::new_v4().to_string();
            Some(serde_json::to_vec(&receipt)?)
        };
        changes.push((self.path, self.raw, contents));
        changes.push((self.receipt, self.proof, next));
        Ok(())
    }
}
