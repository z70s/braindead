//! Public CLI integration tests for the v0.9 agent asset and style library.
//!
//! All scenarios exercise the compiled `braindead` binary strictly through its
//! public `--root` / `--json` CLI interface with isolated temporary game roots
//! and an isolated `BRAINDEAD_HOME`. No repository assets, Git writes, Studio
//! sessions or internal storage shortcuts are used.

use image::{ImageBuffer, ImageFormat, Rgba};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Sandbox {
    home: TempDir,
}

struct Game {
    root: TempDir,
    home: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().expect("isolated BRAINDEAD_HOME"),
        }
    }

    fn game(&self) -> Game {
        let game = Game {
            root: tempfile::tempdir().expect("isolated game root"),
            home: self.home.path().to_path_buf(),
        };
        let init = game.run(&["init"]);
        assert_eq!(init["ready"], true, "init failed: {init}");
        game
    }

    fn uninitialized_dir(&self) -> TempDir {
        tempfile::tempdir().expect("uninitialized directory")
    }
}

impl Game {
    fn abs_path(&self) -> String {
        clean_abs_path(self.root.path())
    }

    fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let full = self.root.path().join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent directories");
        }
        fs::write(&full, bytes).expect("write test fixture file");
        full
    }

    fn mkdir(&self, rel: &str) -> PathBuf {
        let full = self.root.path().join(rel);
        fs::create_dir_all(&full).expect("create directory");
        full
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_braindead"))
            .env("BRAINDEAD_HOME", &self.home)
            .current_dir(self.root.path())
            .arg("--root")
            .arg(self.root.path())
            .arg("--json")
            .args(args)
            .output()
            .expect("spawn braindead CLI")
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.cli(args);
        assert!(
            out.status.success(),
            "CLI failed for {args:?}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        let parsed: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
            panic!(
                "expected valid JSON object on stdout for {args:?}: {err}\nstdout: {}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        assert!(
            parsed.is_object(),
            "CLI response must be a JSON object for {args:?}: {parsed}"
        );
        parsed
    }

    fn reject(&self, args: &[&str]) -> Value {
        let out = self.cli(args);
        assert!(
            !out.status.success(),
            "expected CLI rejection for {args:?}, got success:\nstdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            out.stdout.is_empty(),
            "rejected CLI call must not write stdout for {args:?}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let err: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|e| {
            panic!(
                "expected JSON error object on stderr for {args:?}: {e}\nstderr: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert!(
            err["code"].as_str().is_some_and(|s| !s.is_empty()),
            "missing error code for {args:?}: {err}"
        );
        assert!(
            err["message"].as_str().is_some_and(|s| !s.is_empty()),
            "missing error message for {args:?}: {err}"
        );
        err
    }

    fn asset(&self, action: &str, extra: &[&str], data: Option<&Value>) -> Value {
        let data_json = data.map(Value::to_string);
        let mut args = vec!["asset", "--action", action];
        args.extend_from_slice(extra);
        if let Some(ref raw) = data_json {
            args.push("--data");
            args.push(raw);
        }
        self.run(&args)
    }

    fn asset_reject(&self, action: &str, extra: &[&str], data: Option<&Value>) -> Value {
        let data_json = data.map(Value::to_string);
        let mut args = vec!["asset", "--action", action];
        args.extend_from_slice(extra);
        if let Some(ref raw) = data_json {
            args.push("--data");
            args.push(raw);
        }
        self.reject(&args)
    }

    fn style(&self, action: &str, extra: &[&str], data: Option<&Value>) -> Value {
        let data_json = data.map(Value::to_string);
        let mut args = vec!["style", "--action", action];
        args.extend_from_slice(extra);
        if let Some(ref raw) = data_json {
            args.push("--data");
            args.push(raw);
        }
        self.run(&args)
    }

    fn style_reject(&self, action: &str, extra: &[&str], data: Option<&Value>) -> Value {
        let data_json = data.map(Value::to_string);
        let mut args = vec!["style", "--action", action];
        args.extend_from_slice(extra);
        if let Some(ref raw) = data_json {
            args.push("--data");
            args.push(raw);
        }
        self.reject(&args)
    }
}

fn clean_abs_path(path: &Path) -> String {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    #[cfg(windows)]
    if let Some(stripped) = text.strip_prefix(r"\\?\")
        && stripped.as_bytes().get(1) == Some(&b':')
    {
        return stripped.to_owned();
    }
    text.into_owned()
}

fn make_png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_fn(width, height, |x, y| Rgba(pixel(x, y)));
    let mut bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .expect("encode PNG");
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "generated bytes must have valid PNG signature"
    );
    bytes
}

fn clamp_u8(v: i16) -> u8 {
    v.clamp(0, 255) as u8
}

/// Warm crimson-and-amber horizontal emblem PNG.
/// A small `shift` produces a visually close variant with distinct bytes.
fn warm_flame_png(shift: i16) -> Vec<u8> {
    make_png(128, 128, |x, y| {
        let band = (44..84).contains(&y);
        let center = (32..96).contains(&x) && band;
        let base = if center {
            [248, 178, 36, 255]
        } else if band {
            [232, 92, 24, 255]
        } else {
            let grad = ((x + y) / 4) as i16;
            [210, 48 + grad.min(60), 22, 255]
        };
        [
            clamp_u8(base[0] + shift),
            clamp_u8(base[1] + shift),
            clamp_u8(base[2] + shift),
            255,
        ]
    })
}

/// Cool navy-and-cyan vertical striped PNG, visually distant from `warm_flame_png`.
fn cold_ocean_png() -> Vec<u8> {
    make_png(128, 128, |x, y| {
        let stripe = (x / 16) % 2 == 0;
        if stripe {
            [12, 68, 224, 255]
        } else if y < 64 {
            [18, 176, 232, 255]
        } else {
            [10, 32, 140, 255]
        }
    })
}

