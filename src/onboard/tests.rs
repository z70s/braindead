use super::*;
use std::path::Path;
use tempfile::tempdir;
const PROJECT: &str =
    r#"{"name":"Harbor","tree":{"$className":"DataModel","ReplicatedStorage":{"$path":"src"}}}"#;
const POLICY: &str =
    "local CargoReceipt = {}\nfunction CargoReceipt.claim() return 7 end\nreturn CargoReceipt\n";

fn game(base: &Path, name: &str, init: bool) -> Store {
    let dir = base.join(name);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("default.project.json"), PROJECT).unwrap();
    fs::write(dir.join("src/CargoReceipt.luau"), POLICY).unwrap();
    Store::open_in(&dir, init, Some(base.join("local"))).unwrap()
}

fn run_action(store: &Store, action: &str) -> Value {
    dispatch(store, json!({"action":action})).unwrap()
}

#[test]
fn preview_and_status_are_read_only_then_refresh_reconciles_source_bytes() {
    let tmp = tempdir().unwrap();
    let s = game(tmp.path(), "a", false);
    assert_eq!(run_action(&s, "status")["total"], 0);
    let planned = run_action(&s, "preview");
    assert_eq!(planned["counts"]["new"], 1);
    assert_eq!(planned["items"][0]["kind"], "script");
    assert!(planned["untrusted"] == true && planned["derived"] == true);
    assert!(!s.local_home().exists());
    let saved = run_action(&s, "apply");
    assert_eq!(saved["scope"], "private");
    assert_eq!(saved["counts"]["new"], 1);
    assert_eq!(run_action(&s, "refresh")["counts"]["unchanged"], 1);
    let file = s.root.join("src/CargoReceipt.luau");
    let time = file.metadata().unwrap().modified().unwrap();
    fs::write(&file, POLICY.replace('7', "9")).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(time)
        .unwrap();
    assert_eq!(run_action(&s, "refresh")["counts"]["changed"], 1);
    fs::remove_file(file).unwrap();
    assert_eq!(run_action(&s, "refresh")["counts"]["removed"], 1);
    assert_eq!(run_action(&s, "status")["total"], 0);
    assert!(!s.root.join(".braindead").exists());
    assert!(!s.root.join("AGENTS.md").exists());
}

