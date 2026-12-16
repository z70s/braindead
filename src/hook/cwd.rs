//! Decide whether a hook working directory belongs to the selected game.
//! The path is first bound lexically to the canonical root, component by
//! component. Only then are directories inside the root inspected, one level
//! at a time, so a foreign target is never resolved or opened.
use crate::onboard::nested_game_marker;
use std::fs::{self, Metadata};
use std::path::{Component, Path, PathBuf};

const MAX_DEPTH: usize = 64;
const MAX_ENTRIES: usize = 20_000;

/// Accept `cwd` when it is `root` or an ordinary real subdirectory of the same
/// game. `root` must be the canonical game root. Any doubt yields false.
pub(super) fn allowed(root: &Path, cwd: &Path) -> bool {
    let (Some((root_head, root_names)), Some((head, names))) = (split(root), split(cwd)) else {
        return false;
    };
    if head != root_head || names.len() < root_names.len() {
        return false;
    }
    let (prefix, rest) = names.split_at(root_names.len());
    if rest.len() > MAX_DEPTH || !rest.iter().all(|name| plain_name(name)) {
        return false;
    }
    let mut exact = true;
    for (name, expected) in prefix.iter().zip(&root_names) {
        if name != expected {
            if !folded(name, expected) {
                return false;
            }
            exact = false;
        }
    }
    let Ok(root_meta) = root.symlink_metadata() else {
        return false;
    };
    if !root_meta.is_dir() || !plain(&root_meta) || !root.canonicalize().is_ok_and(|c| c == root) {
        return false;
    }
    // A spelling that differs only in case must name the root itself, not a
    // separate directory on a case-sensitive volume.
    if !exact {
        let candidate: PathBuf = cwd.components().take(2 + root_names.len()).collect();
        let same = candidate
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_dir() && plain(&meta))
            && candidate.canonicalize().is_ok_and(|c| c == root);
        if !same {
            return false;
        }
    }
    let mut current = root.to_path_buf();
    for name in rest {
        let next = current.join(name);
        let Ok(meta) = next.symlink_metadata() else {
            return false;
        };
        if !meta.is_dir() || !plain(&meta) || !same_device(&root_meta, &meta) {
            return false;
        }
        // On case-insensitive Apple volumes a successful lookup does not
        // establish the spelling used by the directory entry. Check only a
        // requested descendant, never enumerate the root for a root event.
        #[cfg(target_os = "macos")]
        if !exact_child(&current, name, &meta) {
            return false;
        }
        // Rebind to the on-disk name. This resolves case and 8.3 aliases and
        // rejects any step that leaves its parent.
        let Ok(real) = next.canonicalize() else {
            return false;
        };
        let on_disk = real.file_name().and_then(|n| n.to_str());
        if real.parent() != Some(current.as_path())
            || !on_disk.is_some_and(plain_name)
            || nested(&real)
        {
            return false;
        }
        current = real;
    }
    true
}

#[cfg(target_os = "macos")]
fn exact_child(parent: &Path, name: &str, meta: &Metadata) -> bool {
    use std::os::unix::fs::{DirEntryExt, MetadataExt};
    let Ok(entries) = fs::read_dir(parent) else {
        return false;
    };
    entries.take(MAX_ENTRIES).any(|entry| {
        entry.is_ok_and(|entry| entry.ino() == meta.ino() && entry.file_name() == name)
    })
}

/// Split an absolute path into its volume and normal components. Traversal,
/// relative forms, network shares and device namespaces are rejected.
fn split(path: &Path) -> Option<(Option<u8>, Vec<&str>)> {
    let mut parts = path.components();
    #[cfg(windows)]
    let head = match parts.next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            std::path::Prefix::Disk(d) | std::path::Prefix::VerbatimDisk(d) => {
                Some(d.to_ascii_uppercase())
            }
            _ => return None,
        },
        _ => return None,
    };
    #[cfg(not(windows))]
    let head = None;
    if parts.next()? != Component::RootDir {
        return None;
    }
    let names = parts
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some((head, names))
}