/// Emerald diamond crest PNG.
fn emerald_crest_png() -> Vec<u8> {
    make_png(96, 96, |x, y| {
        let dx = x.abs_diff(48);
        let dy = y.abs_diff(48);
        if dx + dy < 28 {
            [36, 214, 118, 255]
        } else if dx + dy < 38 {
            [228, 196, 62, 255]
        } else {
            [18, 42, 34, 255]
        }
    })
}

/// Magenta striped emblem PNG (distinct bytes and palette from `emerald_crest_png`).
fn magenta_crest_png() -> Vec<u8> {
    make_png(96, 96, |x, y| {
        if ((x + y) / 8) % 2 == 0 {
            [224, 34, 176, 255]
        } else {
            [88, 18, 132, 255]
        }
    })
}

fn require_id(value: &Value) -> String {
    value["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| panic!("expected non-empty string id in response: {value}"))
        .to_owned()
}

fn search_ids(value: &Value) -> Vec<String> {
    assert!(
        value["partial"].is_boolean(),
        "search response must include boolean `partial`: {value}"
    );
    let items = value["items"]
        .as_array()
        .unwrap_or_else(|| panic!("search response must include array `items`: {value}"));
    items
        .iter()
        .map(|item| {
            item["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| panic!("search item missing string id: {item}"))
                .to_owned()
        })
        .collect()
}

fn assert_no_acl_leaks(value: &Value, forbidden_substrings: &[&str]) {
    fn walk(v: &Value) {
        match v {
            Value::Object(map) => {
                for (k, child) in map {
                    assert!(
                        !matches!(
                            k.as_str(),
                            "acl" | "grants" | "allowed_projects" | "granted_projects"
                        ),
                        "ACL internal key `{k}` leaked in response: {v}"
                    );
                    walk(child);
                }
            }
            Value::Array(arr) => {
                for child in arr {
                    walk(child);
                }
            }
            _ => {}
        }
    }
    walk(value);
    let raw = value.to_string();
    for secret in forbidden_substrings {
        assert!(
            !raw.contains(secret),
            "forbidden path/token `{secret}` leaked in response: {value}"
        );
    }
}

fn json_contains_str(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(s) => s.contains(needle),
        Value::Array(arr) => arr.iter().any(|v| json_contains_str(v, needle)),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| k.contains(needle) || json_contains_str(v, needle)),
        _ => false,
    }
}

fn extract_dependency_ids(record: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(deps) = record.get("dependencies").and_then(Value::as_array) else {
        return out;
    };
    for dep in deps {
        if let Some(id) = dep.as_str() {
            out.insert(id.to_owned());
        } else if let Some(id) = dep.get("id").and_then(Value::as_str) {
            out.insert(id.to_owned());
        }
    }
    out
}

fn collect_version_numbers(value: &Value, out: &mut BTreeSet<u64>) {
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get("version").and_then(Value::as_u64) {
                out.insert(v);
            }
            for child in map.values() {
                collect_version_numbers(child, out);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                collect_version_numbers(child, out);
            }
        }
        _ => {}
    }
}

#[test]
fn generated_png_survives_source_deletion_and_restores_byte_identical_in_granted_project() {
    let sandbox = Sandbox::new();
    let game_a = sandbox.game();
    let game_b = sandbox.game();

    let original_bytes = emerald_crest_png();
    let source = game_a.write("art/royal_crest.png", &original_bytes);

    let imported = game_a.asset(
        "import",
        &["--path", "art/royal_crest.png", "--scope", "project"],
        Some(&json!({
            "name": "Royal Crest",
            "kind": "icon",
            "tags": ["hud", "crest", "emerald"],
            "description": "Primary HUD crest badge"
        })),
    );
    let asset_id = require_id(&imported);

    // Delete the original source PNG from project A before sharing and restoring.
    fs::remove_file(&source).expect("delete original PNG");
    assert!(!source.exists());

    // Explicitly grant the asset to project B by absolute project path.
    let grant_data = json!({"project": game_b.abs_path()});
    let granted = game_a.asset("grant", &["--id", &asset_id], Some(&grant_data));
    assert_eq!(require_id(&granted), asset_id);

    // Project B discovers the asset through public search, inspects it, and restores it.
    let found = game_b.asset("search", &["--query", "Royal Crest"], None);
    let found_ids = search_ids(&found);
    assert!(
        found_ids.iter().any(|id| id == &asset_id),
        "granted project B must find asset {asset_id} in search: {found}"
    );

    let fetched = game_b.asset("get", &["--id", &asset_id], None);
    assert_eq!(require_id(&fetched), asset_id);

    game_b.mkdir("restored");
    let restored = game_b.asset(
        "restore",
        &["--id", &asset_id, "--path", "restored/royal_crest.png"],
        None,
    );
    assert!(restored.is_object(), "restore must return an object");

    let restored_path = game_b.root.path().join("restored/royal_crest.png");
    let restored_bytes = fs::read(&restored_path).expect("read restored PNG in project B");
    assert_eq!(
        restored_bytes, original_bytes,
        "restored PNG in granted project must be byte-for-byte identical to deleted original"
    );

    // No-clobber: restoring onto an existing destination must be rejected.
    game_b.asset_reject(
        "restore",
        &["--id", &asset_id, "--path", "restored/royal_crest.png"],
        None,
    );
    assert_eq!(
        fs::read(&restored_path).unwrap(),
        original_bytes,
        "rejected restore must leave existing file unchanged"
    );

    // Traversal and metadata paths must be rejected.
    game_b.asset_reject(
        "restore",
        &["--id", &asset_id, "--path", "../escape.png"],
        None,
    );
    game_b.asset_reject(
        "restore",
        &["--id", &asset_id, "--path", ".braindead/escape.png"],
        None,
    );
}

