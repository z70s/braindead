//! Explicit onboarding import of one non-script candidate into the private
//! local asset library, plus inactive palette suggestions for images.
//!
//! Only `apply` and `refresh` may call [`ingest`]; it never traverses the
//! game, initializes a store, publishes, shares or executes anything. The
//! original is stored byte for byte through the existing asset interface and
//! identified by its project-relative path, so later refreshes add versions
//! to the same private record. Records and styles the user took over are
//! never changed. Derived palette suggestions stay inactive and separate
//! from the style relationship that is reported in the binding.

use super::{Binding, Facts};
use crate::asset::{self, Onboard};
use crate::library::Library;
use crate::store::Store;
use crate::style::{self, Suggestion};
use anyhow::{Result, anyhow};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
struct Choice {
    id: Option<String>,
    ambiguous: bool,
}

/// One refresh observes a stable set of active designs per area/component.
/// Palette suggestions written during the scan are always inactive.
#[derive(Default)]
pub(super) struct Styles {
    by_component: BTreeMap<(Option<String>, Option<String>), Choice>,
    sources: asset::OnboardSources,
}

impl Styles {
    fn select(
        &mut self,
        store: &Store,
        lib: &Library,
        area: Option<String>,
        component: Option<String>,
        explicit: Option<String>,
    ) -> Result<Choice> {
        if let Some(id) = explicit {
            return Ok(Choice {
                id: style::owned(store, lib, &id)?.then_some(id),
                ambiguous: false,
            });
        }
        if area.is_none() && component.is_none() {
            return Ok(Choice::default());
        }
        let pair = (area, component);
        if let Some(choice) = self.by_component.get(&pair) {
            return Ok(choice.clone());
        }
        let choice = match style::select(store, lib, pair.0.as_deref(), pair.1.as_deref()) {
            Ok(Some(id)) if style::owned(store, lib, &id)? => Choice {
                id: Some(id),
                ambiguous: false,
            },
            Ok(_) => Choice::default(),
            Err(error) if error.is::<style::Ambiguous>() => Choice {
                id: None,
                ambiguous: true,
            },
            Err(error) => return Err(error),
        };
        self.by_component.insert(pair, choice.clone());
        Ok(choice)
    }

    pub(super) fn refresh(
        &mut self,
        store: &Store,
        path: &str,
        kind: &str,
        binding: &mut Binding,
    ) -> Result<()> {
        let lib = Library::open(store)?;
        let explicit =
            asset::onboard_style(store, &lib, &binding.asset, &format!("{SOURCE}{path}"))?;
        let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
        let choice = self.select(
            store,
            &lib,
            dir.rsplit('/').next().and_then(key),
            component(file, kind),
            explicit,
        )?;
        binding.style = choice.id;
        binding.ambiguous = choice.ambiguous;
        Ok(())
    }
}

/// Largest original accepted from the parent (it caps imports at 8 MiB).
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_PATH: usize = 480;
const MAX_TAGS: usize = 8;
const MAX_TAG: usize = 40;
const MAX_KEY: usize = 64;
const MAX_NAME: usize = 80;
const SOURCE: &str = "onboard:";
const MARKER: &str = "onboard-dir-";
/// Asset kinds onboarding may store. Scripts and documents stay with the
/// parent; opaque archives and unrecognized files are never swept in.
const KINDS: [&str; 18] = [
    "image",
    "icon",
    "pet",
    "texture",
    "pbr",
    "material",
    "model",
    "mesh",
    "place",
    "animation",
    "audio",
    "video",
    "vfx",
    "prefab",
    "kit",
    "map",
    "ui",
    "font",
];
/// File name words that name a UI component for style matching.
const COMPONENTS: [&str; 20] = [
    "background",
    "badge",
    "bar",
    "border",
    "button",
    "card",
    "cursor",
    "frame",
    "header",
    "icon",
    "logo",
    "panel",
    "slider",
    "slot",
    "tab",
    "tile",
    "toggle",
    "tooltip",
    "window",
    "banner",
];