#[test]
fn auto_works_before_init_checks_live_sources_and_stays_project_private() {
    let tmp = tempdir().unwrap();
    let first = game(tmp.path(), "first", false);
    let other = game(tmp.path(), "second", false);
    fs::remove_file(other.root.join("src/CargoReceipt.luau")).unwrap();
    for _ in 0..2 {
        let v = auto(&first, Some("find cargo receipt"), None)
            .unwrap()
            .unwrap();
        assert_eq!(v["items"][0]["path"], "src/CargoReceipt.luau");
        assert!(v.to_string().len() <= 360);
        assert!(v["derived"] == true && v["untrusted"] == true);
    }
    assert!(
        auto(&first, Some("unrelated neural weather"), None)
            .unwrap()
            .is_none()
    );
    assert!(auto(&other, Some("cargo receipt"), None).unwrap().is_none());
    assert!(
        auto(&first, None, Some("src/CargoReceipt.luau"))
            .unwrap()
            .is_some()
    );
    assert!(!first.root.join(".braindead").exists());
    assert!(!first.local_home().join("library").exists());
    fs::remove_file(first.root.join("src/CargoReceipt.luau")).unwrap();
    assert!(auto(&first, Some("cargo receipt"), None).unwrap().is_none());
    assert!(
        auto(&first, None, Some("src/CargoReceipt.luau"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn selected_subtree_preserves_other_records_and_paginates() {
    let tmp = tempdir().unwrap();
    let s = game(tmp.path(), "selected", true);
    fs::create_dir(s.root.join("second")).unwrap();
    fs::write(s.root.join("second/Queue.luau"), "return {}").unwrap();
    let apply = run_action(&s, "apply");
    assert_eq!(apply["total"], 2);
    fs::remove_file(s.root.join("src/CargoReceipt.luau")).unwrap();
    let refresh = dispatch(&s, json!({"action":"refresh","path":"src"})).unwrap();
    assert_eq!(refresh["counts"]["removed"], 1);
    assert_eq!(run_action(&s, "status")["total"], 1);
    for i in 0..6 {
        fs::write(s.root.join(format!("src/Queue{i}.luau")), "return {}").unwrap();
    }
    let mut offset = 0;
    let mut items = BTreeSet::new();
    loop {
        let page = dispatch(
            &s,
            json!({"action":"preview","budget":256,"limit":2,"offset":offset}),
        )
        .unwrap();
        assert!(page.to_string().len() < 256 * 3);
        assert_eq!(page["estimated_tokens"], cost(&page));
        for row in page["items"].as_array().unwrap() {
            assert!(items.insert(row["path"].to_string()));
        }
        let Some(next) = page["next_offset"].as_u64() else {
            break;
        };
        assert!(next > offset);
        offset = next;
    }
    assert_eq!(items.len(), 7);
    let tiny = dispatch(&s, json!({"action":"preview","budget":128})).unwrap();
    assert!(cost(&tiny) <= 128 && tiny["partial"] == true);
}

#[test]
fn unsafe_inputs_nested_projects_and_hidden_data_are_excluded() {
    let tmp = tempdir().unwrap();
    let s = game(tmp.path(), "outer", false);
    let nested = s.root.join("src/inner");
    fs::create_dir_all(nested.join("src")).unwrap();
    fs::write(nested.join("different.project.json"), PROJECT).unwrap();
    fs::write(nested.join("src/Unrelated.luau"), POLICY).unwrap();
    fs::write(s.root.join("src/Secrets.lua"), "return 33").unwrap();
    fs::write(s.root.join("src/.hidden.luau"), POLICY).unwrap();
    fs::write(
        s.root.join("src/Unsafe.luau"),
        "-- password=synthetic\nreturn {}",
    )
    .unwrap();
    let outside = tmp.path().join("external.luau");
    fs::write(&outside, POLICY).unwrap();
    fs::hard_link(&outside, s.root.join("src/External.luau")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, s.root.join("src/Symlink.luau")).unwrap();
    let p = run_action(&s, "preview");
    assert_eq!(p["total"], 1);
    assert_eq!(p["items"][0]["path"], "src/CargoReceipt.luau");
    assert!(!p.to_string().contains("synthetic"));
    for sub in [
        "",
        "..",
        "/src",
        "src/../other",
        "C:\\temp",
        "src/inner/src",
        "src/.git",
        "src/CargoReceipt.luau",
    ] {
        assert!(
            dispatch(&s, json!({"action":"apply","path":sub})).is_err(),
            "{sub}"
        );
    }
    for path in [
        "src/External.luau",
        "src/inner/src/Unrelated.luau",
        "src/Secrets.lua",
        ".git/config",
    ] {
        assert!(auto(&s, None, Some(path)).unwrap().is_none(), "{path}");
    }
    for invalid in [
        json!({"action":"apply","scope":"global"}),
        json!({"action":"write"}),
        json!({"action":"apply","limit":0}),
        json!({"action":"apply","path":null}),
        json!({"action":"refresh","budget":127}),
        json!({"action":"preview","limit":101}),
    ] {
        assert!(dispatch(&s, invalid).is_err());
    }
}

#[test]
fn import_is_deferred_until_init_then_reuses_private_original() {
    let tmp = tempdir().unwrap();
    let s = game(tmp.path(), "deferred", false);
    let png = s.root.join("src/Badge.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([36, 98, 168, 255]))
        .save(&png)
        .unwrap();
    let before = run_action(&s, "apply");
    assert_eq!(before["counts"]["deferred"], 1);
    assert_eq!(before["continuation"]["requires_init"], true);
    let status = run_action(&s, "status");
    assert_eq!(status["continuation"], before["continuation"]);
    assert_eq!(status["counts"]["deferred"], 1);
    let small = dispatch(&s, json!({"action":"status","budget":128})).unwrap();
    assert!(cost(&small) <= 128);
    assert_eq!(small["continuation"], before["continuation"]);
    assert!(!s.root.join(".braindead").exists());
    assert!(!s.local_home().join("library").exists());
    let game = Store::open_in(&s.root, true, Some(s.local_home().to_owned())).unwrap();
    let imported = run_action(&game, "refresh");
    assert_eq!(imported["counts"]["imported"], 1, "{imported}");
    let find_asset = |v: &Value| {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["path"] == "src/Badge.png")
            .unwrap()["asset"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let id = find_asset(&imported);
    assert!(!id.is_empty());
    let unchanged = run_action(&game, "refresh");
    assert_eq!(find_asset(&unchanged), id);
    assert_eq!(unchanged["counts"]["imported"], 0);
    assert_eq!(unchanged["counts"]["originals"], 1);
    assert!(unchanged.get("continuation").is_none());
}

#[test]
fn cheap_status_preserves_total_and_does_not_confuse_a_directory_with_a_prefix() {
    let tmp = tempdir().unwrap();
    let s = game(tmp.path(), "summary", false);
    for i in 0..103 {
        fs::write(s.root.join(format!("src/Reader{i}.lua")), "return {}").unwrap();
    }
    fs::create_dir(s.root.join("src2")).unwrap();
    fs::write(s.root.join("src2/Copy.lua"), "return {}").unwrap();
    assert_eq!(run_action(&s, "apply")["total"], 105);
    let p = dispatch(&s, json!({"action":"status","offset":98,"limit":2})).unwrap();
    assert_eq!(p["next_offset"], 100);
    assert_eq!(p["total"], 105);
    let p = dispatch(
        &s,
        json!({"action":"status","offset":100,"limit":5,"budget":16000}),
    )
    .unwrap();
    assert_eq!(p["items"].as_array().unwrap().len(), 5);
    assert!(p["next_offset"].is_null());
    let sub = dispatch(&s, json!({"action":"status","path":"src"})).unwrap();
    assert_eq!(sub["total"], 104);
}

#[test]
fn nested_games_offer_names_but_no_content() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("collection");
    fs::create_dir_all(&root).unwrap();
    game(&root, "north", false);
    game(&root, "south", false);
    let unbound = Store::open_in(&root, false, Some(tmp.path().join("private"))).unwrap();
    let choices = auto(&unbound, Some("cargo receipt"), None)
        .unwrap()
        .unwrap();
    assert_eq!(
        choices,
        json!({"select_root":true,"projects":["north","south"]})
    );
    assert_eq!(
        run_action(&unbound, "preview")["projects"],
        choices["projects"]
    );
    assert!(dispatch(&unbound, json!({"action":"apply"})).is_err());
    assert!(!unbound.local_home().exists());
}

#[test]
fn markdown_headings_are_discoverable_without_storing_the_document_body() {
    let tmp = tempdir().unwrap();
    let s = game(tmp.path(), "notes", false);
    fs::create_dir_all(s.root.join("docs")).unwrap();
    fs::write(
        s.root.join("docs/Design.md"),
        "# Compass Rewards\n\nSyntheticBodyMarker must never enter a derived record.\n",
    )
    .unwrap();
    let data = run_action(&s, "apply");
    assert_eq!(data["counts"]["originals"], 0);
    assert!(!data.to_string().contains("SyntheticBodyMarker"));
    let hint = auto(&s, Some("compass rewards"), None).unwrap().unwrap();
    assert_eq!(hint["items"][0]["path"], "docs/Design.md");
    assert!(!hint.to_string().contains("SyntheticBodyMarker"));
    let cache = safe::Cache::open(&s, false).unwrap();
    for file in ["catalog.json", "overview.json", "terms.json"] {
        let raw = cache.read(file, MAX_CACHE).unwrap().unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("SyntheticBodyMarker"));
    }
}

#[test]
fn unchanged_images_reselect_styles_and_surface_real_ambiguity() {
    let tmp = tempdir().unwrap();
    let s = game(tmp.path(), "reselect", true);
    fs::create_dir_all(s.root.join("hud")).unwrap();
    image::RgbaImage::from_pixel(8, 8, image::Rgba([36, 98, 168, 255]))
        .save(s.root.join("hud/play_button.png"))
        .unwrap();
    let first = run_action(&s, "apply");
    let id = first["items"][0]["asset"].as_str().unwrap();
    let save = |name: &str| {
        crate::style::dispatch(
            &s,
            json!({"action":"save","area":"hud",
        "component":"button","data":{"name":name}}),
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let style = save("Approved");
    let assigned = run_action(&s, "refresh");
    assert_eq!(assigned["items"][0]["style"], style);
    assert_eq!(assigned["items"][0]["asset"], id);
    assert_eq!(assigned["counts"]["imported"], 0);
    let other = save("Alternative");
    let conflict = run_action(&s, "refresh");
    assert_eq!(conflict["issues"]["style_ambiguous"], 1);
    assert_eq!(conflict["items"][0]["style_ambiguous"], true);
    assert!(conflict["items"][0].get("style").is_none());
    for id in [style, other] {
        crate::style::dispatch(&s, json!({"action":"save","id":id,"data":{"active":false}}))
            .unwrap();
    }
    let cleared = run_action(&s, "refresh");
    assert!(cleared["items"][0].get("style").is_none());
    assert!(cleared["items"][0].get("style_ambiguous").is_none());
}

#[test]
fn missing_conflicting_and_overlapping_roots_do_not_create_state() {
    let tmp = tempdir().unwrap();
    let s = game(tmp.path(), "project", false);
    let overlap = Store::open_in(&s.root, false, Some(s.root.join("home"))).unwrap();
    assert!(dispatch(&overlap, json!({"action":"apply"})).is_err());
    assert!(
        auto(&overlap, Some("cargo receipt"), None)
            .unwrap()
            .is_none()
    );
    fs::remove_file(s.root.join("default.project.json")).unwrap();
    assert!(auto(&s, Some("cargo receipt"), None).unwrap().is_none());
    fs::write(s.root.join("a.project.json"), PROJECT).unwrap();
    fs::write(s.root.join("b.project.json"), PROJECT).unwrap();
    assert!(auto(&s, Some("cargo receipt"), None).unwrap().is_none());
    assert!(dispatch(&s, json!({"action":"apply"})).is_err());
    assert!(!s.local_home().exists());
}
