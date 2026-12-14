//! Black-box asset CLI tests. All inputs are generated locally. A byte round trip
//! does not imply that Studio, a renderer or a player can consume an asset.
#[path = "formats09/samples.rs"]
mod samples;

use image::ImageFormat::{Jpeg, Png, WebP};
use samples::{item, raster, roblox};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    fs,
    path::PathBuf,
    process::{Command, Output},
};

struct Game(tempfile::TempDir);

impl Game {
    fn new() -> Self {
        let game = Self(tempfile::tempdir().unwrap());
        fs::create_dir(game.root()).unwrap();
        // Stop ancestor discovery even when TMPDIR is inside another project.
        fs::write(
            game.root().join("default.project.json"),
            r#"{"name":"Matrix","tree":{"$className":"DataModel"}}"#,
        )
        .unwrap();
        game.ok(&["init"]);
        game
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("game")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(self.root())
            .env("BRAINDEAD_HOME", self.0.path().join("home"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {out:?}"))
    }
}

#[derive(Clone, Copy)]
enum Preview {
    Raster,
    Unsupported,
}
use Preview::{Raster, Unsupported};

struct Case(&'static str, &'static str, Vec<u8>, Preview);

impl Case {
    fn name(&self) -> &str {
        self.0.split_once('.').unwrap().0
    }

    fn format(&self) -> &str {
        match self.0.rsplit_once('.').unwrap().1 {
            "jpg" => "jpeg",
            ext => ext,
        }
    }
}

fn matrix(cases: &[Case]) {
    let game = Game::new();
    // Populate the entire group first so search has to distinguish nearby records.
    let mut ids = Vec::new();
    for case @ Case(file, kind, bytes, _) in cases {
        let source = game.root().join(file);
        fs::write(&source, bytes).unwrap();
        let data = json!({"name":case.name(), "kind":kind}).to_string();
        let saved = game.ok(&[
            "asset", "--action", "import", "--path", file, "--data", &data,
        ]);
        let id = saved["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| panic!("{file}: {saved}"));
        assert_eq!(saved["format"], case.format(), "{file}: {saved}");
        assert!(!ids.iter().any(|other| other == id), "{file}: reused {id}");
        ids.push(id.to_owned());
        fs::remove_file(source).unwrap();
    }

    for (case @ Case(file, kind, bytes, preview), id) in cases.iter().zip(ids) {
        let name = case.name();
        let found = game.ok(&["asset", "--action", "search", "--query", name]);
        assert_eq!(found["partial"], false, "{file}: {found}");
        assert_eq!(found["items"][0]["id"], id, "{file}: {found}");
        let record = game.ok(&["asset", "--action", "get", "--id", &id]);
        assert_eq!(record["id"], id, "{file}: {record}");
        assert_eq!(record["name"], name, "{file}: {record}");
        assert_eq!(record["kind"], *kind, "{file}: {record}");
        let version = &record["version"];
        assert_eq!(version["format"], case.format(), "{file}: {version}");
        assert_eq!(version["size"], bytes.len(), "{file}: {version}");
        let mut digest = String::with_capacity(64);
        for byte in Sha256::digest(bytes).iter() {
            write!(digest, "{byte:02x}").unwrap();
        }
        assert_eq!(version["sha256"], digest, "{file}");
        match preview {
            Raster => {
                assert_eq!(version["media"], "image", "{file}: {version}");
                assert_eq!(version["visual"]["width"], 16, "{file}");
                assert_eq!(version["visual"]["height"], 8, "{file}");
            }
            Unsupported => {
                assert_eq!(version["media"], "original", "{file}: {version}");
                assert!(version.get("visual").is_none(), "{file}: {version}");
            }
        }

        let copy = format!("copy-{file}");
        let restored = game.ok(&["asset", "--action", "restore", "--id", &id, "--path", &copy]);
        assert_eq!(restored["id"], id, "{file}: {restored}");
        assert_eq!(restored["verified"], true, "{file}: {restored}");
        assert_eq!(fs::read(game.root().join(copy)).unwrap(), *bytes, "{file}");
        check_preview(&game, file, &id, bytes, *preview);
    }
}

fn check_preview(game: &Game, file: &str, id: &str, bytes: &[u8], preview: Preview) {
    let dest = format!("preview-{file}.png");
    let args = ["asset", "--action", "preview", "--id", id, "--path", &dest];
    let path = game.root().join(&dest);
    match preview {
        Raster => {
            let result = game.ok(&args);
            assert_eq!(result["id"], id, "{file}: {result}");
            assert_eq!(result["format"], "png", "{file}: {result}");
            let png = fs::read(path).unwrap();
            let thumbnail = image::load_from_memory_with_format(&png, Png).unwrap();
            // These tiny inputs should not be resized. Compare decoded pixels even
            // for lossy JPEG, where the original swatches are not the reference.
            assert_eq!(
                thumbnail.to_rgba8(),
                image::load_from_memory(bytes).unwrap().to_rgba8(),
                "{file}"
            );
        }
        Unsupported => {
            let out = game.run(&args);
            assert_eq!(out.status.code(), Some(1), "{file}: {out:?}");
            let error: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(error["code"], "request_failed", "{file}: {error}");
            let msg = error["message"].as_str().unwrap().to_lowercase();
            assert!(
                ["preview", "png", "jpeg", "webp"]
                    .iter()
                    .all(|word| msg.contains(word)),
                "{file}: {error}"
            );
            assert!(!path.try_exists().unwrap(), "{file}: unexpected preview");
        }
    }
}

#[test]
fn photos_and_textures() {
    matrix(&[
        Case(
            "sunrise.jpg",
            "image",
            raster(Jpeg, [240, 80, 16], [24, 16, 96]),
            Raster,
        ),
        Case(
            "lagoon.webp",
            "image",
            raster(WebP, [0, 192, 220], [20, 64, 32]),
            Raster,
        ),
    ]);
}

#[test]
fn pbr_individual_maps() {
    // Two adjacent materials. Preview the maps as images, not a shaded surface.
    matrix(&[
        Case(
            "albedo.png",
            "pbr",
            raster(Png, [192, 112, 64], [96; 3]),
            Raster,
        ),
        Case(
            "normal.png",
            "pbr",
            raster(Png, [128, 128, 255], [204, 128, 230]),
            Raster,
        ),
        Case(
            "roughness.png",
            "pbr",
            raster(Png, [48; 3], [192; 3]),
            Raster,
        ),
        Case(
            "metalness.png",
            "pbr",
            raster(Png, [255; 3], [0; 3]),
            Raster,
        ),
    ]);
}

#[test]
fn interchange_meshes() {
    matrix(&[
        Case(
            "triangle.obj",
            "mesh",
            b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec(),
            Unsupported,
        ),
        Case("scene.glb", "mesh", samples::triangle_glb(), Unsupported),
        Case("fragment.fbx", "mesh", samples::FBX.into(), Unsupported),
    ]);
}

#[test]
fn roblox_models_and_places() {
    let block = item("Part", "Block", "");
    matrix(&[
        Case(
            "pillar.rbxmx",
            "model",
            roblox(&item("Model", "Pillar", &block)),
            Unsupported,
        ),
        Case(
            "courtyard.rbxlx",
            "place",
            roblox(&item("Workspace", "Workspace", &block)),
            Unsupported,
        ),
        // Opaque binary sentinels only. These are NOT serialized Roblox files.
        Case(
            "opaqueModel.rbxm",
            "model",
            b"\0opaque model\xff\0".to_vec(),
            Unsupported,
        ),
        Case(
            "opaquePlace.rbxl",
            "place",
            b"\0opaque place\xfe\0".to_vec(),
            Unsupported,
        ),
    ]);
}

#[test]
fn movement_sound_and_effects() {
    let emitter = item("ParticleEmitter", "Sparks", "");
    matrix(&[
        Case(
            "slide.rbxmx",
            "animation",
            samples::animation(),
            Unsupported,
        ),
        Case("pulse.wav", "audio", samples::wav(), Unsupported),
        Case(
            "sparks.rbxmx",
            "vfx",
            roblox(&item("Part", "Mount", &emitter)),
            Unsupported,
        ),
    ]);
}

#[test]
fn reusable_game_content() {
    let wall = item("Part", "Wall", "");
    let gate = item("Model", "Gate", &item("Part", "Door", ""));
    matrix(&[
        Case(
            "gate.model.json",
            "prefab",
            br#"{"ClassName":"Model","Children":[{"Name":"Door","ClassName":"Part"}]}"#.to_vec(),
            Unsupported,
        ),
        Case(
            "palette.luau",
            "script",
            b"local shade: number = 42\nreturn { shade = shade }\n".to_vec(),
            Unsupported,
        ),
        Case(
            "arena.rbxlx",
            "map",
            roblox(&item(
                "Workspace",
                "Workspace",
                &item("Model", "Arena", &wall),
            )),
            Unsupported,
        ),
        Case(
            "fortress.rbxmx",
            "kit",
            roblox(&item("Folder", "Fortress", &(wall + &gate))),
            Unsupported,
        ),
    ]);
}