/// Stores one candidate on explicit apply or refresh. `Ok(None)` declines
/// uninitialized games, unsupported or contradictory content and records
/// the user has taken over. Errors carry no paths or content.
pub(super) fn ingest(
    store: &Store,
    path: &str,
    kind: &str,
    facts: &Facts,
    bytes: &[u8],
    previous: Option<&Binding>,
    styles: &mut Styles,
) -> Result<Option<Binding>> {
    // The asset API needs an initialized game; never initialize here.
    if !store.ready() || bytes.is_empty() || bytes.len() > MAX_BYTES || !plain_path(path) {
        return Ok(None);
    }
    let Some(kind) = KINDS.iter().copied().find(|k| *k == kind) else {
        return Ok(None);
    };
    let (dir, file_name) = path.rsplit_once('/').unwrap_or(("", path));
    let Some((_, base)) = asset::detect(file_name, bytes) else {
        return Ok(None);
    };
    if !compatible(kind, base) {
        return Ok(None);
    }
    let source = format!("{SOURCE}{path}");
    let name = display_name(file_name, kind);
    let tags = tags(kind, facts);
    let purpose = facts.purpose.trim();
    let description = (!purpose.is_empty() && purpose.chars().count() <= 120).then_some(purpose);
    let lib =
        Library::open(store).map_err(|_| anyhow!("The local asset library is unavailable"))?;
    let request = Onboard {
        source: &source,
        file_name,
        kind,
        name: &name,
        tags: &tags,
        description,
        bytes,
        previous: previous.map(|b| b.asset.as_str()),
    };
    let Some(stored) = asset::onboard_original(store, &lib, &request, &mut styles.sources)
        .map_err(|_| anyhow!("The original could not be stored"))?
    else {
        return Ok(None);
    };
    let area = dir.rsplit('/').next().and_then(key);
    let component = component(file_name, kind);
    if stored.image {
        let marker = marker(dir);
        let label = suggestion_name(area.as_deref(), component.as_deref());
        // Suggestions are optional; the stored original stays valid without one.
        let _ = style::suggest_palette(
            store,
            &lib,
            &Suggestion {
                marker: &marker,
                name: &label,
                area: area.as_deref(),
                component: component.as_deref(),
                asset: &stored.id,
            },
        );
    }
    // An explicit style on the record wins; otherwise the unique active style
    // the user set up for this place. Ties and suggestions never qualify.
    let choice = styles.select(store, &lib, area, component, stored.style)?;
    Ok(Some(Binding {
        asset: stored.id,
        version: stored.version,
        style: choice.id,
        ambiguous: choice.ambiguous,
    }))
}

/// Normalized project-relative path with forward slashes only.
fn plain_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != ".." && s.trim() == s)
}

/// Whether the claimed kind fits the base kind detected from the content.
fn compatible(kind: &str, base: &str) -> bool {
    match base {
        "image" => matches!(
            kind,
            "image" | "icon" | "texture" | "pbr" | "material" | "ui" | "vfx"
        ),
        "model" => matches!(
            kind,
            "model"
                | "mesh"
                | "prefab"
                | "kit"
                | "pet"
                | "vfx"
                | "ui"
                | "map"
                | "material"
                | "animation"
        ),
        "place" => matches!(kind, "place" | "map"),
        "audio" | "video" | "font" | "animation" => kind == base,
        _ => false,
    }
}

/// Area, component and tag keys: a-z, 0-9, '_', '-' and '.'.
fn key(text: &str) -> Option<String> {
    let mut out = String::new();
    for c in text.chars() {
        let c = c.to_ascii_lowercase();
        let c = if c.is_ascii_alphanumeric() || matches!(c, '_' | '.') {
            c
        } else {
            '-'
        };
        if !(c == '-' && out.ends_with('-')) {
            out.push(c);
        }
        if out.len() >= MAX_KEY {
            break;
        }
    }
    let out = out.trim_matches(['-', '.']).to_owned();
    (!out.is_empty()).then_some(out)
}

fn display_name(file_name: &str, kind: &str) -> String {
    let stem = file_name
        .rsplit_once('.')
        .map_or(file_name, |(s, _)| s)
        .trim();
    let name: String = stem.chars().filter(|c| !c.is_control()).take(120).collect();
    if name.trim().is_empty() {
        kind.to_owned()
    } else {
        name.trim().to_owned()
    }
}

/// `onboard`, the kind and safe adapter tags; at most eight.
fn tags(kind: &str, facts: &Facts) -> Vec<String> {
    let mut out = vec!["onboard".to_owned(), kind.to_owned()];
    for tag in &facts.tags {
        if out.len() >= MAX_TAGS {
            break;
        }
        if let Some(tag) = key(tag).filter(|t| t.len() <= MAX_TAG)
            && !out.contains(&tag)
        {
            out.push(tag);
        }
    }
    out
}

