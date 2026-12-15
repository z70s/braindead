use super::{Entry, Game, MARKER, absent, once, snapshot};
use std::fs;

fn no_private_copy(game: &Game, canaries: &[&str]) {
    for (path, entry) in snapshot(&game.home) {
        if let Entry::File(_, bytes) = entry {
            for canary in canaries {
                assert!(
                    !bytes
                        .windows(canary.len())
                        .any(|part| part == canary.as_bytes()),
                    "private state contains {canary} in {path:?}"
                );
            }
        }
    }
}

#[test]
fn rejects_bad_options_before_persisting_anything() {
    let game = Game::new();
    game.module("src/Radar.luau", "FindVessels");
    game.reject(&["onboard"]);
    game.reject(&["onboard", "--action", "publish"]);
    for (flag, arg) in [
        ("--budget", "127"),
        ("--budget", "16001"),
        ("--limit", "0"),
        ("--limit", "101"),
        ("--offset", "-1"),
        ("--query", "FindVessels"),
    ] {
        game.reject(&["onboard", "--action", "apply", flag, arg]);
    }
    assert!(snapshot(&game.home).is_empty());
}

#[test]
fn refuses_external_roots_nested_games_and_home_overlap() {
    let mut game = Game::new();
    let outside = game.sandbox.path().join("outside");
    fs::create_dir(&outside).unwrap();
    game.write("src/Nested/default.project.json", MARKER);
    game.module("src/Nested/src/Other.luau", "ForeignRoute");
    game.module("src/Beacon.luau", "SignalShips");
    for path in [
        "../outside",
        outside.to_str().unwrap(),
        "src/../../outside",
        r"..\outside",
        "src/Nested",
        "src/Nested/src",
        "src/Beacon.luau",
    ] {
        game.reject(&["onboard", "--action", "apply", "--path", path]);
    }
    assert!(snapshot(&game.home).is_empty());
    game.home = game.root.join("src");
    game.reject(&["onboard", "--action", "apply"]);
    game.home = game.sandbox.path().to_path_buf();
    game.reject(&["onboard", "--action", "apply"]);
}

#[test]
fn an_escaping_project_mapping_cannot_enable_discovery() {
    let game = Game::new();
    game.module("src/Beacon.luau", "SignalShips");
    fs::create_dir(game.sandbox.path().join("outside")).unwrap();
    game.write(
        "default.project.json",
        MARKER.replace("\"src\"", "\"../outside\""),
    );
    game.miss("SignalShips");
    game.reject(&["onboard", "--action", "apply"]);
    assert!(snapshot(&game.home).is_empty());
}

#[test]
fn only_safe_local_facts_survive_and_scripts_remain_inert() {
    let game = Game::new();
    let script = "src/Beacon.luau";
    game.write(
        script,
        r#"-- CommentCanary
local Beacon = {}
function Beacon.SignalShips() return "StringCanary" end
if io and io.open then
    local output = io.open("execution-canary.txt", "w")
    if output then output:close() end
end
error("ExecutionCanary")
return Beacon
"#,
    );
    game.module(".hidden/Cove.luau", "HiddenCanary");
    game.module("private/Notes.luau", "PersonalCanary");
    game.module("src/Secrets.luau", "ExcludedCanary");
    game.write("other/default.project.json", MARKER);
    game.module("other/src/Island.luau", "NestedCanary");
    game.write("src/Unknown.bin", b"\x00\xffBinaryCanary");
    let canaries = [
        "CommentCanary",
        "StringCanary",
        "ExecutionCanary",
        "HiddenCanary",
        "PersonalCanary",
        "ExcludedCanary",
        "NestedCanary",
        "BinaryCanary",
    ];
    for action in ["preview", "apply", "refresh", "status"] {
        let report = game.onboard(action, &[]);
        if action == "preview" {
            once(&report, script);
        }
        absent(&report, &canaries);
    }
    let brief = game.brief("SignalShips");
    once(&brief["onboard"], script);
    absent(&brief, &canaries);
    for query in [
        "HiddenCanary",
        "NestedCanary",
        "PersonalCanary",
        "ExcludedCanary",
    ] {
        game.miss(query);
    }
    no_private_copy(&game, &canaries);
}

#[cfg(any(unix, windows))]
#[test]
fn file_and_directory_links_cannot_import_sibling_data() {
    #[cfg(unix)]
    use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};
    #[cfg(windows)]
    use std::os::windows::fs::{symlink_dir, symlink_file};

    let game = Game::new();
    let outside = game.sandbox.path().join("sibling");
    fs::create_dir(&outside).unwrap();
    let source = outside.join("Shoal.luau");
    fs::write(
        &source,
        "local Api = {}\nfunction Api.SiblingCanary() end\nreturn Api\n",
    )
    .unwrap();
    let before = snapshot(&outside);
    game.module("src/Beacon.luau", "SignalShips");
    let link = symlink_dir(&outside, game.root.join("src/Linked"));
    #[cfg(windows)]
    if link.as_ref().is_err_and(|e| e.raw_os_error() == Some(1314)) {
        eprintln!("Windows denied symlink creation (privilege not held)");
        return;
    }
    link.unwrap();
    symlink_file(source, game.root.join("src/Alias.luau")).unwrap();
    game.reject(&["onboard", "--action", "apply", "--path", "src/Linked"]);
    for action in ["preview", "apply", "refresh", "status"] {
        let report = game.onboard(action, &[]);
        absent(&report, &["SiblingCanary", "Shoal.luau", "src/Alias.luau"]);
    }
    game.miss("SiblingCanary");
    game.hit("SignalShips", "src/Beacon.luau");
    no_private_copy(&game, &["SiblingCanary", "Shoal.luau"]);
    assert_eq!(snapshot(&outside), before);
}
