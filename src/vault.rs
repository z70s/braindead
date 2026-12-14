//! Explicit, read-only Obsidian import. Only filesystem enumeration supplies
//! paths to open. Markdown targets can select entries from that inventory.
mod links;
mod parse;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, Metadata, OpenOptions},
    io::Read,
    path::{Component, Path, PathBuf},
};

const MAX_PATH: usize = 512;
const MAX_DEPTH: usize = 32;
const MAX_ENTRIES: usize = 32_768;
const MAX_NOTES: usize = 2_048;
const MAX_NOTE: u64 = 1024 * 1024;
const MAX_ATTACHMENT: u64 = 8 * 1024 * 1024;
const MAX_TOTAL: u64 = 64 * 1024 * 1024;
const MAX_LINKS: usize = 32_768;
const LIMIT: &str = "Vault scan limit exceeded. Select a smaller folder";

pub(crate) struct Vault {
    pub root: PathBuf,
    pub notes: Vec<Note>,
    pub attachments: Vec<Attachment>,
    pub issues: Vec<Issue>,
}

pub(crate) struct Note {
    pub path: String,
    pub title: String,
    pub text: String,
    pub tags: Vec<String>,
    pub links: Vec<String>,
    pub attachments: Vec<String>,
}

pub(crate) struct Attachment {
    pub path: String,
    pub bytes: Vec<u8>,
}

pub(crate) struct Issue {
    pub path: String,
    pub reason: String,
    pub target: String,
}

impl Vault {
    fn issue(&mut self, path: &str, reason: &str, target: &str) {
        self.issues.push(Issue {
            path: path.into(),
            reason: reason.into(),
            target: target.into(),
        });
    }
}

fn plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject reparse points, including directory junctions.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn visible(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM.
        meta.file_attributes() & 6 == 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        true
    }
}

fn reserved(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "trash" | ".trash" | ".obsidian" | ".git" | ".braindead" | "$recycle.bin" | "__macosx"
    )
}

fn allowed(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with([' ', '.'])
        && !name.contains(['\\', '/', ':'])
        && !name.chars().any(char::is_control)
        && !reserved(name)
}

fn markdown(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

pub(crate) fn vault_root(root: &Path) -> Result<PathBuf> {
    ensure!(
        root.is_absolute()
            && root
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| !reserved(s))
            && !root.components().any(|c| c == Component::ParentDir),
        "Specify an absolute local vault directory without '..'"
    );
    #[cfg(windows)]
    {
        use std::path::Prefix;
        ensure!(
            matches!(root.components().next(), Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
            "Expected a local drive"
        );
    }
    for dir in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if dir.is_absolute() {
            let meta = fs::symlink_metadata(dir).context("Cannot inspect vault directory")?;
            ensure!(meta.is_dir() && plain(&meta), "Unsafe vault directory");
        }
    }
    root.canonicalize()
        .context("Cannot resolve vault directory")
}

// Recheck the selected path at use time, including each ancestor below root.
fn checked(root: &Path, relative: &str, directory: bool) -> Result<(PathBuf, Metadata)> {
    let mut path = root.to_path_buf();
    let mut meta = fs::symlink_metadata(root)?;
    ensure!(meta.is_dir() && plain(&meta), "Unsafe vault root");
    if !relative.is_empty() {
        for name in relative.split('/') {
            ensure!(meta.is_dir() && allowed(name), "Invalid vault path");
            path.push(name);
            meta = fs::symlink_metadata(&path)?;
            ensure!(plain(&meta) && visible(&meta), "Excluded vault path");
        }
    }
    ensure!(
        (if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        }) && path.canonicalize()? == path,
        "Unsafe vault entry"
    );
    Ok((path, meta))
}

struct Inventory {
    entries: usize,
    paths: BTreeMap<String, u64>,
}

