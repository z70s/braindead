//! One-way import. The source is read completely before any destination write.
//! The private ledger owns paths and link deltas, never the source documents.
use crate::{
    Args, asset,
    store::{Entry, Store, scope_of},
    vault::{self, Attachment, Issue, Note},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    action: String,
    path: PathBuf,
    scope: Option<String>,
    data: Option<Selection>,
    limit: Option<usize>,
    offset: Option<usize>,
    budget: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    folder: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    source: String,
    original: Option<String>,
    version: Option<u32>,
    // Snapshot excludes votes, timestamps and independently added links.
    snapshot: Option<String>,
    links: BTreeSet<String>,
}

fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn snapshot(e: &Entry) -> String {
    hash(
        json!([e.title, e.text, e.tags, e.kind, e.path])
            .to_string()
            .as_bytes(),
    )
}

fn plain(path: &Path, directory: bool) -> Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Unsafe import metadata"
        );
    }
    ensure!(
        if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        },
        "Unsafe import metadata"
    );
    Ok(true)
}

struct Ledger {
    dir: PathBuf,
    _lock: Option<File>,
}

impl Ledger {
    fn origin(&self, path: &str) -> String {
        hash(self.path(path).as_os_str().as_encoded_bytes())
    }

    fn open(store: &Store, scope: &str, root: &Path, apply: bool) -> Result<Self> {
        let home = store.local_home();
        let project = hash(store.root.as_os_str().as_encoded_bytes());
        let origin = hash(root.as_os_str().as_encoded_bytes());
        let dir = home.join(format!("obsidian-{project}-{scope}-{origin}"));
        let mut lock = None;
        if apply {
            fs::create_dir_all(home)?;
        }
        if plain(home, true)? {
            ensure!(home.canonicalize()? == home, "Unsafe local storage");
        }
        let exists = plain(&dir, true)?;
        if apply {
            if !exists {
                fs::create_dir_all(&dir)?;
                plain(&dir, true)?;
            }
            let path = dir.join(".lock");
            plain(&path, false)?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            file.lock()?;
            lock = Some(file);
        }
        Ok(Self { dir, _lock: lock })
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.join(hash(relative.as_bytes()))
    }

    fn read(&self, relative: &str) -> Result<Option<Record>> {
        let path = self.path(relative);
        if !plain(&path, false)? {
            return Ok(None);
        }
        let mut buf = Vec::new();
        File::open(path)?.take(8193).read_to_end(&mut buf)?;
        ensure!(buf.len() <= 8192, "Oversized import record");
        let record: Record = serde_json::from_slice(&buf).context("Invalid import record")?;
        ensure!(
            record.id.len() <= 96 && record.links.len() <= 32,
            "Invalid import record"
        );
        Ok(Some(record))
    }

    fn save(&self, relative: &str, record: &Record) -> Result<()> {
        let mut temp = NamedTempFile::new_in(&self.dir)?;
        temp.write_all(&serde_json::to_vec(record)?)?;
        temp.as_file_mut().sync_all()?;
        temp.persist(self.path(relative))?;
        Ok(())
    }
}

struct Import<'a> {
    store: &'a Store,
    scope: &'a str,
    ledger: Ledger,
    apply: bool,
    records: BTreeMap<String, Record>,
    items: Vec<Value>,
    issues: Vec<Issue>,
}

