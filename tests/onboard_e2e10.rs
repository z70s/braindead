//! Agent acceptance tests for onboarding. No Studio, repository fixtures or shared home.
#[path = "onboard_e2e10/mod.rs"]
mod onboard_e2e10;

use onboard_e2e10::*;
use std::fs;

const FERRY: &str = "src/Port/Ferry.luau";
const WEATHER: &str = "src/Weather/Clouds.luau";

#[test]
fn first_question_finds_the_source_without_init_and_stays_focused() {
    let game = Game::new();
    game.module(FERRY, "BoardPassengers");
    game.module(WEATHER, "ScatterRain");

    // Neither the filename nor the marker contains the requested API.
    let first = game.brief("Where is BoardPassengers?");
    assert!(
        first["warnings"]
            .to_string()
            .contains("Only global notes before init"),
        "{first}"
    );
    let source = item(&first["onboard"], FERRY);
    assert_eq!(source["kind"], "script");
    assert!(
        source["symbols"].to_string().contains("BoardPassengers"),
        "{first}"
    );
    absent(&first, &[WEATHER, "ScatterRain"]);
    assert!(
        !snapshot(&game.home).is_empty(),
        "no private state after first brief"
    );
    game.hit("BoardPassengers", FERRY);
    game.hit("ScatterRain", WEATHER);
    game.miss("VolcanicSeismograph");
    let global = game.run(&["brief", "--query", "BoardPassengers", "--scope", "global"]);
    assert!(global.get("onboard").is_none(), "{global}");
    game.run(&["brief", "--query", "BoardPassengers", "--budget", "128"]);
}

#[test]
fn brief_path_before_init_selects_one_source_file_not_a_directory() {
    let game = Game::new();
    game.module(FERRY, "BoardPassengers");
    game.module(WEATHER, "ScatterRain");
    let focused = game.run(&["brief", "--path", FERRY]);
    assert_eq!(item(&focused["onboard"], FERRY)["kind"], "script");
    absent(&focused, &[WEATHER]);
    let windows = game.run(&["brief", "--path", r"src\Port\Ferry.luau"]);
    assert_eq!(windows["onboard"], focused["onboard"]);
    game.reject(&["brief", "--path", "src/Port"]);
    game.reject(&["brief", "--path", "src/Missing.luau"]);
}

#[test]
fn selected_image_remains_available_before_and_after_init() {
    let game = Game::new();
    let png = "art/HarborIcon.png";
    let file = game.root.join(png);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    image::RgbImage::from_pixel(8, 8, image::Rgb([7, 75, 120]))
        .save(&file)
        .unwrap();
    let before = game.run(&["brief", "--path", png]);
    assert_eq!(item(&before["onboard"], png)["kind"], "image");
    fs::create_dir_all(game.root.join(".braindead/entries")).unwrap();
    let after = game.run(&["brief", "--path", png]);
    assert_eq!(after["onboard"], before["onboard"]);
    assert!(after["files"].as_array().unwrap().is_empty());
}

