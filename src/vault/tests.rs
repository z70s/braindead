use super::*;
use tempfile::{TempDir, tempdir};

fn fixture() -> (TempDir, PathBuf) {
    let dir = tempdir().unwrap();
    let vault = dir.path().canonicalize().unwrap().join("Vault");
    fs::create_dir(&vault).unwrap();
    (dir, vault)
}

fn put(root: &Path, path: &str, content: impl AsRef<[u8]>) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

#[test]
fn markdown_preserves_source_and_resolves_links_once() {
    let (_dir, root) = fixture();
    let text = concat!(
        "\u{feff}---\r\ntitle: 'Route cards'\r\ntags: [shop, \"ui/kit\"]\r\n---\r\n",
        "# Layout\r\n#shop #größe #123 [[Guide#Heading|read]] [[Guide#^step]] [[#Local]]\r\n",
        "![PNG](art/Blue%20sky.png) ![[art/Blue sky.png|200]] [details][guide]\r\n",
        "[audio](notice.wav) [pdf](<Page 2.pdf>)\r\n",
        "\r\n[guide]: Guide.md\r\n",
        "\r\n",
        "~~~lua\r\nrequire('ignore') -- [[Ghost]] #fake\r\n~~~\r\n"
    );
    put(&root, "Cards.md", text);
    put(
        &root,
        "Guide.md",
        "---\ntags:\n  - steps\n  - info\n---\n# Heading\nDescription ^step",
    );
    put(&root, "art/Blue sky.png", [1, 0, 3]);
    put(&root, "notice.wav", [1, 0, 5]);
    put(&root, "Page 2.pdf", [1, 0, 7]);
    put(&root, "other.wav", [1, 0, 9]);
    let vault = scan(&root, None).unwrap();
    assert_eq!(vault.root, root);
    assert_eq!(vault.notes.len(), 2);
    let note = &vault.notes[0];
    assert_eq!(note.path, "Cards.md");
    assert_eq!(note.title, "Route cards");
    assert_eq!(note.text, text);
    assert_eq!(note.tags, ["größe", "shop", "ui/kit"]);
    assert_eq!(note.links, ["Guide.md"]);
    assert_eq!(vault.notes[1].tags, ["info", "steps"]);
    assert_eq!(
        note.attachments,
        ["Page 2.pdf", "art/Blue sky.png", "notice.wav"]
    );
    assert_eq!(vault.attachments.len(), 3);
    assert_eq!(vault.attachments[1].path, "art/Blue sky.png");
    assert_eq!(vault.attachments[1].bytes, [1, 0, 3]);
    assert!(vault.issues.is_empty());
}

#[test]
fn property_wikilinks_and_comments() {
    let (_dir, root) = fixture();
    put(&root, "Detail.md", "Details");
    put(&root, "Banner.png", [1, 2]);
    put(
        &root,
        "Info.md",
        concat!(
            "---\ncover: '[[Banner.png]]'\nrelated:\n  - \"[[Detail#Anchor]]\"\n",
            "# ignored: '[[Missing]]'\n---\n",
            "Inline ",
            "\x60[[Unrelated]]\x60",
            " <!-- [[Hidden]] -->"
        ),
    );
    let vault = scan(&root, None).unwrap();
    assert!(vault.issues.is_empty());
    assert_eq!(vault.notes[1].attachments, ["Banner.png"]);
    assert_eq!(vault.notes[1].links, ["Detail.md"]);
}

#[test]
fn scoped_inventory_prevents_fallback_outside_the_selected_folder() {
    let (_dir, root) = fixture();
    put(&root, "Private/Outside.md", "Never included.");
    put(&root, "Kit/A/Card.md", "First");
    put(&root, "Kit/B/Card.md", "Second");
    put(
        &root,
        "Kit/A/Read.md",
        concat!(
            "[[Card]] [[B/Card]] [direct](./Card.md) [sibling](../B/Card.md) ",
            "[[Unknown]] [[Outside]] ![[../../Private/Outside]] ",
            "[remote](https://example.invalid/image) [local](file:///outside) ",
            "[unc](%5C%5Chost%5Cfile) ![[/root/item]] [logo](../shared/icon.png)"
        ),
    );
    put(&root, "Kit/shared/icon.png", [2, 4]);
    put(&root, "Kit/.obsidian/plugins/wrong.md", "wrong");
    put(&root, "Kit/.hidden.md", "wrong");
    put(&root, "Kit/Trash/item.md", "wrong");
    let vault = scan(&root, Some("Kit")).unwrap();
    assert_eq!(vault.notes.len(), 3);
    let note = &vault.notes[1];
    assert_eq!(note.links, ["Kit/A/Card.md", "Kit/B/Card.md"]);
    assert_eq!(note.attachments, ["Kit/shared/icon.png"]);
    assert!(
        vault
            .issues
            .iter()
            .any(|i| i.reason == "ambiguous_link" && i.target == "Card")
    );
    assert!(
        vault
            .issues
            .iter()
            .any(|i| i.reason == "missing_link" && i.target == "Outside")
    );
    assert_eq!(
        vault
            .issues
            .iter()
            .filter(|i| i.reason == "external_link")
            .count(),
        4
    );
    for issue in vault.issues {
        assert_eq!(issue.path, "Kit/A/Read.md");
        assert!(!issue.target.starts_with('/') && !issue.target.contains(['\\', ':']));
    }
}