impl Inventory {
    fn visit(&mut self, vault: &mut Vault, folder: &str, depth: usize) -> Result<()> {
        ensure!(depth <= MAX_DEPTH, LIMIT);
        let (dir, _) = checked(&vault.root, folder, true)?;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            self.entries += 1;
            ensure!(self.entries <= MAX_ENTRIES, LIMIT);
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                vault.issue(folder, "non_utf8_path", "");
                continue;
            };
            if name.starts_with('.') || reserved(name) {
                continue;
            }
            let relative = if folder.is_empty() {
                name.to_owned()
            } else {
                format!("{folder}/{name}")
            };
            if !allowed(name) || relative.len() > MAX_PATH {
                vault.issue(folder, "invalid_path", "");
                continue;
            }
            let meta = fs::symlink_metadata(entry.path())?;
            if !plain(&meta) || !visible(&meta) {
                vault.issue(&relative, "excluded", "");
            } else if meta.is_dir() {
                self.visit(vault, &relative, depth + 1)?;
            } else if meta.is_file() {
                self.paths.insert(relative, meta.len());
            }
        }
        Ok(())
    }
}

fn read(root: &Path, relative: &str, size: u64, budget: &mut u64) -> Result<Vec<u8>> {
    ensure!(size <= *budget, LIMIT);
    let (path, entry) = checked(root, relative, false)?;
    ensure!(entry.len() == size, "Vault file changed during scan");
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT avoids following a replaced leaf.
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(&path)?;
    crate::library::require_single_link(&file)?;
    let handle = file.metadata()?;
    ensure!(
        handle.is_file() && handle.len() == size && plain(&handle) && visible(&handle),
        "Unsafe vault file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let current = fs::symlink_metadata(&path)?;
        ensure!(
            plain(&current)
                && current.dev() == handle.dev()
                && current.ino() == handle.ino()
                && entry.dev() == handle.dev()
                && entry.ino() == handle.ino(),
            "Vault file is linked or changed"
        );
    }
    ensure!(path.canonicalize()? == path, "Vault path changed");
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == size, "Vault file size changed");
    *budget -= size;
    Ok(bytes)
}

pub(crate) fn scan(root: &Path, folder: Option<&str>) -> Result<Vault> {
    let mut vault = Vault {
        root: vault_root(root)?,
        notes: Vec::new(),
        attachments: Vec::new(),
        issues: Vec::new(),
    };
    let folder = folder.unwrap_or_default();
    ensure!(
        folder.len() <= MAX_PATH && (folder.is_empty() || folder.split('/').all(allowed)),
        "Expected a relative folder inside the vault"
    );
    let mut inventory = Inventory {
        entries: 0,
        paths: BTreeMap::new(),
    };
    inventory.visit(&mut vault, folder, 0)?;
    let files = inventory.paths;
    ensure!(
        files.keys().filter(|p| markdown(p)).count() <= MAX_NOTES,
        LIMIT
    );
    let mut index = links::Index::new(files.keys(), folder);
    let mut documents = Vec::new();
    let mut budget = MAX_TOTAL;
    let mut link_budget = MAX_LINKS;
    let mut wanted = BTreeSet::new();
    for (path, &size) in &files {
        if !markdown(path) {
            continue;
        }
        if size > MAX_NOTE {
            vault.issue(path, "oversized_note", "");
            continue;
        }
        let bytes = read(&vault.root, path, size, &mut budget)?;
        let Ok(text) = String::from_utf8(bytes) else {
            vault.issue(path, "invalid_utf8", "");
            continue;
        };
        if text.trim().is_empty() || text.contains('\0') {
            vault.issue(path, "invalid_markdown", "");
            continue;
        }
        let metadata = parse::metadata(&text)?;
        if let Some(title) = &metadata.0 {
            index.add_title(path, title);
        }
        documents.push((path, text, metadata));
    }
    // Complete the title index before resolving forward references. Each
    // source was read once and the same aggregate byte limit still applies.
    for (path, text, metadata) in documents {
        let note = parse::note(path, text, metadata, &index, &mut vault, &mut link_budget)?;
        wanted.extend(note.attachments.iter().cloned());
        vault.notes.push(note);
    }
    for path in wanted {
        let size = files[&path];
        if size > MAX_ATTACHMENT {
            vault.issue(&path, "oversized_attachment", "");
            continue;
        }
        let bytes = read(&vault.root, &path, size, &mut budget)?;
        vault.attachments.push(Attachment { path, bytes });
    }
    vault
        .issues
        .sort_by(|a, b| (&a.path, &a.reason, &a.target).cmp(&(&b.path, &b.reason, &b.target)));
    Ok(vault)
}