#[test]
fn private_and_ungranted_projects_stay_isolated_for_assets_and_styles() {
    let sandbox = Sandbox::new();
    let owner = sandbox.game();
    let granted = sandbox.game();
    let ungranted = sandbox.game();
    let uninitialized = sandbox.uninitialized_dir();

    // --- Asset isolation ---
    let private_png = warm_flame_png(0);
    let shared_png = cold_ocean_png();
    owner.write("art/secret_badge.png", &private_png);
    owner.write("art/shared_banner.png", &shared_png);

    // Direct global creation is disallowed; global requires an explicit grant.
    owner.asset_reject(
        "import",
        &["--path", "art/shared_banner.png", "--scope", "global"],
        Some(&json!({"name": "Illegal Global", "kind": "icon"})),
    );

    // Default scope is private and never grantable.
    let private_asset = owner.asset(
        "import",
        &["--path", "art/secret_badge.png"],
        Some(&json!({
            "name": "Secret Private Emblem",
            "kind": "icon",
            "tags": ["confidential", "emblem"]
        })),
    );
    let private_asset_id = require_id(&private_asset);

    owner.asset_reject(
        "grant",
        &["--id", &private_asset_id],
        Some(&json!({"project": granted.abs_path()})),
    );
    owner.asset_reject(
        "grant",
        &["--id", &private_asset_id],
        Some(&json!({"global": true})),
    );

    let owner_get_private = owner.asset("get", &["--id", &private_asset_id], None);
    assert_eq!(require_id(&owner_get_private), private_asset_id);

    // Project-scoped asset starts hidden from every other project.
    let shared_asset = owner.asset(
        "import",
        &["--path", "art/shared_banner.png", "--scope", "project"],
        Some(&json!({
            "name": "Shared Guild Banner",
            "kind": "texture",
            "tags": ["guild", "banner"]
        })),
    );
    let shared_asset_id = require_id(&shared_asset);

    for other in [&granted, &ungranted] {
        other.mkdir("attempt");
        assert!(
            !search_ids(&other.asset("search", &["--query", "Secret Private"], None))
                .contains(&private_asset_id),
            "private asset must not appear in other project search"
        );
        assert!(
            !search_ids(&other.asset("search", &["--query", "Shared Guild"], None))
                .contains(&shared_asset_id),
            "ungranted project asset must not appear in other project search"
        );
        other.asset_reject("get", &["--id", &private_asset_id], None);
        other.asset_reject("get", &["--id", &shared_asset_id], None);
        other.asset_reject(
            "restore",
            &["--id", &private_asset_id, "--path", "attempt/p.png"],
            None,
        );
        other.asset_reject(
            "restore",
            &["--id", &shared_asset_id, "--path", "attempt/s.png"],
            None,
        );
        other.asset_reject("history", &["--id", &shared_asset_id], None);
    }

    // Granting to an uninitialized folder must fail.
    owner.asset_reject(
        "grant",
        &["--id", &shared_asset_id],
        Some(&json!({"project": clean_abs_path(uninitialized.path())})),
    );

    // Grant project asset specifically to `granted`.
    owner.asset(
        "grant",
        &["--id", &shared_asset_id],
        Some(&json!({"project": granted.abs_path()})),
    );

    // `granted` can read & restore it, and responses must not leak ACL internals.
    let granted_get = granted.asset("get", &["--id", &shared_asset_id], None);
    assert_eq!(require_id(&granted_get), shared_asset_id);
    assert_no_acl_leaks(&granted_get, &[&owner.abs_path(), &ungranted.abs_path()]);

    let granted_search = granted.asset("search", &["--query", "Shared Guild"], None);
    assert!(search_ids(&granted_search).contains(&shared_asset_id));
    assert_no_acl_leaks(&granted_search, &[&owner.abs_path(), &ungranted.abs_path()]);

    granted.asset(
        "restore",
        &["--id", &shared_asset_id, "--path", "attempt/allowed.png"],
        None,
    );
    assert_eq!(
        fs::read(granted.root.path().join("attempt/allowed.png")).unwrap(),
        shared_png
    );

    // `ungranted` remains completely isolated from both private and project-granted assets.
    assert!(
        !search_ids(&ungranted.asset("search", &["--query", "Shared Guild"], None))
            .contains(&shared_asset_id),
        "ungranted third project must not see asset granted only to another project"
    );
    ungranted.asset_reject("get", &["--id", &shared_asset_id], None);
    ungranted.asset_reject(
        "restore",
        &["--id", &shared_asset_id, "--path", "attempt/blocked.png"],
        None,
    );
    ungranted.asset_reject(
        "preview",
        &[
            "--id",
            &shared_asset_id,
            "--path",
            "attempt/blocked_prev.png",
        ],
        None,
    );

    // Non-owner (`granted`) cannot re-grant to `ungranted` or globally.
    granted.asset_reject(
        "grant",
        &["--id", &shared_asset_id],
        Some(&json!({"project": ungranted.abs_path()})),
    );
    granted.asset_reject(
        "grant",
        &["--id", &shared_asset_id],
        Some(&json!({"global": true})),
    );

    // Owner explicitly granting global unlocks visibility in `ungranted`.
    owner.asset(
        "grant",
        &["--id", &shared_asset_id],
        Some(&json!({"global": true})),
    );
    assert!(
        search_ids(&ungranted.asset("search", &["--query", "Shared Guild"], None))
            .contains(&shared_asset_id),
        "explicit global grant must expose asset to other initialized projects"
    );
    ungranted.asset(
        "restore",
        &["--id", &shared_asset_id, "--path", "attempt/global.png"],
        None,
    );
    assert_eq!(
        fs::read(ungranted.root.path().join("attempt/global.png")).unwrap(),
        shared_png
    );

    // --- Style isolation ---
    owner.style_reject(
        "save",
        &["--scope", "global", "--area", "lobby"],
        Some(&json!({"name": "Illegal Global Style", "active": true})),
    );

    let private_style = owner.style(
        "save",
        &["--area", "secret_lab"],
        Some(&json!({
            "name": "Owner Private Style",
            "rules": {"colors": {"accent": "#112233"}},
            "tags": ["secret"],
            "active": true
        })),
    );
    let private_style_id = require_id(&private_style);

    owner.style_reject(
        "grant",
        &["--id", &private_style_id],
        Some(&json!({"project": granted.abs_path()})),
    );
    granted.style_reject("get", &["--id", &private_style_id], None);

    let shared_style = owner.style(
        "save",
        &["--scope", "project", "--area", "shared_lobby"],
        Some(&json!({
            "name": "Shared Lobby Style",
            "rules": {"colors": {"primary": "#44AA88"}},
            "tags": ["lobby"],
            "active": true
        })),
    );
    let shared_style_id = require_id(&shared_style);

    granted.style_reject("get", &["--id", &shared_style_id], None);
    ungranted.style_reject("get", &["--id", &shared_style_id], None);

    owner.style(
        "grant",
        &["--id", &shared_style_id],
        Some(&json!({"project": granted.abs_path()})),
    );

    let granted_style_get = granted.style("get", &["--id", &shared_style_id], None);
    assert_eq!(require_id(&granted_style_get), shared_style_id);
    assert_no_acl_leaks(
        &granted_style_get,
        &[&owner.abs_path(), &ungranted.abs_path()],
    );

    let granted_resolve = granted.style("resolve", &["--area", "shared_lobby"], None);
    assert!(
        json_contains_str(&granted_resolve, &shared_style_id),
        "granted project should resolve shared style: {granted_resolve}"
    );

    // Ungranted project cannot read, search, or resolve the style granted only to `granted`.
    ungranted.style_reject("get", &["--id", &shared_style_id], None);
    assert!(
        !search_ids(&ungranted.style("search", &["--query", "Shared Lobby"], None))
            .contains(&shared_style_id)
    );
    let ungranted_resolve = ungranted.style("resolve", &["--area", "shared_lobby"], None);
    assert!(
        !json_contains_str(&ungranted_resolve, &shared_style_id),
        "ungranted project must not resolve another project's style: {ungranted_resolve}"
    );

    // Non-owner cannot re-grant style.
    granted.style_reject(
        "grant",
        &["--id", &shared_style_id],
        Some(&json!({"project": ungranted.abs_path()})),
    );
}