#[test]
fn reject_unsafe_selections_and_report_bad_or_oversized_files() {
    let (_dir, root) = fixture();
    put(&root, "Broken.md", [0xff]);
    put(&root, "Empty.md", " ");
    put(&root, "Large.md", []);
    put(&root, "Pic.png", []);
    put(&root, "Index.MD", "![[Pic.png]]");
    fs::File::options()
        .write(true)
        .open(root.join("Large.md"))
        .unwrap()
        .set_len(MAX_NOTE + 1)
        .unwrap();
    fs::File::options()
        .write(true)
        .open(root.join("Pic.png"))
        .unwrap()
        .set_len(MAX_ATTACHMENT + 1)
        .unwrap();
    assert!(scan(Path::new("relative"), None).is_err());
    for path in [
        "../Vault",
        ".obsidian",
        ".hidden",
        "/etc",
        "X:/x",
        "foo\\bar",
        "a//b",
    ] {
        assert!(scan(&root, Some(path)).is_err(), "{path}");
    }
    let vault = scan(&root, None).unwrap();
    assert_eq!(vault.notes.len(), 1);
    assert!(vault.attachments.is_empty());
    assert_eq!(
        vault
            .issues
            .iter()
            .map(|i| i.reason.as_str())
            .collect::<Vec<_>>(),
        [
            "invalid_utf8",
            "invalid_markdown",
            "oversized_note",
            "oversized_attachment"
        ]
    );
    let mut budget = MAX_ATTACHMENT;
    assert!(read(&root, "Pic.png", MAX_ATTACHMENT + 1, &mut budget).is_err());
}

#[test]
fn links_are_never_imported_or_followed_even_as_selected_roots() {
    let (_dir, root) = fixture();
    let outside = root.parent().unwrap().join("Outside");
    put(&outside, "Keep.md", "private");
    let alias = root.join("Alias");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &alias).unwrap();
    #[cfg(windows)]
    if let Err(err) = std::os::windows::fs::symlink_dir(&outside, &alias) {
        if err.raw_os_error() == Some(1314) {
            return; // Windows without permission to create symbolic links.
        }
        panic!("{err}");
    }
    assert!(scan(&alias, None).is_err());
    assert!(scan(&root, Some("Alias")).is_err());
    let vault = scan(&root, None).unwrap();
    assert!(vault.notes.is_empty());
    assert_eq!(vault.issues[0].reason, "excluded");
}

#[test]
fn links_by_title_require_a_unique_match_and_yield_to_paths() {
    let (_dir, root) = fixture();
    put(
        &root,
        "A.md",
        "[[Pier plan]] [[Beacon]] [[Harbor]] [[20% off]] [[50%20sale]]",
    );
    put(&root, "B.md", "---\ntitle: Pier plan\n---\nBody");
    put(&root, "C.md", "---\ntitle: Beacon\n---\nBody");
    put(&root, "D.md", "---\ntitle: BEACON\n---\nBody");
    put(&root, "E.md", "---\ntitle: Harbor\n---\nBody");
    put(&root, "Harbor.md", "Canonical file");
    put(&root, "20% off.md", "Literal percent");
    put(&root, "50%20sale.md", "Literal sequence");
    put(&root, "50 sale.md", "Encoded alternative");
    let vault = scan(&root, None).unwrap();
    let a = vault.notes.iter().find(|n| n.path == "A.md").unwrap();
    assert_eq!(a.links, ["20% off.md", "50%20sale.md", "B.md", "Harbor.md"]);
    assert_eq!(vault.issues.len(), 1);
    assert_eq!(vault.issues[0].reason, "ambiguous_link");
    assert_eq!(vault.issues[0].target, "Beacon");
}

#[test]
fn case_fold_before_limits_and_keep_escape_targets_private() {
    let (_dir, root) = fixture();
    let tags = "#Map #map #MAP ".repeat(120);
    put(
        &root,
        "A/Index.md",
        format!("{tags} [[../../private]] [outside](../../private.md)"),
    );
    let vault = scan(&root, None).unwrap();
    assert_eq!(vault.notes[0].tags, ["map"]);
    assert_eq!(vault.issues.len(), 2);
    assert!(
        vault
            .issues
            .iter()
            .all(|i| i.reason == "excluded_link" && i.target.is_empty())
    );
}

#[test]
fn hard_links_to_unselected_files_abort_the_scan() {
    let (_dir, root) = fixture();
    let outside = root.parent().unwrap().join("Source.md");
    fs::write(&outside, "Keep outside").unwrap();
    fs::hard_link(outside, root.join("Alias.md")).unwrap();
    assert!(scan(&root, None).is_err());
}