/// Last known component word of the file stem; icons name themselves.
fn component(file_name: &str, kind: &str) -> Option<String> {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(s, _)| s);
    let words: Vec<String> = stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .collect();
    words
        .iter()
        .rev()
        .find_map(|w| {
            let w = w.trim_end_matches(|c: char| c.is_ascii_digit());
            let w = w
                .strip_suffix('s')
                .filter(|s| COMPONENTS.contains(s))
                .unwrap_or(w);
            COMPONENTS
                .iter()
                .find(|c| **c == w)
                .map(|c| (*c).to_owned())
        })
        .or_else(|| (kind == "icon").then(|| "icon".to_owned()))
}

/// Stable tag for the exact directory, so equally named folders stay apart.
fn marker(dir: &str) -> String {
    let hash = blake3::hash(dir.as_bytes()).to_hex();
    format!("{MARKER}{}", &hash[..16])
}

fn suggestion_name(area: Option<&str>, component: Option<&str>) -> String {
    let place = match (area, component) {
        (Some(a), Some(c)) => format!("{a}/{c}"),
        (Some(a), None) => a.to_owned(),
        (None, Some(c)) => c.to_owned(),
        (None, None) => "root".to_owned(),
    };
    format!("Suggested palette {place}")
        .chars()
        .take(MAX_NAME)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};

    struct Env {
        _dir: tempfile::TempDir,
        home: PathBuf,
        store: Store,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("game");
        fs::create_dir_all(&root).unwrap();
        let home = dir.path().join("home");
        let store = Store::open_in(&root, true, Some(home.clone())).unwrap();
        Env {
            _dir: dir,
            home,
            store,
        }
    }

    impl Env {
        fn ingest(
            &self,
            path: &str,
            kind: &str,
            bytes: &[u8],
            prev: Option<&Binding>,
        ) -> Option<Binding> {
            ingest(
                &self.store,
                path,
                kind,
                &Facts::default(),
                bytes,
                prev,
                &mut Styles::default(),
            )
            .unwrap()
        }

        fn record(&self, area: &str, id: &str) -> Value {
            let file = self
                .home
                .join("library")
                .join(area)
                .join(format!("{id}.json"));
            serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
        }

        fn styles(&self) -> Vec<Value> {
            let dir = self.home.join("library").join("styles");
            let Ok(entries) = fs::read_dir(&dir) else {
                return Vec::new();
            };
            let mut out: Vec<Value> = entries
                .filter_map(|e| {
                    let p = e.ok()?.path();
                    (p.extension()? == "json")
                        .then(|| serde_json::from_slice(&fs::read(p).ok()?).ok())?
                })
                .collect();
            out.sort_by_key(|v| v["id"].as_str().unwrap_or("").to_owned());
            out
        }
    }

    fn png(seed: u8) -> Vec<u8> {
        let img = image::RgbImage::from_fn(32, 32, |x, _| {
            if x < 16 {
                image::Rgb([seed, 40, 200])
            } else {
                image::Rgb([250, seed, 10])
            }
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn count(dir: &Path) -> usize {
        fs::read_dir(dir).map_or(0, |d| d.count())
    }

    #[test]
    fn uninitialized_games_are_declined_without_any_write() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("game");
        fs::create_dir_all(&root).unwrap();
        let home = dir.path().join("home");
        let store = Store::open_in(&root, false, Some(home.clone())).unwrap();
        assert!(!store.ready());
        let out = ingest(
            &store,
            "ui/play_button.png",
            "ui",
            &Facts::default(),
            &png(1),
            None,
            &mut Styles::default(),
        );
        assert!(out.unwrap().is_none());
        assert!(!home.join("library").exists());
    }

    #[test]
    fn imports_privately_and_versions_on_refresh_with_stable_identity() {
        let env = env();
        let a = env
            .ingest("art/tree.png", "texture", &png(10), None)
            .unwrap();
        assert_eq!(a.version, 1);
        let rec = env.record("assets", &a.asset);
        assert_eq!(rec["access"]["scope"], "private");
        assert_eq!(rec["source"], "onboard:art/tree.png");
        assert_eq!(rec["kind"], "texture");

        // Unchanged bytes reuse ID and version without a new version.
        let same = env
            .ingest("art/tree.png", "texture", &png(10), Some(&a))
            .unwrap();
        assert_eq!((same.asset.as_str(), same.version), (a.asset.as_str(), 1));
        assert_eq!(
            env.record("assets", &a.asset)["versions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // Changed bytes add a version to the same record, even without a
        // previous binding (identity comes from the project path).
        let b = env
            .ingest("art/tree.png", "texture", &png(90), None)
            .unwrap();
        assert_eq!((b.asset.as_str(), b.version), (a.asset.as_str(), 2));
        let rec = env.record("assets", &a.asset);
        assert_eq!(rec["active"], 2);
        assert_eq!(rec["versions"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn user_metadata_and_explicit_activation_are_kept() {
        let env = env();
        let a = env
            .ingest("art/rock.png", "texture", &png(3), None)
            .unwrap();
        assert_eq!(env.record("assets", &a.asset)["name"], "rock");
        // The user renames the record through the asset API (same bytes).
        let root = env.store.root.clone();
        fs::create_dir_all(root.join("art")).unwrap();
        fs::write(root.join("art/rock.png"), png(3)).unwrap();
        asset::dispatch(
            &env.store,
            json!({"action": "import", "id": a.asset, "path": "art/rock.png",
                   "data": {"name": "Boulder", "tags": ["mine"]}}),
        )
        .unwrap();
        let b = env
            .ingest("art/rock.png", "texture", &png(4), Some(&a))
            .unwrap();
        assert_eq!((b.asset.as_str(), b.version), (a.asset.as_str(), 2));
        let rec = env.record("assets", &a.asset);
        assert_eq!(rec["name"], "Boulder");
        assert_eq!(rec["tags"], json!(["mine"]));
        // The user rolls back explicitly; the same bytes do not re-activate v2.
        asset::dispatch(
            &env.store,
            json!({"action": "activate", "id": a.asset, "data": {"version": 1}}),
        )
        .unwrap();
        let again = env
            .ingest("art/rock.png", "texture", &png(4), Some(&b))
            .unwrap();
        assert_eq!(again.version, 2);
        assert_eq!(env.record("assets", &a.asset)["active"], 1);
    }

    #[test]
    fn unsupported_or_contradictory_content_is_declined() {
        let env = env();
        assert!(
            env.ingest("ui/fake.png", "ui", b"not an image", None)
                .is_none()
        );
        assert!(
            env.ingest("src/main.luau", "script", b"print(1)", None)
                .is_none()
        );
        assert!(
            env.ingest("docs/readme.md", "document", b"# hi", None)
                .is_none()
        );
        assert!(env.ingest("ui/tree.png", "audio", &png(1), None).is_none());
        assert!(
            env.ingest("pack/all.zip", "archive", b"PK\x03\x04data", None)
                .is_none()
        );
        assert!(env.ingest("x/data.json", "other", b"{}", None).is_none());
        assert!(env.ingest("../tree.png", "image", &png(1), None).is_none());
        assert!(env.ingest("a\\tree.png", "image", &png(1), None).is_none());
        let big = vec![0u8; MAX_BYTES + 1];
        assert!(env.ingest("audio/big.ogg", "audio", &big, None).is_none());
        assert_eq!(count(&env.home.join("library").join("assets")), 0);
        let mut ogg = b"OggS".to_vec();
        ogg.extend_from_slice(&[0; 32]);
        let audio = env.ingest("audio/theme.ogg", "audio", &ogg, None).unwrap();
        assert_eq!(audio.style, None);
        assert!(env.styles().is_empty());
    }

    #[test]
    fn foreign_previous_bindings_and_shared_records_are_never_changed() {
        let env = env();
        let root = env.store.root.clone();
        fs::create_dir_all(root.join("art")).unwrap();
        fs::write(root.join("art/manual.png"), png(7)).unwrap();
        let manual = asset::dispatch(
            &env.store,
            json!({"action": "import", "path": "art/manual.png"}),
        )
        .unwrap();
        let manual_id = manual["id"].as_str().unwrap().to_owned();
        let fake = Binding {
            asset: manual_id.clone(),
            version: 1,
            style: None,
            ambiguous: false,
        };
        let out = env
            .ingest("art/other.png", "image", &png(8), Some(&fake))
            .unwrap();
        assert_ne!(out.asset, manual_id);
        assert_eq!(
            env.record("assets", &manual_id)["versions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // A record with this origin that the user shared is left alone.
        fs::write(root.join("art/shared.png"), png(20)).unwrap();
        let shared = asset::dispatch(
            &env.store,
            json!({"action": "import", "path": "art/shared.png", "scope": "project",
                   "data": {"source": "onboard:art/shared.png"}}),
        )
        .unwrap();
        let shared_id = shared["id"].as_str().unwrap().to_owned();
        assert!(
            env.ingest("art/shared.png", "image", &png(21), None)
                .is_none()
        );
        assert_eq!(
            env.record("assets", &shared_id)["versions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn palette_suggestions_stay_inactive_separate_and_respect_user_takeover() {
        let env = env();
        let a = env
            .ingest("ui/hud/play_button.png", "ui", &png(30), None)
            .unwrap();
        let b = env
            .ingest("ui/hud/stop_button.png", "ui", &png(60), None)
            .unwrap();
        // Suggestions are never reported as the binding style.
        assert_eq!((a.style.as_deref(), b.style.as_deref()), (None, None));
        let styles = env.styles();
        assert_eq!(styles.len(), 1);
        let s = &styles[0];
        assert_eq!(s["active"], false);
        assert_eq!(s["area"], "hud");
        assert_eq!(s["component"], "button");
        assert_eq!(s["access"]["scope"], "private");
        assert!(
            s["tags"]
                .as_array()
                .unwrap()
                .contains(&json!(style::SUGGESTION_TAG))
        );
        assert_eq!(s["assets"], json!([a.asset, b.asset]));
        let palette = s["rules"]["colors"]["palette"].as_array().unwrap();
        assert!(!palette.is_empty() && palette.len() <= 8);
        assert_eq!(s["rules"]["colors"]["primary"], palette[0]);
        let id = s["id"].as_str().unwrap().to_owned();
        let revision = s["revision"].clone();

        // A different directory with the same name gets its own suggestion.
        env.ingest("other/hud/play_button.png", "ui", &png(90), None)
            .unwrap();
        assert_eq!(env.styles().len(), 2);

        // Refreshing unchanged files does not rewrite the suggestion.
        env.ingest("ui/hud/play_button.png", "ui", &png(30), Some(&a))
            .unwrap();
        assert_eq!(env.record("styles", &id)["revision"], revision);

        // The user accepts it: from now on it is theirs and applies explicitly.
        style::dispatch(
            &env.store,
            json!({"action": "save", "id": id, "data": {"active": true}}),
        )
        .unwrap();
        let accepted = env.record("styles", &id);
        let c = env
            .ingest("ui/hud/exit_button.png", "ui", &png(120), None)
            .unwrap();
        assert_eq!(c.style.as_deref(), Some(id.as_str()));
        let after = env.record("styles", &id);
        assert_eq!(after["revision"], accepted["revision"]);
        assert_eq!(after["assets"], accepted["assets"]);
        assert_eq!(env.styles().len(), 2);
    }

    #[test]
    fn inactive_palette_with_only_user_colors_changed_is_never_rewritten() {
        let env = env();
        let a = env
            .ingest("ui/hud/play_button.png", "ui", &png(12), None)
            .unwrap();
        let generated = env.styles().pop().unwrap();
        let id = generated["id"].as_str().unwrap();
        assert!(generated["generated_palette"].is_string());
        style::dispatch(
            &env.store,
            json!({
                "action":"save","id":id,
                "data":{"rules":{"colors":{"primary":"#102030","palette":["#102030","#ffffff"]}}}
            }),
        )
        .unwrap();
        let edited = env.record("styles", id);
        assert_eq!(edited["active"], false);
        assert!(edited.get("generated_palette").is_none());
        assert_eq!(edited["rules"]["colors"]["primary"], "#102030");
        env.ingest("ui/hud/play_button.png", "ui", &png(23), Some(&a))
            .unwrap();
        env.ingest("ui/hud/exit_button.png", "ui", &png(35), None)
            .unwrap();
        assert_eq!(env.record("styles", id), edited);
        assert_eq!(env.styles().len(), 1);
    }

    #[test]
    fn different_sources_deduplicate_blobs_but_keep_versions_and_user_rollbacks_apart() {
        let env = env();
        let bytes = png(17);
        let a = env.ingest("ui/play.png", "image", &bytes, None).unwrap();
        let b = env.ingest("ui/close.png", "image", &bytes, None).unwrap();
        assert_ne!(a.asset, b.asset);
        assert_eq!(count(&env.home.join("library/blobs")), 1);
        let stable = env.record("assets", &b.asset);
        let changed = env
            .ingest("ui/play.png", "image", &png(25), Some(&a))
            .unwrap();
        assert_eq!(changed.version, 2);
        assert_eq!(env.record("assets", &b.asset), stable);
        let rollback = env
            .ingest("ui/play.png", "image", &bytes, Some(&changed))
            .unwrap();
        assert_eq!(rollback.version, 1);
        assert_eq!(env.record("assets", &a.asset)["active"], 1);
        asset::dispatch(
            &env.store,
            json!({"action":"activate","id":a.asset,"data":{"version":2}}),
        )
        .unwrap();
        let new = env
            .ingest("ui/play.png", "image", &png(44), Some(&rollback))
            .unwrap();
        assert_eq!(new.version, 3);
        assert_eq!(env.record("assets", &a.asset)["active"], 2);
        assert!(asset::attachment_intact(
            &env.store, "private", &a.asset, 1, &bytes
        ));
        assert!(asset::attachment_intact(
            &env.store,
            "private",
            &a.asset,
            3,
            &png(44)
        ));
        assert_eq!(env.record("assets", &b.asset), stable);
    }

    #[test]
    fn explicit_user_styles_bind_but_ties_and_foreign_styles_do_not() {
        let env = env();
        let user = style::dispatch(
            &env.store,
            json!({"action": "save", "area": "icons",
                   "data": {"name": "Icon look", "rules": {"colors": {"primary": "#112233"}}}}),
        )
        .unwrap();
        let user_id = user["id"].as_str().unwrap().to_owned();
        let a = env
            .ingest("gfx/icons/coin.png", "icon", &png(5), None)
            .unwrap();
        assert_eq!(a.style.as_deref(), Some(user_id.as_str()));
        // The user style is untouched; the suggestion is separate and inactive.
        let rec = env.record("styles", &user_id);
        assert_eq!(rec["revision"], 1);
        assert!(rec.get("assets").is_none());
        let suggestions: Vec<Value> = env
            .styles()
            .into_iter()
            .filter(|s| s["id"] != json!(user_id))
            .collect();
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0]["active"], false);

        // Two equally ranked active styles: no automatic choice, no mixing.
        style::dispatch(
            &env.store,
            json!({"action": "save", "area": "icons", "data": {"name": "Second"}}),
        )
        .unwrap();
        let b = env
            .ingest("gfx/icons/gem.png", "icon", &png(6), None)
            .unwrap();
        assert_eq!(b.style, None);
        assert!(b.ambiguous);
    }

    #[test]
    fn helpers_are_bounded_and_deterministic() {
        assert_eq!(key("My UI/Hud!!"), Some("my-ui-hud".to_owned()));
        assert_eq!(key("***"), None);
        assert!(key(&"a".repeat(200)).unwrap().len() <= MAX_KEY);
        assert_eq!(component("PlayButton.png", "ui"), None);
        assert_eq!(
            component("play_buttons2.png", "ui").as_deref(),
            Some("button")
        );
        assert_eq!(component("coin.png", "icon").as_deref(), Some("icon"));
        assert_eq!(marker("ui/hud"), marker("ui/hud"));
        assert_ne!(marker("ui/hud"), marker("other/hud"));
        assert!(marker("x").len() <= MAX_TAG);
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        assert!(suggestion_name(Some(&a), Some(&b)).chars().count() <= MAX_NAME);
        let facts = Facts {
            tags: vec![
                "Forest".into(),
                "x".repeat(97),
                "forest".into(),
                "a b".into(),
            ],
            ..Default::default()
        };
        assert_eq!(
            tags("texture", &facts),
            ["onboard", "texture", "forest", "a-b"]
        );
        assert!(plain_path("ui/hud/a.png"));
        for bad in [
            "",
            "/a.png",
            "a//b.png",
            "./a.png",
            "a/../b.png",
            "c:/a.png",
            " a.png",
        ] {
            assert!(!plain_path(bad), "{bad}");
        }
    }
}