#[test]
fn visual_similarity_search_and_preview_generation() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let other_game = sandbox.game();

    let flame_src = game.write("art/alpha.png", &warm_flame_png(0));
    game.write("art/beta.png", &warm_flame_png(6));
    game.write("art/gamma.png", &cold_ocean_png());

    // Use deliberately unrelated names/tags so matching depends on visual features.
    let flame_id = require_id(&game.asset(
        "import",
        &["--path", "art/alpha.png"],
        Some(&json!({"name": "Alpha One", "kind": "texture", "tags": ["zeta"]})),
    ));
    let ember_id = require_id(&game.asset(
        "import",
        &["--path", "art/beta.png"],
        Some(&json!({"name": "Beta Two", "kind": "texture", "tags": ["kappa"]})),
    ));
    let ocean_id = require_id(&game.asset(
        "import",
        &["--path", "art/gamma.png"],
        Some(&json!({"name": "Gamma Three", "kind": "texture", "tags": ["omega"]})),
    ));

    // Delete original source to ensure preview & visual similarity work from library storage.
    fs::remove_file(&flame_src).expect("remove source flame PNG");

    // Import an identical image as private in another project; it must never leak into `similar`.
    other_game.write("art/private_clone.png", &warm_flame_png(0));
    let other_private_id = require_id(&other_game.asset(
        "import",
        &["--path", "art/private_clone.png"],
        Some(&json!({"name": "Other Project Clone", "kind": "texture"})),
    ));

    // Generate preview PNG to a new project-relative path.
    game.mkdir("previews");
    let preview_resp = game.asset(
        "preview",
        &["--id", &flame_id, "--path", "previews/flame_preview.png"],
        None,
    );
    assert_eq!(require_id(&preview_resp), flame_id);

    let preview_file = game.root.path().join("previews/flame_preview.png");
    let preview_bytes = fs::read(&preview_file).expect("preview PNG file written at --path");
    assert!(
        preview_bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "preview output must be a valid PNG file"
    );
    let decoded = image::load_from_memory(&preview_bytes)
        .expect("decode preview PNG")
        .to_rgba8();
    assert!(
        decoded.width() > 0 && decoded.height() > 0,
        "preview image must have non-zero dimensions"
    );
    let (sum_r, sum_b): (u64, u64) = decoded.pixels().fold((0, 0), |(r, b), p| {
        (r + u64::from(p[0]), b + u64::from(p[2]))
    });
    assert!(
        sum_r > sum_b,
        "preview of warm flame image should remain red-dominant (sum_r={sum_r}, sum_b={sum_b})"
    );

    // No-clobber on preview destination.
    game.asset_reject(
        "preview",
        &["--id", &flame_id, "--path", "previews/flame_preview.png"],
        None,
    );

    // Visual similarity search by existing asset ID.
    let similar = game.asset("similar", &["--id", &flame_id], None);
    let ids = search_ids(&similar);
    assert!(
        !ids.contains(&other_private_id),
        "visual similarity search must never leak private assets from other projects: {similar}"
    );
    let non_self: Vec<&String> = ids.iter().filter(|id| *id != &flame_id).collect();
    assert_eq!(
        non_self.first().map(|s| s.as_str()),
        Some(ember_id.as_str()),
        "visually close warm variant ({ember_id}) must rank #1 ahead of cool blue image ({ocean_id}): {similar}"
    );
    if let Some(ocean_pos) = non_self.iter().position(|id| *id == &ocean_id) {
        assert!(
            ocean_pos > 0,
            "visually distant image must rank strictly below close variant: {similar}"
        );
    }
}

