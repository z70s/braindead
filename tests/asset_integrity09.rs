//! Integrity and scope boundaries that require several CLI processes.
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use tempfile::TempDir;

struct Lab(TempDir);

impl Lab {
    fn new() -> Self {
        let lab = Self(tempfile::tempdir().unwrap());
        for project in ["source", "recipient"] {
            fs::create_dir_all(lab.dir(project).join(".braindead")).unwrap();
            lab.call(project, &["init"], true);
        }
        lab
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn call(&self, project: &str, args: &[&str], success: bool) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_braindead"))
            .env("BRAINDEAD_HOME", self.dir("home"))
            .current_dir(self.dir(project))
            .arg("--root")
            .arg(self.dir(project))
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.success(), success, "{args:?} {out:?}");
        serde_json::from_slice(if success { &out.stdout } else { &out.stderr }).unwrap()
    }

    fn asset(&self, args: &[&str], success: bool) -> Value {
        self.call(
            "source",
            &[&["asset", "--action"][..], args].concat(),
            success,
        )
    }

    fn upload(&self, name: &str, bytes: &[u8]) -> Value {
        fs::write(self.dir("source").join(name), bytes).unwrap();
        self.asset(&["import", "--path", name], true)
    }

    fn blob(&self, row: &Value) -> PathBuf {
        self.dir("home/library/blobs")
            .join(row["sha256"].as_str().unwrap())
    }
}

#[test]
fn shared_image_does_not_disclose_a_private_design_by_listing_filter_or_score() {
    let lab = Lab::new();
    let style = lab.call(
        "source",
        &[
            "style",
            "--action",
            "save",
            "--data",
            r##"{"name":"Private palette","rules":{"colors":{"accent":"#ff5522"}}}"##,
        ],
        true,
    );
    let id = style["id"].as_str().unwrap();
    let icon = image::RgbImage::from_pixel(16, 16, image::Rgb([12, 90, 176]));
    for game in ["source", "recipient"] {
        icon.save(lab.dir(game).join("pick.png")).unwrap();
    }
    let item = lab.asset(
        &[
            "import",
            "--scope",
            "project",
            "--path",
            "pick.png",
            "--style",
            id,
            "--data",
            r#"{"kind":"icon"}"#,
        ],
        true,
    );
    let key = item["id"].as_str().unwrap();
    lab.asset(
        &[
            "grant",
            "--id",
            key,
            "--data",
            &json!({"project":lab.dir("recipient")}).to_string(),
        ],
        true,
    );
    assert_eq!(
        lab.asset(&["search", "--query", id], true)["items"][0]["id"],
        key
    );
    for args in [
        ["search", "--query", "pick"],
        ["similar", "--path", "pick.png"],
    ] {
        let mut command = vec!["asset", "--action"];
        command.extend_from_slice(&args);
        let visible = lab.call("recipient", &command, true);
        assert_eq!(visible["items"][0]["id"], key);
        assert!(!visible.to_string().contains(id));
        command.extend_from_slice(&["--style", id]);
        assert_eq!(lab.call("recipient", &command, true)["items"], json!([]));
    }
    assert_eq!(
        lab.call(
            "recipient",
            &["asset", "--action", "search", "--query", id],
            true
        )["items"],
        json!([])
    );
}