impl Import<'_> {
    fn item(&mut self, path: &str, kind: &str, status: &str, record: Record) {
        let mut item = json!({"path":path,"kind":kind,"status":status});
        if !record.id.is_empty() {
            item["id"] = json!(record.id);
        }
        if let Some(id) = &record.original {
            item["excerpt"] = json!(true);
            if !id.is_empty() {
                item["original"] = json!(id);
                item["original_version"] = json!(record.version);
            }
        } else if let Some(version) = record.version {
            item["version"] = json!(version);
        }
        self.records.insert(path.to_owned(), record);
        self.items.push(item);
    }

    fn conflict(&mut self, path: &str, kind: &str, reason: &str) {
        self.items
            .push(json!({"path":path,"kind":kind,"status":"conflict"}));
        self.issues.push(Issue {
            path: path.to_owned(),
            reason: reason.to_owned(),
            target: String::new(),
        });
    }

    fn attachment(&mut self, file: &Attachment) -> Result<()> {
        let path = &file.path;
        let old = self.ledger.read(path)?;
        let source = hash(&file.bytes);
        let status = match old {
            Some(record)
                if record.source == source
                    && record.version.is_some_and(|version| {
                        asset::attachment_intact(
                            self.store,
                            self.scope,
                            &record.id,
                            version,
                            &file.bytes,
                        )
                    }) =>
            {
                self.item(path, "attachment", "unchanged", record);
                return Ok(());
            }
            Some(_) => "update",
            None => "create",
        };
        let mut record = Record {
            id: String::new(),
            source,
            original: None,
            version: None,
            snapshot: None,
            links: BTreeSet::new(),
        };
        if self.apply {
            let name = path.rsplit('/').next().context("Missing attachment name")?;
            let origin = format!("obsidian:{}", self.ledger.origin(path));
            match asset::import_attachment(self.store, self.scope, name, &file.bytes, &origin) {
                Ok((id, version)) => {
                    record.id = id;
                    record.version = Some(version);
                }
                Err(_) => {
                    self.conflict(path, "attachment", "attachment_import_failed");
                    return Ok(());
                }
            }
            self.ledger.save(path, &record)?;
        }
        self.item(path, "attachment", status, record);
        Ok(())
    }

    fn note(&mut self, note: &Note) -> Result<()> {
        let path = &note.path;
        let origin = self.ledger.origin(path);
        let mut footer = format!("\n\nObsidian: {path} [{}]", &origin[..16]);
        let mut digests = Vec::new();
        for name in &note.attachments {
            let Some(asset) = self.records.get(name) else {
                self.conflict(path, "note", "attachment_unavailable");
                return Ok(());
            };
            digests.push((name, &asset.source, &asset.id, asset.version));
            let id = if asset.id.is_empty() {
                "asset-0000000000000000"
            } else {
                asset.id.as_str()
            };
            footer.push_str(&format!("\n{name} -> {id} v{}", asset.version.unwrap_or(1)));
        }
        let source = hash(
            json!([note.title, note.text, note.tags, note.links, digests])
                .to_string()
                .as_bytes(),
        );
        let old = self.ledger.read(path)?;
        let mut revision = None;
        let status = if let Some(record) = &old {
            ensure!(scope_of(&record.id)? == self.scope, "Import scope mismatch");
            let Ok(existing) = self.store.read(&record.id) else {
                self.conflict(path, "note", "destination_missing_or_invalid");
                return Ok(());
            };
            if record.snapshot.as_ref() != Some(&snapshot(&existing))
                || record.links.iter().any(|id| !existing.links.contains(id))
            {
                self.conflict(path, "note", "destination_modified");
                return Ok(());
            }
            if record.source == source
                && record.original.as_deref().is_none_or(|id| {
                    record.version.is_some_and(|version| {
                        asset::attachment_intact(
                            self.store,
                            self.scope,
                            id,
                            version,
                            note.text.as_bytes(),
                        )
                    })
                })
            {
                self.item(path, "note", "unchanged", record.clone());
                return Ok(());
            }
            revision = Some(existing.updated);
            "update"
        } else {
            "create"
        };
        let body = note.text.trim();
        let excerpt = body.chars().count() + footer.chars().count() > 8000;
        if note.title.trim().is_empty()
            || note.title.chars().count() > 140
            || note.title.chars().any(char::is_control)
            || footer.chars().count() > 6500
            || body
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
            || note.tags.len() > 16
            || note.tags.iter().any(|t| {
                t.contains(',')
                    || t.to_lowercase().chars().count() > 64
                    || t.chars().any(char::is_control)
            })
            || note.links.len() > 32
        {
            self.conflict(path, "note", "memory_limits");
            return Ok(());
        }
        let mut record = old.unwrap_or_else(|| Record {
            id: String::new(),
            source: String::new(),
            original: None,
            version: None,
            snapshot: None,
            links: BTreeSet::new(),
        });
        record.source = source;
        record.original = excerpt.then(String::new);
        record.version = None;
        if self.apply {
            let text = if excerpt {
                let name = path.rsplit('/').next().context("Missing note name")?;
                let Ok((id, version)) = asset::import_attachment(
                    self.store,
                    self.scope,
                    name,
                    note.text.as_bytes(),
                    &format!("obsidian:{origin}"),
                ) else {
                    self.conflict(path, "note", "original_import_failed");
                    return Ok(());
                };
                let prefix: String = body.chars().take(1200).collect();
                let text =
                    format!("[Excerpt. Original Markdown: {id} v{version}]\n{prefix}…{footer}");
                record.original = Some(id);
                record.version = Some(version);
                text
            } else {
                format!("{body}{footer}")
            };
            let input = Args {
                id: revision.as_ref().map(|_| record.id.clone()),
                expected_updated: revision,
                scope: Some(self.scope.to_owned()),
                kind: Some("knowledge".into()),
                title: Some(note.title.clone()),
                text: Some(text),
                tags: Some(note.tags.join(",")),
                ..Args::default()
            };
            let saved = match self.store.write(&input, status == "update") {
                Ok(saved) => saved,
                Err(_) => {
                    self.conflict(path, "note", "destination_write_failed");
                    return Ok(());
                }
            };
            record.id = saved["id"]
                .as_str()
                .context("Missing memory ID")?
                .to_owned();
            let entry = self.store.read(&record.id)?;
            ensure!(
                saved["updated"] == entry.updated,
                "Memory changed during import"
            );
            record.snapshot = Some(snapshot(&entry));
            self.ledger.save(path, &record)?;
        }
        self.item(path, "note", status, record);
        Ok(())
    }

    fn link(&mut self, note: &Note) -> Result<()> {
        let Some(mut record) = self.records.get(&note.path).cloned() else {
            return Ok(());
        };
        let mut wanted = BTreeSet::new();
        for target in &note.links {
            if target == &note.path {
                continue;
            }
            let Some(other) = self.records.get(target) else {
                self.issues.push(Issue {
                    path: note.path.clone(),
                    reason: "link_target_unavailable".into(),
                    target: target.clone(),
                });
                // A local edit at this target must not suppress unrelated
                // additions/removals. Keep its existing edge, if still valid.
                if let Some(prior) = self.ledger.read(target)?
                    && record.links.contains(&prior.id)
                    && self.store.read(&prior.id).is_ok()
                {
                    wanted.insert(prior.id);
                }
                continue;
            };
            wanted.insert(other.id.clone());
        }
        if !self.apply || wanted == record.links {
            return Ok(());
        }
        let current = self.store.read(&record.id)?;
        if record.snapshot.as_ref() != Some(&snapshot(&current)) {
            self.issues.push(Issue {
                path: note.path.clone(),
                reason: "destination_modified".into(),
                target: String::new(),
            });
            return Ok(());
        }
        // Never take ownership of an independent link added outside the import.
        wanted.retain(|id| record.links.contains(id) || !current.links.contains(id));
        if current
            .links
            .iter()
            .filter(|id| !record.links.contains(*id))
            .count()
            + wanted.len()
            > 32
        {
            self.issues.push(Issue {
                path: note.path.clone(),
                reason: "link_limit".into(),
                target: String::new(),
            });
            return Ok(());
        }
        for id in record.links.difference(&wanted) {
            self.store.link(&record.id, id, true)?;
        }
        for id in wanted.difference(&record.links) {
            self.store.link(&record.id, id, false)?;
        }
        if record.links != wanted {
            record.links = wanted;
            self.ledger.save(&note.path, &record)?;
        }
        Ok(())
    }

    fn report(self, request: &Request, budget: usize, limit: usize) -> Result<Value> {
        let count = |status: &str| {
            self.items
                .iter()
                .filter(|item| item["status"] == status)
                .count()
        };
        let notes = self
            .items
            .iter()
            .filter(|item| item["kind"] == "note")
            .count();
        let mut output = json!({"action":request.action,"scope":self.scope,
            "summary":{"notes":notes,"attachments":self.items.len()-notes,"issues":self.issues.len(),
            "created":count("create"),"updated":count("update"),"unchanged":count("unchanged"),"conflicts":count("conflict")},
            "items":[],"issues":[],"partial":false});
        let total = self.issues.len() + self.items.len();
        let mut cursor = request.offset.unwrap_or_default();
        let end = cursor.saturating_add(limit).min(total);
        // Reserve the paging fields and avoid reserializing the whole
        // response for each candidate row.
        let mut bytes = serde_json::to_vec(&output)?.len() + 32;
        while cursor < end {
            let (field, value) = if let Some(issue) = self.issues.get(cursor) {
                (
                    "issues",
                    json!({"path":issue.path,"reason":issue.reason,"target":issue.target}),
                )
            } else {
                ("items", self.items[cursor - self.issues.len()].clone())
            };
            bytes += serde_json::to_vec(&value)?.len() + 1;
            let required = bytes.div_ceil(3);
            if required > budget {
                if cursor == request.offset.unwrap_or_default() {
                    output["required_budget"] = json!(required);
                }
                break;
            }
            output[field].as_array_mut().unwrap().push(value);
            cursor += 1;
        }
        if cursor < total {
            output["partial"] = json!(true);
            output["next_offset"] = json!(cursor);
        }
        Ok(output)
    }
}