#[test]
fn negative_queries_return_empty_results_without_false_positives() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();

    game.write("art/shield.png", &emerald_crest_png());
    let shield_id = require_id(&game.asset(
        "import",
        &["--path", "art/shield.png"],
        Some(&json!({
            "name": "Medieval Iron Shield",
            "kind": "icon",
            "tags": ["medieval", "armor", "shield"]
        })),
    ));

    let style_id = require_id(&game.style(
        "save",
        &["--area", "castle_hud"],
        Some(&json!({
            "name": "Medieval Stone UI",
            "rules": {"colors": {"stone": "#6E6A63"}},
            "tags": ["medieval", "castle"],
            "active": true
        })),
    ));

    // Unrelated asset search returns an empty items array.
    let no_assets = game.asset("search", &["--query", "quantum_hyperdrive_zxq99"], None);
    assert!(
        search_ids(&no_assets).is_empty(),
        "negative asset query should return empty items: {no_assets}"
    );
    assert_eq!(no_assets["partial"], false, "{no_assets}");

    // Unrelated style search returns an empty items array.
    let no_styles = game.style("search", &["--query", "quantum_hyperdrive_zxq99"], None);
    assert!(
        search_ids(&no_styles).is_empty(),
        "negative style query should return empty items: {no_styles}"
    );
    assert_eq!(no_styles["partial"], false, "{no_styles}");

    // Resolving an unrelated area must not falsely return the medieval style.
    let no_resolve = game.style(
        "resolve",
        &[
            "--area",
            "underwater_submarine_zxq99",
            "--component",
            "sonar",
        ],
        None,
    );
    assert!(
        !json_contains_str(&no_resolve, &style_id) && !json_contains_str(&no_resolve, "#6E6A63"),
        "negative style resolve must not return unrelated style: {no_resolve}"
    );

    // Known-ID exclusion filters out already-known results cleanly.
    let filtered = game.asset(
        "search",
        &["--query", "Medieval Iron Shield", "--known", &shield_id],
        None,
    );
    assert!(
        !search_ids(&filtered).contains(&shield_id),
        "--known must suppress already-known asset id {shield_id}: {filtered}"
    );

    // Nonexistent record IDs fail cleanly with JSON error on stderr.
    game.asset_reject("get", &["--id", "asset-nonexistent-zxq99"], None);
    game.style_reject("get", &["--id", "style-nonexistent-zxq99"], None);

    // Brief with a negative design selector succeeds without inventing unrelated rules.
    let brief = game.run(&[
        "brief",
        "--query",
        "quantum_hyperdrive_zxq99",
        "--area",
        "underwater_submarine_zxq99",
        "--budget",
        "600",
    ]);
    assert!(
        !json_contains_str(&brief, &style_id) && !json_contains_str(&brief, "#6E6A63"),
        "negative brief design lookup must not leak unrelated style: {brief}"
    );
}

#[test]
fn model_asset_with_dependencies_restores_single_file_and_exposes_dependencies_on_get() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let other = sandbox.game();

    let albedo_bytes = warm_flame_png(0);
    let emissive_bytes = cold_ocean_png();
    let model_bytes = br#"<roblox version="4">
  <Item class="Model">
    <Properties>
      <string name="Name">PlasmaTurret</string>
    </Properties>
    <Item class="Part">
      <Properties>
        <string name="Name">Barrel</string>
      </Properties>
    </Item>
  </Item>
</roblox>
"#
    .to_vec();

    let albedo_src = game.write("textures/turret_albedo.png", &albedo_bytes);
    let emissive_src = game.write("textures/turret_emissive.png", &emissive_bytes);
    let model_src = game.write("models/turret.rbxmx", &model_bytes);

    let albedo_id = require_id(&game.asset(
        "import",
        &["--path", "textures/turret_albedo.png"],
        Some(&json!({"name": "Turret Albedo", "kind": "texture", "tags": ["turret"]})),
    ));
    let emissive_id = require_id(&game.asset(
        "import",
        &["--path", "textures/turret_emissive.png"],
        Some(&json!({"name": "Turret Emissive", "kind": "texture", "tags": ["turret"]})),
    ));

    let model_imported = game.asset(
        "import",
        &["--path", "models/turret.rbxmx"],
        Some(&json!({
            "name": "Plasma Turret Model",
            "kind": "model",
            "tags": ["defense", "turret"],
            "dependencies": [albedo_id, emissive_id],
            "description": "Defense turret model with albedo and emissive texture maps"
        })),
    );
    let model_id = require_id(&model_imported);

    // Reject importing a model with an unknown or invisible cross-project dependency.
    other.write("textures/other_private.png", &emerald_crest_png());
    let other_dep_id = require_id(&other.asset(
        "import",
        &["--path", "textures/other_private.png"],
        Some(&json!({"name": "Other Private Dep", "kind": "texture"})),
    ));
    game.asset_reject(
        "import",
        &["--path", "models/turret.rbxmx"],
        Some(&json!({
            "name": "Broken Missing Dep Model",
            "kind": "model",
            "dependencies": ["asset-does-not-exist-999"]
        })),
    );
    game.asset_reject(
        "import",
        &["--path", "models/turret.rbxmx"],
        Some(&json!({
            "name": "Broken Invisible Dep Model",
            "kind": "model",
            "dependencies": [other_dep_id]
        })),
    );

    // Delete all original sources before inspecting and restoring.
    fs::remove_file(&albedo_src).unwrap();
    fs::remove_file(&emissive_src).unwrap();
    fs::remove_file(&model_src).unwrap();

    // `get` on the model exposes its declared dependency IDs.
    let model_get = game.asset("get", &["--id", &model_id], None);
    assert_eq!(require_id(&model_get), model_id);
    let deps = extract_dependency_ids(&model_get);
    assert!(
        deps.contains(&albedo_id) && deps.contains(&emissive_id),
        "model `get` must expose both dependencies ({albedo_id}, {emissive_id}): {model_get}"
    );

    // `restore` on the model writes strictly that single file — never implicit sidecar files.
    let restore_dir = game.mkdir("restore_model");
    game.asset(
        "restore",
        &["--id", &model_id, "--path", "restore_model/turret.rbxmx"],
        None,
    );
    let entries: Vec<PathBuf> = fs::read_dir(&restore_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(
        entries.len(),
        1,
        "restoring a model must write exactly one file to the requested path, got: {entries:?}"
    );
    assert_eq!(
        fs::read(&entries[0]).unwrap(),
        model_bytes,
        "restored model bytes must match original"
    );

    // Each dependency returned by `get` can be restored individually and byte-identically.
    let deps_dir = game.mkdir("restore_deps");
    for (idx, dep_id) in deps.iter().enumerate() {
        let rel = format!("restore_deps/dep_{idx}.png");
        game.asset("restore", &["--id", dep_id, "--path", &rel], None);
        let restored = fs::read(deps_dir.join(format!("dep_{idx}.png"))).unwrap();
        if dep_id == &albedo_id {
            assert_eq!(restored, albedo_bytes);
        } else if dep_id == &emissive_id {
            assert_eq!(restored, emissive_bytes);
        } else {
            panic!("unexpected dependency id returned by get: {dep_id}");
        }
    }
}