#[test]
fn missing_original_reports_recovery_without_paths_or_partial_restore() {
    let lab = Lab::new();
    let row = lab.upload("lost.obj", b"v 1 2 3\n");
    let id = row["id"].as_str().unwrap();
    fs::remove_file(lab.blob(&row)).unwrap();
    for action in [
        ["activate", "--id", id, "--data", r#"{"version":1}"#],
        ["restore", "--id", id, "--path", "recovered.obj"],
    ] {
        let failure = lab.asset(&action, false);
        let message = failure["message"].as_str().unwrap();
        assert!(
            message.contains("missing") && message.contains("Reimport"),
            "{failure}"
        );
        assert!(
            !message.contains("os error") && !message.contains("blobs"),
            "{failure}"
        );
    }
    assert!(!lab.dir("source/recovered.obj").exists());
}

#[test]
fn duplicate_import_recovers_absence_but_never_overwrites_a_damaged_original() {
    let lab = Lab::new();
    let row = lab.upload("seal.obj", b"v 1 2 3\n");
    let id = row["id"].as_str().unwrap();
    let blob = lab.blob(&row);
    let plain = ["import", "--path", "seal.obj"];
    let version = ["import", "--path", "seal.obj", "--id", id];
    for args in [&plain[..], &version[..]] {
        fs::remove_file(&blob).unwrap();
        assert_eq!(lab.asset(args, true)["id"], id);
        assert_eq!(fs::read(&blob).unwrap(), b"v 1 2 3\n");
        fs::write(&blob, b"v 9 2 3\n").unwrap();
        lab.asset(args, false);
        assert_eq!(fs::read(&blob).unwrap(), b"v 9 2 3\n");
    }
    assert_eq!(
        lab.asset(&["history", "--id", id], true)["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn activation_and_dependencies_require_verified_originals() {
    let lab = Lab::new();
    let texture = lab.upload("coat.txt", b"orange");
    let dep = lab.blob(&texture);
    let metadata = json!({"kind":"pet","dependencies":[texture["id"]]}).to_string();
    fs::write(lab.dir("source/fox.obj"), b"v 0 0 0\n").unwrap();
    let args = ["import", "--path", "fox.obj", "--data", &metadata];
    let model = lab.asset(&args, true);
    let key = model["id"].as_str().unwrap();
    let original = lab.blob(&model);
    let get = ["get", "--id", key];
    let activate = ["activate", "--id", key, "--data", r#"{"version":1}"#];
    fs::write(lab.dir("source/fox.obj"), b"v 0 2 0\n").unwrap();
    lab.asset(&["import", "--path", "fox.obj", "--id", key], true);
    fs::write(&original, b"v 7 0 0\n").unwrap();
    lab.asset(&activate, false);
    assert_eq!(lab.asset(&get, true)["active"], 2);
    fs::write(&original, b"v 0 0 0\n").unwrap();
    fs::write(&dep, b"broken").unwrap();
    lab.asset(&activate, false);
    lab.asset(&args, false);
    let unavailable = lab.asset(&get, true);
    assert_eq!(unavailable["missing_dependencies"], 1);
    assert!(unavailable.get("dependencies").is_none());
    fs::remove_file(dep).unwrap();
    assert_eq!(lab.asset(&get, true)["missing_dependencies"], 1);
    assert_eq!(
        lab.asset(&["restore", "--id", key, "--path", "copy.obj"], true)["missing_dependencies"],
        1
    );
}

#[test]
fn failed_metadata_write_does_not_leave_an_unreferenced_blob() {
    let lab = Lab::new();
    let row = lab.upload("coin.obj", b"v 1 2 3\n");
    let key = row["id"].as_str().unwrap();
    let path = lab.dir("home/library/assets").join(format!("{key}.json"));
    let mut existing: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    existing["description"] = json!("");
    let spare = 1024 * 1024 - serde_json::to_vec_pretty(&existing).unwrap().len();
    existing["description"] = json!("a".repeat(spare - 8));
    fs::write(path, serde_json::to_vec_pretty(&existing).unwrap()).unwrap();
    fs::write(lab.dir("source/coin.obj"), b"v 4 5 6\n").unwrap();
    lab.asset(&["import", "--id", key, "--path", "coin.obj"], false);
    assert_eq!(
        fs::read_dir(lab.dir("home/library/blobs")).unwrap().count(),
        1
    );
    assert_eq!(fs::read(lab.blob(&row)).unwrap(), b"v 1 2 3\n");
}

#[test]
fn oversized_png_cannot_skip_image_validation() {
    let lab = Lab::new();
    let path = lab.dir("source/large.png");
    fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    lab.asset(&["import", "--path", "large.png"], false);
    assert_eq!(
        fs::read_dir(lab.dir("home/library/blobs")).unwrap().count(),
        0
    );
}

#[test]
fn tight_budget_keeps_a_retrievable_id_and_counts_full_utf8_reply() {
    let lab = Lab::new();
    fs::write(lab.dir("source/awning.obj"), b"v 0 0 0\n").unwrap();
    let meta = json!({"name":"Überdachung".repeat(10),"description":"café".repeat(100)});
    let row = lab.asset(
        &[
            "import",
            "--path",
            "awning.obj",
            "--data",
            &meta.to_string(),
        ],
        true,
    );
    let id = row["id"].as_str().unwrap();
    let search = lab.asset(&["search", "--budget", "50"], true);
    let detail = lab.asset(&["get", "--id", id, "--budget", "50"], true);
    let known = lab.asset(&["get", "--id", id, "--known", id, "--budget", "50"], true);
    assert_eq!(search["items"][0]["id"], id);
    assert_eq!(detail["id"], id);
    assert_eq!(detail["partial"], true);
    assert_eq!(known["known"], true);
    for reply in [search, detail, known] {
        assert!(reply.to_string().len() <= 150, "{reply}");
    }
}