pub(crate) fn dispatch(store: &Store, args: Value) -> Result<Value> {
    let request: Request = serde_json::from_value(args)?;
    ensure!(store.ready(), "Run braindead init before importing a vault");
    ensure!(
        matches!(request.action.as_str(), "preview" | "import"),
        "Use preview or import"
    );
    let scope = request.scope.as_deref().unwrap_or("private");
    ensure!(
        matches!(scope, "private" | "project"),
        "Choose private or project"
    );
    let budget = request.budget.unwrap_or(900);
    let limit = request.limit.unwrap_or(20);
    ensure!(
        (128..=16000).contains(&budget) && (1..=500).contains(&limit),
        "Invalid budget or limit"
    );
    ensure!(request.path.is_absolute(), "Specify an absolute vault root");
    let folder = request.data.as_ref().and_then(|d| d.folder.as_deref());
    let root = vault::vault_root(&request.path)?;
    for target in [store.local_home(), store.root.as_path()] {
        ensure!(
            !target.starts_with(&root) && !root.starts_with(target),
            "Keep the vault separate from Braindead storage"
        );
    }
    let scan = vault::scan(&request.path, folder)?;
    ensure!(root == scan.root, "Vault root changed");
    let apply = request.action == "import";
    let ledger = Ledger::open(store, scope, &root, apply)?;
    let mut import = Import {
        store,
        scope,
        ledger,
        apply,
        records: BTreeMap::new(),
        items: vec![],
        issues: scan.issues,
    };
    for attachment in &scan.attachments {
        import.attachment(attachment)?;
    }
    for note in &scan.notes {
        import.note(note)?;
    }
    for note in &scan.notes {
        import.link(note)?;
    }
    import.report(&request, budget, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::{TempDir, tempdir};

    fn setup() -> Result<(TempDir, Store, PathBuf)> {
        let temp = tempdir()?;
        let root = temp.path().canonicalize()?;
        let game = root.join("game");
        let vault = root.join("drafts");
        fs::create_dir_all(game.join(".braindead"))?;
        fs::create_dir(&vault)?;
        let store = Store::open_in(&game, true, Some(root.join("home")))?;
        Ok((temp, store, vault))
    }

    #[test]
    fn long_markdown_is_linked_and_restores_exact_bytes() -> Result<()> {
        let (_temp, store, root) = setup()?;
        let md = format!(
            "\u{feff}---\r\ntags: [cart]\r\n---\r\n# Freight\r\n{}\r\nTail",
            "Überfahrt 🚢\r\n".repeat(900)
        );
        fs::write(root.join("Cargo.md"), md.as_bytes())?;
        let preview = dispatch(&store, json!({"action":"preview","path":root}))?;
        assert_eq!(preview["items"][0]["excerpt"], true);
        assert!(!store.local_home().exists());
        let command = json!({"action":"import","path":root});
        let first = dispatch(&store, command.clone())?;
        let item = &first["items"][0];
        let original = item["original"].as_str().context("missing original")?;
        let entry = store.read(item["id"].as_str().context("missing note")?)?;
        assert_eq!(entry.scope, "private");
        assert!(entry.text.contains(original) && entry.text.contains("Excerpt"));
        let again = dispatch(&store, command)?;
        assert_eq!(again["summary"]["unchanged"], 1);
        assert_eq!(again["items"][0]["original"], original);
        assert_eq!(item["original_version"], 1);
        fs::remove_file(root.join("Cargo.md"))?;
        asset::dispatch(
            &store,
            json!({"action":"restore","id":original,"path":"copy.md","data":{"version":item["original_version"]}}),
        )?;
        assert_eq!(fs::read(store.root.join("copy.md"))?, md.as_bytes());
        Ok(())
    }

    #[test]
    fn reimport_preserves_edits_votes_and_unmanaged_links() -> Result<()> {
        let (_temp, store, root) = setup()?;
        fs::write(root.join("Cart.md"), "Freight [[Ledger]]")?;
        fs::write(root.join("Ledger.md"), "Payment #balance")?;
        let command = json!({"action":"import","path":root});
        let first = dispatch(&store, command.clone())?;
        assert_eq!(first["summary"]["created"], 2);
        let cart = first["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["path"] == "Cart.md")
            .unwrap()["id"]
            .as_str()
            .unwrap();
        let entry = store.read(cart)?;
        assert_eq!(entry.links.len(), 1);
        let other = store.write(
            &Args {
                title: Some("Keep".into()),
                text: Some("Extra".into()),
                kind: Some("knowledge".into()),
                scope: Some("private".into()),
                ..Args::default()
            },
            false,
        )?;
        let user_link = other["id"].as_str().unwrap();
        store.link(cart, user_link, false)?;
        store.feedback(cart, "helpful")?;
        assert_eq!(
            dispatch(&store, command.clone())?["summary"]["unchanged"],
            2
        );
        assert_eq!(store.read(cart)?.helpful, 1);
        fs::write(root.join("Cart.md"), "New freight")?;
        assert_eq!(dispatch(&store, command.clone())?["summary"]["updated"], 1);
        assert_eq!(store.read(cart)?.links, [user_link]);
        store.write(
            &Args {
                id: Some(cart.to_string()),
                text: Some("User edit".into()),
                ..Args::default()
            },
            true,
        )?;
        fs::write(root.join("Cart.md"), "Another source edit")?;
        assert_eq!(dispatch(&store, command)?["summary"]["conflicts"], 1);
        assert_eq!(store.read(cart)?.text, "User edit");
        assert!(store.all(Some("project"))?.0.is_empty());
        Ok(())
    }

    #[test]
    fn a_conflicting_target_does_not_block_independent_links() -> Result<()> {
        let (_temp, store, root) = setup()?;
        for (name, text) in [
            ("A", "[[B]] [[C]]"),
            ("B", "Second"),
            ("C", "Third"),
            ("D", "Fourth"),
        ] {
            fs::write(root.join(format!("{name}.md")), text)?;
        }
        let command = json!({"action":"import","path":root});
        let first = dispatch(&store, command.clone())?;
        let ids: Vec<&str> = first["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        store.write(
            &Args {
                id: Some(ids[1].into()),
                text: Some("Manual change".into()),
                ..Args::default()
            },
            true,
        )?;
        fs::write(root.join("A.md"), "[[B]] [[D]]")?;
        let result = dispatch(&store, command)?;
        assert_eq!(result["summary"]["conflicts"], 1);
        assert_eq!(store.read(ids[1])?.text, "Manual change");
        assert_eq!(
            store
                .read(ids[0])?
                .links
                .into_iter()
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([ids[1].to_owned(), ids[3].to_owned()])
        );
        Ok(())
    }

    #[test]
    fn missing_attachment_is_recovered_without_changing_the_active_version() -> Result<()> {
        let (_temp, store, root) = setup()?;
        fs::write(root.join("A.md"), "[[shade.txt]]")?;
        fs::write(root.join("shade.txt"), "indigo")?;
        let command = json!({"action":"import","path":root});
        let first = dispatch(&store, command.clone())?;
        let id = &first["items"][0]["id"];
        assert_eq!(first["items"][0]["version"], 1);
        let meta = asset::dispatch(&store, json!({"action":"get","id":id}))?;
        let blob = store
            .local_home()
            .join("library/blobs")
            .join(meta["version"]["sha256"].as_str().unwrap());
        fs::write(store.root.join("v2.txt"), "orange")?;
        asset::dispatch(&store, json!({"action":"import","id":id,"path":"v2.txt"}))?;
        fs::remove_file(&blob)?;
        let preview = dispatch(&store, json!({"action":"preview","path":root}))?;
        assert_eq!(preview["items"][0]["status"], "update");
        assert!(!blob.exists());
        let applied = dispatch(&store, command.clone())?;
        assert_eq!(applied["items"][0]["version"], 1);
        assert_eq!(applied["items"][0]["id"], *id);
        assert_eq!(fs::read(&blob)?, b"indigo");
        assert_eq!(
            asset::dispatch(&store, json!({"action":"get","id":id}))?["active"],
            2
        );
        fs::write(&blob, "broken")?;
        assert_eq!(dispatch(&store, command)?["items"][0]["status"], "conflict");
        assert_eq!(fs::read(&blob)?, b"broken");
        Ok(())
    }

    #[test]
    fn rejects_overlapping_storage_and_global_scope() -> Result<()> {
        let (_temp, store, root) = setup()?;
        let nested = store.root.join("Vault");
        fs::create_dir(&nested)?;
        for location in [nested.as_path(), store.root.parent().unwrap()] {
            assert!(dispatch(&store, json!({"action":"import","path":location})).is_err());
        }
        assert!(dispatch(&store, json!({"action":"import","path":store.root})).is_err());
        assert!(
            dispatch(
                &store,
                json!({"action":"import","path":root,"scope":"global"})
            )
            .is_err()
        );
        assert!(!store.local_home().exists());
        Ok(())
    }
}