#[test]
fn asset_version_history_restore_specific_version_and_activate_rollback() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();

    let v1_bytes = emerald_crest_png();
    let v2_bytes = magenta_crest_png();
    assert_ne!(v1_bytes, v2_bytes);

    let v1_src = game.write("art/badge_v1.png", &v1_bytes);
    let v2_src = game.write("art/badge_v2.png", &v2_bytes);

    // Import version 1.
    let created = game.asset(
        "import",
        &["--path", "art/badge_v1.png"],
        Some(&json!({
            "name": "Rank Badge",
            "kind": "icon",
            "tags": ["rank", "badge"],
            "description": "Version 1 emerald crest"
        })),
    );
    let asset_id = require_id(&created);

    // Import version 2 onto the same asset ID.
    let updated = game.asset(
        "import",
        &["--id", &asset_id, "--path", "art/badge_v2.png"],
        Some(&json!({
            "description": "Version 2 magenta redesign"
        })),
    );
    assert_eq!(require_id(&updated), asset_id);

    fs::remove_file(&v1_src).unwrap();
    fs::remove_file(&v2_src).unwrap();

    // History lists both versions.
    let history = game.asset("history", &["--id", &asset_id], None);
    let mut versions = BTreeSet::new();
    collect_version_numbers(&history, &mut versions);
    assert!(
        versions.contains(&1) && versions.contains(&2),
        "history must report versions 1 and 2: {history}"
    );

    // Specific version `get` works for both versions.
    let get_v1 = game.asset("get", &["--id", &asset_id], Some(&json!({"version": 1})));
    let get_v2 = game.asset("get", &["--id", &asset_id], Some(&json!({"version": 2})));
    assert_eq!(require_id(&get_v1), asset_id);
    assert_eq!(require_id(&get_v2), asset_id);

    // Default restore retrieves active latest version (v2).
    game.mkdir("out");
    game.asset(
        "restore",
        &["--id", &asset_id, "--path", "out/default_latest.png"],
        None,
    );
    assert_eq!(
        fs::read(game.root.path().join("out/default_latest.png")).unwrap(),
        v2_bytes,
        "default restore after adding v2 should return v2 bytes"
    );

    // Explicit version restore retrieves v1 without changing active version.
    game.asset(
        "restore",
        &["--id", &asset_id, "--path", "out/explicit_v1.png"],
        Some(&json!({"version": 1})),
    );
    assert_eq!(
        fs::read(game.root.path().join("out/explicit_v1.png")).unwrap(),
        v1_bytes,
        "explicit version=1 restore should return v1 bytes"
    );

    // Activate version 1 (rollback) and verify default restore now produces v1.
    let activated_v1 = game.asset(
        "activate",
        &["--id", &asset_id],
        Some(&json!({"version": 1})),
    );
    assert_eq!(require_id(&activated_v1), asset_id);

    game.asset(
        "restore",
        &["--id", &asset_id, "--path", "out/after_activate_v1.png"],
        None,
    );
    assert_eq!(
        fs::read(game.root.path().join("out/after_activate_v1.png")).unwrap(),
        v1_bytes,
        "default restore after activating v1 must return v1 bytes"
    );

    // Switch forward to version 2 again and verify default restore returns v2.
    let activated_v2 = game.asset(
        "activate",
        &["--id", &asset_id],
        Some(&json!({"version": 2})),
    );
    assert_eq!(require_id(&activated_v2), asset_id);

    game.asset(
        "restore",
        &["--id", &asset_id, "--path", "out/after_activate_v2.png"],
        None,
    );
    assert_eq!(
        fs::read(game.root.path().join("out/after_activate_v2.png")).unwrap(),
        v2_bytes,
        "default restore after re-activating v2 must return v2 bytes"
    );

    // Unknown version numbers are rejected across get, restore, and activate.
    game.asset_reject("get", &["--id", &asset_id], Some(&json!({"version": 99})));
    game.asset_reject(
        "restore",
        &["--id", &asset_id, "--path", "out/missing.png"],
        Some(&json!({"version": 99})),
    );
    game.asset_reject(
        "activate",
        &["--id", &asset_id],
        Some(&json!({"version": 99})),
    );
}