#[test]
fn a_script_alone_or_an_ambiguous_marker_does_not_opt_in() {
    let game = Game::plain();
    game.write("README.md", "# BoardPassengers\n");
    let before = snapshot(&game.home);
    let ordinary = game.brief("BoardPassengers");
    assert!(ordinary.get("onboard").is_none(), "{ordinary}");
    assert!(ordinary["files"].as_array().unwrap().is_empty());
    game.module(FERRY, "BoardPassengers");
    game.miss("BoardPassengers");
    game.write("default.project.json", r#"{"name":"Harbor","tree":{}}"#);
    game.miss("BoardPassengers");
    game.write("default.project.json", MARKER);
    game.write("island.project.json", MARKER.replace("Harbor", "Island"));
    game.miss("BoardPassengers");
    assert_eq!(snapshot(&game.home), before);
}

#[test]
fn preview_pages_all_sources_once_without_initializing_or_persisting() {
    let game = Game::new();
    let paths = [FERRY, WEATHER, "src/Port/Crane.luau"];
    for (i, path) in paths.iter().enumerate() {
        game.module(path, &format!("Operation{i}"));
    }
    let before = game.onboard("status", &[]);
    assert_eq!(before["total"], 0);
    let mut seen = std::collections::BTreeSet::new();
    for offset in 0..paths.len() {
        let page = game.onboard(
            "preview",
            &["--limit", "1", "--offset", &offset.to_string()],
        );
        assert_eq!(page["total"], paths.len(), "{page}");
        assert_eq!(page["items"].as_array().unwrap().len(), 1, "{page}");
        let row = &page["items"][0];
        let path = row["path"].as_str().unwrap();
        assert!(
            paths.contains(&path) && seen.insert(path.to_owned()),
            "{page}"
        );
        assert_eq!(row["status"], "new");
        if seen.len() < paths.len() {
            assert_eq!(page["partial"], true, "{page}");
            assert_eq!(page["next_offset"], offset + 1, "{page}");
        } else {
            assert!(page["next_offset"].is_null(), "{page}");
        }
    }
    let tiny = game.onboard("preview", &["--budget", "128"]);
    assert_eq!(tiny["partial"], true, "{tiny}");
    assert!(
        tiny["next_offset"].as_u64().is_some_and(|n| n > 0)
            || tiny["required_budget"].as_u64().is_some_and(|n| n > 128),
        "{tiny}"
    );
    assert_eq!(game.onboard("status", &[]), before);
    let applied = game.onboard("apply", &[]);
    let stored = game.onboard("status", &[]);
    for path in paths {
        assert_eq!(item(&applied, path)["status"], "new");
        assert_eq!(item(&stored, path)["status"], "stored");
    }
    assert!(!snapshot(&game.home).is_empty());
}

#[test]
fn subdirectory_reports_and_refresh_preserve_the_other_branch() {
    let game = Game::new();
    game.module(FERRY, "BoardPassengers");
    game.module(WEATHER, "ScatterRain");
    let port = ["--path", "src/Port"];
    game.onboard("apply", &[]);
    for action in ["preview", "apply"] {
        let page = game.onboard(action, &port);
        assert_eq!(item(&page, FERRY)["status"], "unchanged");
        absent(&page, &[WEATHER, "ScatterRain"]);
    }
    let crane = "src/Port/Docks/Crane.luau";
    game.module(crane, "LiftFreight");
    let changed = game.onboard("refresh", &port);
    assert_eq!(item(&changed, crane)["status"], "new");
    assert_eq!(item(&changed, FERRY)["status"], "unchanged");
    absent(&changed, &[WEATHER, "ScatterRain"]);
    let status = game.onboard("status", &port);
    assert_eq!(status["total"], 2);
    assert_eq!(item(&status, crane)["status"], "stored");
    absent(&status, &[WEATHER, "ScatterRain"]);
    let all = game.onboard("status", &[]);
    assert_eq!(all["total"], 3);
    assert_eq!(item(&all, WEATHER)["status"], "stored");
    game.hit("LiftFreight", crane);
    game.hit("ScatterRain", WEATHER);
}

#[test]
fn refresh_replaces_equal_length_content_even_with_original_mtime() {
    let game = Game::new();
    let file = game.module(FERRY, "Frostweave");
    let original = fs::metadata(&file).unwrap();
    game.onboard("apply", &[]);
    game.hit("Frostweave", FERRY);

    game.module(FERRY, "Sparkforge");
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(original.modified().unwrap())
        .unwrap();
    let changed = fs::metadata(&file).unwrap();
    assert_eq!(original.len(), changed.len());
    assert_eq!(original.modified().unwrap(), changed.modified().unwrap());
    let report = game.onboard("refresh", &[]);
    assert_eq!(item(&report, FERRY)["status"], "changed");
    assert!(
        item(&report, FERRY)["symbols"]
            .to_string()
            .contains("Sparkforge"),
        "{report}"
    );
    absent(&report, &["Frostweave"]);
    game.miss("Frostweave");
    game.hit("Sparkforge", FERRY);

    let renamed = "src/Port/Launch.luau";
    fs::rename(&file, game.root.join(renamed)).unwrap();
    let moved = game.onboard("refresh", &[]);
    assert_eq!(item(&moved, renamed)["status"], "new");
    assert_eq!(item(&moved, FERRY)["status"], "removed");
    let brief = game.brief("Sparkforge");
    once(&brief["onboard"], renamed);
    absent(&brief, &[FERRY]);
    fs::remove_file(game.root.join(renamed)).unwrap();
    let removed = game.onboard("refresh", &[]);
    assert_eq!(item(&removed, renamed)["status"], "removed");
    game.miss("Sparkforge");
    absent(&game.onboard("status", &[]), &[FERRY, renamed]);
}

#[test]
fn brief_documents_new_sources_on_demand_and_retires_stale_hits() {
    let game = Game::new();
    game.module(FERRY, "BoardPassengers");
    game.hit("BoardPassengers", FERRY);
    let file = game.module(WEATHER, "ScatterRain");
    game.hit("ScatterRain", WEATHER);
    game.module(WEATHER, "SummonThunderstorm");
    game.miss("ScatterRain");
    game.hit("SummonThunderstorm", WEATHER);
    fs::remove_file(file).unwrap();
    game.miss("SummonThunderstorm");
    game.hit("BoardPassengers", FERRY);
}

#[test]
fn identical_modules_keep_distinct_origins_without_repeating_a_path() {
    let game = Game::new();
    let copy = "src/Port/Launch.luau";
    let original = game.module(FERRY, "BoardPassengers");
    fs::copy(&original, game.root.join(copy)).unwrap();
    game.onboard("apply", &[]);
    let refreshed = game.onboard("refresh", &[]);
    assert_eq!(refreshed["total"], 2, "{refreshed}");
    for path in [FERRY, copy] {
        assert_eq!(item(&refreshed, path)["status"], "unchanged");
    }
    let brief = game.brief("BoardPassengers");
    let rows = brief["onboard"]["items"].as_array().unwrap();
    assert!(!rows.is_empty());
    for row in rows {
        let path = row["path"].as_str().unwrap();
        assert!([FERRY, copy].contains(&path), "{brief}");
        once(&brief, path);
    }
    fs::remove_file(original).unwrap();
    let changed = game.onboard("refresh", &[]);
    assert_eq!(item(&changed, FERRY)["status"], "removed");
    assert_eq!(item(&changed, copy)["status"], "unchanged");
    let remaining = game.brief("BoardPassengers");
    once(&remaining["onboard"], copy);
    absent(&remaining, &[FERRY]);
}

#[test]
fn a_private_follow_up_note_and_its_source_are_not_repeated() {
    let game = Game::new();
    game.module(FERRY, "BoardPassengers");
    game.hit("BoardPassengers", FERRY);
    // Model an already initialized checkout without granting any CLI call a game write.
    fs::create_dir_all(game.root.join(".braindead/entries")).unwrap();
    let saved = game.run(&[
        "save",
        "--scope",
        "private",
        "--kind",
        "rule",
        "--path",
        FERRY,
        "--title",
        "BoardPassengers",
        "--text",
        "BoardPassengers requires a stamped ticket.",
    ]);
    let id = saved["id"].as_str().unwrap();
    let brief = game.brief("BoardPassengers");
    once(&brief["memories"], id);
    once(&brief, FERRY);
    let known = game.run(&["brief", "--query", "BoardPassengers", "--known", id]);
    absent(&known, &[id, "stamped ticket"]);
    once(&known, FERRY);
    let targeted = game.run(&["brief", "--path", FERRY, "--query", "BoardPassengers"]);
    assert_eq!(targeted["files"][0]["path"], FERRY, "{targeted}");
}

#[test]
fn matching_project_names_and_source_paths_do_not_share_private_results() {
    let a = Game::new();
    let mut b = Game::new();
    b.home = a.home.clone();
    a.module(FERRY, "Frostweave");
    b.module(FERRY, "Sparkforge");
    a.onboard("apply", &[]);
    assert_eq!(b.onboard("status", &[])["total"], 0);
    b.miss("Frostweave");
    b.hit("Sparkforge", FERRY);
    a.miss("Sparkforge");
    a.hit("Frostweave", FERRY);
    b.onboard("refresh", &[]);
    absent(&a.onboard("status", &[]), &["Sparkforge"]);
    absent(&b.onboard("status", &[]), &["Frostweave"]);
}

#[test]
fn only_explicit_import_adds_a_private_image_and_repeats_reuse_it() {
    let a = Game::new();
    let mut b = Game::new();
    b.home = a.home.clone();
    for game in [&a, &b] {
        fs::create_dir_all(game.root.join(".braindead/entries")).unwrap();
    }
    let path = "art/Moonstone.png";
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 16, image::Rgba([36, 75, 120, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    a.write(path, png.into_inner());
    let assets = ["asset", "--action", "search"];
    once(&a.onboard("preview", &[]), path);
    let first_hint = a.brief("Moonstone");
    assert_eq!(item(&first_hint["onboard"], path)["kind"], "image");
    absent(&first_hint, &["iVBORw0KGgo", "data:image/"]);
    a.onboard("status", &[]);
    assert_eq!(a.run(&assets)["total"], 0);
    let imported = a.onboard("apply", &[]);
    absent(&imported, &["iVBORw0KGgo", "data:image/"]);
    let first = a.run(&assets);
    assert_eq!(first["total"], 1, "{first}");
    let id = first["items"][0]["id"].as_str().unwrap();
    assert_eq!(item(&imported, path)["asset"], id);
    for action in ["apply", "refresh"] {
        let repeated = a.onboard(action, &[]);
        assert_eq!(item(&repeated, path)["status"], "unchanged");
        assert_eq!(item(&repeated, path)["asset"], id);
        assert_eq!(repeated["counts"]["imported"], 0);
        let current = a.run(&assets);
        assert_eq!(current["total"], 1, "{current}");
        assert_eq!(current["items"][0]["id"], id);
        assert_eq!(current["items"][0]["version"], 1);
    }
    assert_eq!(b.run(&assets)["total"], 0);
    b.reject(&["asset", "--action", "get", "--id", id]);
}