/// An ordinary directory name below the root: no metadata or hidden folder,
/// no stream, separator or name Windows would silently rewrite.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && !name.contains([':', '/', '\\', '\0'])
}

/// Windows treats path components case-insensitively. A match here is only a
/// candidate that the caller must confirm through the file system.
#[cfg(windows)]
fn folded(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_uppercase)
        .eq(b.chars().flat_map(char::to_uppercase))
}

#[cfg(not(windows))]
fn folded(_: &str, _: &str) -> bool {
    false
}

fn plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also covers junctions and mount points.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

#[cfg(unix)]
fn same_device(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev()
}

#[cfg(not(unix))]
fn same_device(_: &Metadata, _: &Metadata) -> bool {
    true
}

/// A directory holding its own game, repository or worktree is not part of
/// the selected game. Unreadable or oversized directories count as nested.
fn nested(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return true;
    };
    for (n, entry) in entries.enumerate() {
        let Ok(entry) = entry else { return true };
        if n >= MAX_ENTRIES {
            return true;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.eq_ignore_ascii_case(".renium") || nested_game_marker(dir, name) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::allowed;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    fn game() -> (TempDir, PathBuf) {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("game");
        fs::create_dir_all(root.join("src").join("server")).unwrap();
        fs::write(root.join("default.project.json"), "{}").unwrap();
        let root = root.canonicalize().unwrap();
        (dir, root)
    }

    #[test]
    fn root_and_real_subdirectories_are_allowed() {
        let (_dir, root) = game();
        assert!(allowed(&root, &root));
        assert!(allowed(&root, &root.join("src")));
        assert!(allowed(&root, &root.join("src").join("server")));
        let shown = PathBuf::from(crate::display_root(&root));
        assert!(allowed(&root, &shown));
        assert!(allowed(&root, &shown.join("src").join("server")));
        let mut trailing = shown.join("src").into_os_string();
        trailing.push(std::path::MAIN_SEPARATOR_STR);
        assert!(allowed(&root, Path::new(&trailing)));
    }

    #[test]
    fn missing_files_and_relative_paths_are_rejected() {
        let (_dir, root) = game();
        fs::write(root.join("src").join("init.luau"), "").unwrap();
        assert!(!allowed(&root, &root.join("missing")));
        assert!(!allowed(&root, &root.join("src").join("init.luau")));
        assert!(!allowed(&root, &root.join("default.project.json")));
        assert!(!allowed(&root, Path::new("src")));
        assert!(!allowed(Path::new("game"), Path::new("game")));
    }

    #[test]
    fn neighbours_parents_and_similar_names_are_rejected() {
        let (dir, root) = game();
        for name in ["game2", "gam", "game-old", "Game Copy"] {
            fs::create_dir(dir.path().join(name)).unwrap();
            let sibling = root.parent().unwrap().join(name);
            assert!(!allowed(&root, &sibling), "{name}");
        }
        assert!(!allowed(&root, root.parent().unwrap()));
        let mut glued = root.clone().into_os_string();
        glued.push("2");
        assert!(!allowed(&root, Path::new(&glued)));
    }

    #[test]
    fn traversal_and_rewritten_names_are_rejected() {
        let (_dir, root) = game();
        // PathBuf::join normalizes ".." under verbatim Windows prefixes.
        // Keep exactly the spelling a host can send in its JSON event.
        for suffix in [&["src", ".."][..], &["src", "..", "src"], &["..", "game"]] {
            let mut raw = root.as_os_str().to_os_string();
            for name in suffix {
                raw.push(std::path::MAIN_SEPARATOR_STR);
                raw.push(name);
            }
            assert!(!allowed(&root, Path::new(&raw)));
        }
        assert!(!allowed(&root, &root.join("src.")));
        assert!(!allowed(&root, &root.join("src ")));
        assert!(!allowed(&root, &root.join("src:stream")));
    }

    #[test]
    fn metadata_and_nested_games_are_rejected() {
        let (_dir, root) = game();
        for name in [".git", ".braindead", ".renium", ".vscode", ".claude"] {
            fs::create_dir(root.join(name)).unwrap();
            assert!(!allowed(&root, &root.join(name)), "{name}");
        }
        let cases = ["rojo", "renium", "memory", "worktree", "repo"];
        for name in cases {
            fs::create_dir_all(root.join(name).join("deep")).unwrap();
        }
        fs::write(root.join("rojo").join("Other.Project.JSON"), "{}").unwrap();
        fs::write(root.join("renium").join("renium.project.jsonc"), "{}").unwrap();
        fs::create_dir(root.join("memory").join(".braindead")).unwrap();
        fs::write(root.join("worktree").join(".git"), "gitdir: x").unwrap();
        fs::create_dir(root.join("repo").join(".git")).unwrap();
        for name in cases {
            assert!(!allowed(&root, &root.join(name)), "{name}");
            assert!(!allowed(&root, &root.join(name).join("deep")), "{name}");
        }
        assert!(allowed(&root, &root.join("src")));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_rejected() {
        use std::os::unix::fs::symlink;
        let (dir, root) = game();
        fs::create_dir(dir.path().join("outside")).unwrap();
        symlink(root.join("src"), root.join("alias")).unwrap();
        symlink(dir.path().join("outside"), root.join("escape")).unwrap();
        symlink(&root, dir.path().join("linked")).unwrap();
        assert!(!allowed(&root, &root.join("alias")));
        assert!(!allowed(&root, &root.join("escape")));
        assert!(!allowed(&root, &dir.path().join("linked").join("src")));
    }

    #[cfg(unix)]
    #[test]
    fn unix_spelling_must_match_exactly() {
        let (_dir, root) = game();
        assert!(!allowed(&root, &root.join("SRC")));
        let upper = root.to_str().unwrap().to_uppercase();
        assert!(!allowed(&root, Path::new(&upper)));
    }

    #[cfg(windows)]
    #[test]
    fn windows_case_and_drive_spelling_bind_to_the_same_folder() {
        let (_dir, root) = game();
        let shown = crate::display_root(&root);
        let upper = shown.to_uppercase();
        assert!(allowed(&root, Path::new(&upper)));
        assert!(allowed(
            &root,
            &Path::new(&upper).join("SRC").join("Server")
        ));
        let lower_drive = shown[..1].to_lowercase() + &shown[1..];
        assert!(allowed(&root, &Path::new(&lower_drive).join("src")));
        let slashes = shown.replace('\\', "/") + "/src";
        assert!(allowed(&root, Path::new(&slashes)));
        let other_drive = if shown.starts_with(['Z', 'z']) {
            "Y"
        } else {
            "Z"
        };
        let moved = other_drive.to_owned() + &shown[1..];
        assert!(!allowed(&root, Path::new(&moved)));
    }

    #[cfg(windows)]
    #[test]
    fn windows_network_and_device_paths_are_rejected() {
        let (_dir, root) = game();
        let shown = crate::display_root(&root);
        let share = format!(r"\\localhost\{}$\{}", &shown[..1], &shown[3..]);
        assert!(!allowed(&root, Path::new(&share)));
        let verbatim = format!(r"\\?\UNC\localhost\{}$\{}", &shown[..1], &shown[3..]);
        assert!(!allowed(&root, Path::new(&verbatim)));
        let device = format!(r"\\.\{shown}");
        assert!(!allowed(&root, Path::new(&device)));
        assert!(!allowed(&root, Path::new(&shown[2..])));
    }

    #[cfg(windows)]
    #[test]
    fn windows_symlinks_are_rejected_when_they_can_be_created() {
        use std::os::windows::fs::symlink_dir;
        let (dir, root) = game();
        fs::create_dir(dir.path().join("outside")).unwrap();
        if symlink_dir(root.join("src"), root.join("alias")).is_err() {
            return; // Creating symlinks needs Developer Mode or a privilege.
        }
        symlink_dir(dir.path().join("outside"), root.join("escape")).unwrap();
        assert!(!allowed(&root, &root.join("alias")));
        assert!(!allowed(&root, &root.join("escape")));
    }
}