#[test]
fn style_separation_keeps_areas_rules_and_assets_distinct() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();

    let scifi_id = require_id(&game.style(
        "save",
        &["--area", "combat_hud"],
        Some(&json!({
            "name": "SciFi Neon HUD",
            "rules": {
                "colors": {"primary": "#00E5FF", "background": "#0B1020"},
                "typography": {"font": "Orbitron"},
                "layout": {"radius": 4},
                "interactions": {"hover": "cyan-glow"},
                "variants": {
                    "danger": {"colors": {"primary": "#FF2A6D"}}
                }
            },
            "tags": ["scifi", "neon"],
            "active": true
        })),
    ));

    let fantasy_id = require_id(&game.style(
        "save",
        &["--area", "tavern_menu"],
        Some(&json!({
            "name": "Wooden Fantasy Menu",
            "rules": {
                "colors": {"primary": "#D4A359", "background": "#2C1E14"},
                "typography": {"font": "Merriweather"},
                "layout": {"radius": 12},
                "interactions": {"hover": "parchment-lift"},
                "variants": {
                    "pressed": {"colors": {"primary": "#8B2635"}}
                }
            },
            "tags": ["fantasy", "wood"],
            "active": true
        })),
    ));

    // Import assets with --area only so unique active style auto-assignment binds each cleanly.
    game.write("art/hud_reticle.png", &cold_ocean_png());
    game.write("art/tavern_mug.png", &warm_flame_png(0));

    let hud_asset_id = require_id(&game.asset(
        "import",
        &["--path", "art/hud_reticle.png", "--area", "combat_hud"],
        Some(&json!({"name": "Combat Reticle", "kind": "icon"})),
    ));
    let tavern_asset_id = require_id(&game.asset(
        "import",
        &["--path", "art/tavern_mug.png", "--area", "tavern_menu"],
        Some(&json!({"name": "Tavern Mug", "kind": "icon"})),
    ));

    // Searching assets by style keeps styles strictly separated.
    let scifi_assets = search_ids(&game.asset("search", &["--style", &scifi_id], None));
    assert!(
        scifi_assets.contains(&hud_asset_id) && !scifi_assets.contains(&tavern_asset_id),
        "combat_hud style search must return only combat asset: {scifi_assets:?}"
    );

    let fantasy_assets = search_ids(&game.asset("search", &["--style", &fantasy_id], None));
    assert!(
        fantasy_assets.contains(&tavern_asset_id) && !fantasy_assets.contains(&hud_asset_id),
        "tavern_menu style search must return only tavern asset: {fantasy_assets:?}"
    );

    // Resolving each area returns only its own style and rules, never merging the other.
    let resolved_combat = game.style("resolve", &["--area", "combat_hud"], None);
    assert!(
        json_contains_str(&resolved_combat, &scifi_id)
            && json_contains_str(&resolved_combat, "#00E5FF")
            && json_contains_str(&resolved_combat, "Orbitron"),
        "combat_hud resolve must return SciFi Neon rules: {resolved_combat}"
    );
    assert!(
        !json_contains_str(&resolved_combat, &fantasy_id)
            && !json_contains_str(&resolved_combat, "#D4A359")
            && !json_contains_str(&resolved_combat, "Merriweather"),
        "combat_hud resolve must never mix in Wooden Fantasy rules: {resolved_combat}"
    );

    let resolved_tavern = game.style("resolve", &["--area", "tavern_menu"], None);
    assert!(
        json_contains_str(&resolved_tavern, &fantasy_id)
            && json_contains_str(&resolved_tavern, "#D4A359")
            && json_contains_str(&resolved_tavern, "Merriweather"),
        "tavern_menu resolve must return Wooden Fantasy rules: {resolved_tavern}"
    );
    assert!(
        !json_contains_str(&resolved_tavern, &scifi_id)
            && !json_contains_str(&resolved_tavern, "#00E5FF")
            && !json_contains_str(&resolved_tavern, "Orbitron"),
        "tavern_menu resolve must never mix in SciFi Neon rules: {resolved_tavern}"
    );

    // `brief` includes design only when design flags are provided, respecting separation & budget.
    let brief_plain = game.run(&["brief", "--query", "hud", "--budget", "900"]);
    assert!(
        brief_plain.get("design").is_none(),
        "brief without design flags must not attach design: {brief_plain}"
    );

    let brief_design = game.run(&[
        "brief",
        "--query",
        "hud",
        "--area",
        "combat_hud",
        "--budget",
        "900",
    ]);
    assert!(
        brief_design.get("design").is_some(),
        "brief with --area must include design payload: {brief_design}"
    );
    assert!(
        json_contains_str(&brief_design["design"], &scifi_id)
            && !json_contains_str(&brief_design["design"], &fantasy_id),
        "brief design must resolve combat_hud style without leaking tavern style: {brief_design}"
    );
    assert!(
        serde_json::to_vec(&brief_design).unwrap().len() <= 900 * 3,
        "design brief must respect hard token budget ceiling"
    );
}

#[test]
fn ambiguous_active_styles_block_auto_assignment_and_require_disambiguation() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();

    let minimal_id = require_id(&game.style(
        "save",
        &["--area", "shop"],
        Some(&json!({
            "name": "Clean Minimal Shop",
            "rules": {"colors": {"primary": "#FAFAFA"}},
            "tags": ["minimal"],
            "active": true
        })),
    ));

    let arcade_id = require_id(&game.style(
        "save",
        &["--area", "shop"],
        Some(&json!({
            "name": "Arcade Neon Shop",
            "rules": {"colors": {"primary": "#FF00FF"}},
            "tags": ["arcade"],
            "active": true
        })),
    ));
    assert_ne!(minimal_id, arcade_id);

    // Automatic style assignment on asset import must fail when two active styles compete.
    game.write("art/shop_coin.png", &emerald_crest_png());
    game.asset_reject(
        "import",
        &["--path", "art/shop_coin.png", "--area", "shop"],
        Some(&json!({"name": "Ambiguous Shop Coin", "kind": "icon"})),
    );

    // Explicit --style disambiguates the import cleanly.
    let disambiguated_asset_id = require_id(&game.asset(
        "import",
        &[
            "--path",
            "art/shop_coin.png",
            "--area",
            "shop",
            "--style",
            &minimal_id,
        ],
        Some(&json!({"name": "Disambiguated Shop Coin", "kind": "icon"})),
    ));
    assert!(
        search_ids(&game.asset("search", &["--style", &minimal_id], None))
            .contains(&disambiguated_asset_id),
        "asset imported with explicit --style must bind to {minimal_id}"
    );
    assert!(
        !search_ids(&game.asset("search", &["--style", &arcade_id], None))
            .contains(&disambiguated_asset_id),
        "asset bound to {minimal_id} must not appear under competing style {arcade_id}"
    );

    // Resolving the ambiguous area without --style must surface ambiguity rather than
    // silently returning only one style as unambiguous.
    let resolve_out = game.cli(&["style", "--action", "resolve", "--area", "shop"]);
    if resolve_out.status.success() {
        let resolved: Value =
            serde_json::from_slice(&resolve_out.stdout).expect("valid JSON on resolve stdout");
        let mentions_both =
            json_contains_str(&resolved, &minimal_id) && json_contains_str(&resolved, &arcade_id);
        let flagged_ambiguous = resolved.get("ambiguous") == Some(&Value::Bool(true))
            || resolved
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("ambiguous"));
        assert!(
            mentions_both || flagged_ambiguous,
            "ambiguous style resolve must signal ambiguity or list competing candidates, got: {resolved}"
        );
    } else {
        assert!(resolve_out.stdout.is_empty());
        let err: Value = serde_json::from_slice(&resolve_out.stderr).expect("JSON error on stderr");
        assert!(err["message"].as_str().is_some_and(|s| !s.is_empty()));
    }

    // Explicit --style resolves unambiguously to the requested style.
    let resolved_arcade = game.style("resolve", &["--style", &arcade_id], None);
    assert!(
        json_contains_str(&resolved_arcade, &arcade_id)
            && json_contains_str(&resolved_arcade, "#FF00FF"),
        "explicit --style must resolve unambiguously to Arcade Neon Shop: {resolved_arcade}"
    );
    assert!(
        !json_contains_str(&resolved_arcade, &minimal_id)
            && !json_contains_str(&resolved_arcade, "#FAFAFA"),
        "explicit --style resolve must not include competing style: {resolved_arcade}"
    );
}

#[test]
fn explicit_style_compose_combines_components_from_separate_styles() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let other_game = sandbox.game();

    game.write("art/brass_btn.png", &warm_flame_png(0));
    game.write("art/slate_panel.png", &cold_ocean_png());

    let btn_asset_id = require_id(&game.asset(
        "import",
        &["--path", "art/brass_btn.png"],
        Some(&json!({"name": "Brass Button Slice", "kind": "ui"})),
    ));
    let panel_asset_id = require_id(&game.asset(
        "import",
        &["--path", "art/slate_panel.png"],
        Some(&json!({"name": "Slate Panel Frame", "kind": "ui"})),
    ));

    let btn_style_id = require_id(&game.style(
        "save",
        &["--component", "buttons"],
        Some(&json!({
            "name": "Tactile Brass Buttons",
            "rules": {
                "colors": {"surface": "#C99738"},
                "interactions": {"press": "depress-2px"}
            },
            "assets": [btn_asset_id],
            "tags": ["brass", "buttons"],
            "active": true
        })),
    ));

    let panel_style_id = require_id(&game.style(
        "save",
        &["--component", "panels"],
        Some(&json!({
            "name": "Frosted Slate Panels",
            "rules": {
                "colors": {"surface": "#1E293B"},
                "layout": {"radius": 10}
            },
            "assets": [panel_asset_id],
            "tags": ["slate", "panels"],
            "active": true
        })),
    ));

    // Compose explicitly maps each component to its chosen style.
    let composed = game.style(
        "compose",
        &["--area", "inventory"],
        Some(&json!({
            "components": {
                "buttons": btn_style_id,
                "panels": panel_style_id
            }
        })),
    );
    let mix_id = require_id(&composed);

    // Inspect the composed style record and resolve it explicitly.
    let mix_get = game.style("get", &["--id", &mix_id], None);
    assert_eq!(require_id(&mix_get), mix_id);
    assert!(
        json_contains_str(&mix_get, &btn_style_id) && json_contains_str(&mix_get, &panel_style_id),
        "composed style `get` must reference both component styles: {mix_get}"
    );

    let mix_resolved = game.style("resolve", &["--style", &mix_id], None);
    assert!(
        json_contains_str(&mix_resolved, &btn_style_id)
            && json_contains_str(&mix_resolved, &panel_style_id)
            && json_contains_str(&mix_resolved, "#C99738")
            && json_contains_str(&mix_resolved, "#1E293B"),
        "resolving explicit composition must surface both component styles and rules: {mix_resolved}"
    );

    // Resolving a single component inside the composed area returns only that component's style.
    let resolved_buttons = game.style(
        "resolve",
        &["--area", "inventory", "--component", "buttons"],
        None,
    );
    assert!(
        json_contains_str(&resolved_buttons, &btn_style_id)
            && json_contains_str(&resolved_buttons, "#C99738"),
        "component resolve for buttons in composed area must return button style: {resolved_buttons}"
    );
    assert!(
        !json_contains_str(&resolved_buttons, &panel_style_id)
            && !json_contains_str(&resolved_buttons, "#1E293B"),
        "component resolve for buttons must not leak panel style rules: {resolved_buttons}"
    );

    // Composing with an invisible private style from another project must be rejected.
    let foreign_private_style = require_id(&other_game.style(
        "save",
        &["--component", "panels"],
        Some(&json!({
            "name": "Foreign Private Panel",
            "rules": {"colors": {"surface": "#000000"}},
            "active": true
        })),
    ));
    game.style_reject(
        "compose",
        &["--area", "illegal_mix"],
        Some(&json!({
            "components": {
                "buttons": btn_style_id,
                "panels": foreign_private_style
            }
        })),
    );
}
