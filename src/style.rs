//! Durable design styles: named rule sets with variants and linked assets,
//! automatic selection per area and component, and explicit per-component
//! compositions.
//!
//! Records live as one JSON file each in the library directory `styles`.
//! Every record embeds a `library::Access`; visibility and ownership always
//! come from it and ACL internals never leave this module. Styles are never
//! merged: a resolution returns exactly one style, and a composition assigns
//! one style per component.

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

use crate::library::{Access, Library};
use crate::store::Store;

const DIR: &str = "styles";
const PREFIX: &str = "style-";
const MAX_RECORD: u64 = 64 * 1024;
const MAX_NAME: usize = 80;
const MAX_TAGS: usize = 16;
const MAX_TAG: usize = 40;
const MAX_KEY: usize = 64;
const MAX_ASSETS: usize = 64;
const MAX_ASSET_ID: usize = 96;
const MAX_COMPONENTS: usize = 32;
const MAX_ENTRIES: usize = 64;
const MAX_VARIANTS: usize = 16;
const MAX_ARRAY: usize = 32;
const MAX_TEXT: usize = 400;
const MAX_DEPTH: usize = 3;
const MAX_QUERY: usize = 300;
const MAX_KNOWN: usize = 200;
const DEFAULT_LIMIT: usize = 10;
const MAX_LIMIT: usize = 50;
const DEFAULT_BUDGET: usize = 900;
const MIN_BUDGET: usize = 60;
const MAX_BUDGET: usize = 8000;
const SECTIONS: [&str; 4] = ["colors", "typography", "layout", "interactions"];
const ACTIONS: &str = "save, search, get, resolve, compose or grant";

// ---------------------------------------------------------------- input

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    action: String,
    id: Option<String>,
    query: Option<String>,
    path: Option<String>,
    scope: Option<String>,
    style: Option<String>,
    component: Option<String>,
    area: Option<String>,
    known: Option<String>,
    detail: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    budget: Option<usize>,
    data: Option<Map<String, Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveData {
    name: Option<String>,
    rules: Option<Rules>,
    assets: Option<Vec<String>>,
    tags: Option<Vec<String>>,
    active: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ComposeData {
    components: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantData {
    project: Option<String>,
    global: Option<bool>,
}

// ---------------------------------------------------------------- records

type Section = Map<String, Value>;

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Variant {
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    colors: Section,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    typography: Section,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    layout: Section,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    interactions: Section,
}

impl Variant {
    fn sections(&self) -> [(&'static str, &Section); 4] {
        [
            ("colors", &self.colors),
            ("typography", &self.typography),
            ("layout", &self.layout),
            ("interactions", &self.interactions),
        ]
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rules {
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    colors: Section,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    typography: Section,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    layout: Section,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    interactions: Section,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    variants: BTreeMap<String, Variant>,
}

impl Rules {
    fn sections(&self) -> [(&'static str, &Section); 4] {
        [
            ("colors", &self.colors),
            ("typography", &self.typography),
            ("layout", &self.layout),
            ("interactions", &self.interactions),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Style,
    Composition,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Style => "style",
            Kind::Composition => "composition",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    kind: Kind,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    component: Option<String>,
    #[serde(default)]
    rules: Rules,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    components: BTreeMap<String, String>,
    // View-only flag. Hidden assignments must not contribute names or counts.
    #[serde(skip)]
    components_filtered: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    assets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    active: bool,
    /// Only a palette generated by this tool is eligible for automatic edits.
    /// The public SaveData type intentionally has no way to set this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generated_palette: Option<String>,
    revision: u64,
    created: String,
    updated: String,
    access: Access,
}

/// Raised by [`select`] and `resolve` when several equally ranked styles
/// apply. Carries only IDs visible to the caller.
#[derive(Debug)]
pub(crate) struct Ambiguous {
    pub(crate) ids: Vec<String>,
}

impl std::fmt::Display for Ambiguous {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Several active styles match equally: {}. Pass --style or deactivate all but one",
            self.ids.join(", ")
        )
    }
}

impl std::error::Error for Ambiguous {}

// ---------------------------------------------------------------- validation

fn single_line(value: &str, what: &str, max: usize) -> Result<()> {
    ensure!(!value.trim().is_empty(), "{what} must not be empty");
    ensure!(
        value.chars().count() <= max,
        "{what} exceeds {max} characters"
    );
    ensure!(
        !value.chars().any(char::is_control),
        "{what} must be a single line without control characters"
    );
    Ok(())
}

/// Area, component, variant and composition keys: lowercase identifiers.
fn key(value: &str, what: &str) -> Result<String> {
    let value = value.trim().to_lowercase();
    ensure!(
        !value.is_empty() && value.len() <= MAX_KEY,
        "{what} must have 1 to {MAX_KEY} characters"
    );
    ensure!(
        value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')),
        "{what} may only contain a-z, 0-9, '_', '-' and '.'"
    );
    Ok(value)
}

fn optional_key(value: Option<&str>, what: &str) -> Result<Option<String>> {
    value.map(|v| key(v, what)).transpose()
}

fn is_style_id(id: &str) -> bool {
    id.len() == PREFIX.len() + 32
        && id.starts_with(PREFIX)
        && id[PREFIX.len()..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn style_id(id: &str) -> Result<&str> {
    ensure!(is_style_id(id), "Invalid style id {id}");
    Ok(id)
}

fn asset_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= MAX_ASSET_ID
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':')),
        "Invalid asset id"
    );
    Ok(())
}

fn rule_value(value: &Value, depth: usize) -> Result<()> {
    match value {
        Value::Null => bail!("Style rules do not accept null"),
        Value::Bool(_) | Value::Number(_) => Ok(()),
        Value::String(s) => {
            ensure!(
                s.chars().count() <= MAX_TEXT,
                "Rule text exceeds {MAX_TEXT} characters"
            );
            ensure!(
                !s.chars().any(char::is_control),
                "Rule text must not contain control characters"
            );
            Ok(())
        }
        Value::Array(items) => {
            ensure!(
                items.len() <= MAX_ARRAY,
                "Rule lists hold at most {MAX_ARRAY} values"
            );
            for item in items {
                ensure!(
                    !matches!(item, Value::Array(_) | Value::Object(_)),
                    "Rule lists hold only plain values"
                );
                rule_value(item, depth)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            ensure!(depth < MAX_DEPTH, "Rules nest at most {MAX_DEPTH} levels");
            section(map, depth + 1)
        }
    }
}

fn section(map: &Section, depth: usize) -> Result<()> {
    ensure!(
        map.len() <= MAX_ENTRIES,
        "A rule group holds at most {MAX_ENTRIES} entries"
    );
    for (k, v) in map {
        single_line(k, "Rule name", MAX_KEY)?;
        rule_value(v, depth)?;
    }
    Ok(())
}

fn check_rules(rules: &Rules) -> Result<()> {
    for (_, s) in rules.sections() {
        section(s, 1)?;
    }
    ensure!(
        rules.variants.len() <= MAX_VARIANTS,
        "A style holds at most {MAX_VARIANTS} variants"
    );
    for (name, variant) in &rules.variants {
        ensure!(
            key(name, "Variant name")? == *name,
            "Variant names must be lowercase identifiers"
        );
        for (_, s) in variant.sections() {
            section(s, 1)?;
        }
    }
    Ok(())
}

fn normalize_rules(mut rules: Rules) -> Result<Rules> {
    let mut variants = BTreeMap::new();
    for (name, variant) in std::mem::take(&mut rules.variants) {
        let name = key(&name, "Variant name")?;
        ensure!(
            variants.insert(name.clone(), variant).is_none(),
            "Duplicate variant {name}"
        );
    }
    rules.variants = variants;
    check_rules(&rules)?;
    Ok(rules)
}

fn normalize_tags(tags: Vec<String>) -> Result<Vec<String>> {
    let mut out = BTreeSet::new();
    for tag in tags {
        let tag = tag.trim().to_lowercase();
        single_line(&tag, "Tag", MAX_TAG)?;
        out.insert(tag);
    }
    ensure!(
        out.len() <= MAX_TAGS,
        "A style holds at most {MAX_TAGS} tags"
    );
    Ok(out.into_iter().collect())
}

fn validate(record: &Record) -> Result<()> {
    style_id(&record.id)?;
    single_line(&record.name, "Style name", MAX_NAME)?;
    for k in [&record.area, &record.component].into_iter().flatten() {
        ensure!(
            key(k, "Area or component")? == *k,
            "Stored key not normalized"
        );
    }
    ensure!(record.tags.len() <= MAX_TAGS, "Too many tags");
    for tag in &record.tags {
        single_line(tag, "Tag", MAX_TAG)?;
    }
    ensure!(record.assets.len() <= MAX_ASSETS, "Too many assets");
    for asset in &record.assets {
        asset_id(asset)?;
    }
    check_rules(&record.rules)?;
    match record.kind {
        Kind::Style => ensure!(
            record.components.is_empty(),
            "Only compositions assign components"
        ),
        Kind::Composition => {
            ensure!(
                !record.components.is_empty() && record.components.len() <= MAX_COMPONENTS,
                "A composition assigns 1 to {MAX_COMPONENTS} components"
            );
            ensure!(
                record.component.is_none()
                    && record.assets.is_empty()
                    && record.rules == Rules::default(),
                "A composition holds only component assignments"
            );
            for (k, v) in &record.components {
                ensure!(key(k, "Component")? == *k, "Stored key not normalized");
                style_id(v)?;
                ensure!(*v != record.id, "A composition cannot contain itself");
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- storage

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn read_record(path: &Path, id: &str) -> Result<Option<Record>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        meta.is_file() && meta.len() <= MAX_RECORD,
        "Unsafe or oversized style record {id}"
    );
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_RECORD + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_RECORD,
        "Oversized style record {id}"
    );
    let mut record: Record = serde_json::from_slice(&bytes)?;
    ensure!(record.id == id, "Style id mismatch in {id}");
    validate(&record)?;
    // Early builds embedded private component names in generated labels.
    if record.kind == Kind::Composition
        && record.name.starts_with("Composition ")
        && record.name.contains('=')
    {
        record.name = composition_name(id);
    }
    Ok(Some(record))
}

fn load(dir: &Path, id: &str) -> Result<Option<Record>> {
    style_id(id)?;
    read_record(&dir.join(format!("{id}.json")), id)
}

/// All readable records. Damaged or foreign files are skipped and counted,
/// never surfaced, so one bad file cannot block selection.
fn scan(dir: &Path) -> Result<(Vec<Record>, usize)> {
    let mut records = Vec::new();
    let mut skipped = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".json")) else {
            continue;
        };
        if !is_style_id(id) {
            continue;
        }
        match read_record(&entry.path(), id) {
            Ok(Some(r)) => records.push(r),
            Ok(None) => (),
            Err(_) => skipped += 1,
        }
    }
    records.sort_by(|a, b| a.id.cmp(&b.id));
    Ok((records, skipped))
}

/// Atomic write: temp file in the same directory, flushed, then renamed.
/// New records never replace an existing file.
fn write(dir: &Path, record: &Record, new: bool) -> Result<()> {
    validate(record)?;
    let bytes = serde_json::to_vec_pretty(record)?;
    ensure!(
        bytes.len() as u64 <= MAX_RECORD,
        "Style exceeds {} KiB; shorten rules or split it into several styles",
        MAX_RECORD / 1024
    );
    let target = dir.join(format!("{}.json", record.id));
    if !new {
        let meta = fs::symlink_metadata(&target)?;
        ensure!(meta.is_file(), "Unsafe style record {}", record.id);
    }
    let mut tmp = tempfile::Builder::new()
        .prefix(".tmp-style-")
        .tempfile_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    persist(tmp, &target, new)
}

fn persist(tmp: NamedTempFile, target: &Path, new: bool) -> Result<()> {
    if new {
        tmp.persist_noclobber(target).map_err(|e| e.error)?;
    } else {
        tmp.persist(target).map_err(|e| e.error)?;
    }
    Ok(())
}

fn styles_dir(lib: &Library) -> Result<PathBuf> {
    lib.dir(DIR)
}

// ---------------------------------------------------------------- selection

/// Filter before scoring, component lookup and summaries. A shared
/// composition does not grant access to any of its constituent styles.
fn readable(store: &Store, dir: &Path, scope: Option<&str>) -> Result<Vec<Record>> {
    let (mut records, _) = scan(dir)?;
    records.retain(|r| r.access.visible(store) && scope.is_none_or(|s| s == r.access.scope()));
    let styles: BTreeSet<_> = records
        .iter()
        .filter(|r| r.kind == Kind::Style)
        .map(|r| r.id.clone())
        .collect();
    for r in &mut records {
        let before = r.components.len();
        r.components.retain(|_, id| styles.contains(id));
        r.components_filtered = r.components.len() != before;
    }
    Ok(records)
}

/// Prefer local styles, then selected project grants, then global styles.
/// Within each group, specificity precedes the final tie-break.
fn locality(store: &Store, access: &Access) -> (u8, u8) {
    match (access.scope(), access.owned(store)) {
        ("private", true) => (2, 1),
        ("project", true) => (2, 0),
        ("project", false) => (1, 0),
        (_, owned) => (0, u8::from(owned)),
    }
}

#[derive(Clone, Copy)]
struct Candidate<'a> {
    target: &'a Record,
    via: Option<&'a Record>,
    specific: u8,
    local: (u8, u8),
}

impl Candidate<'_> {
    fn rank(&self) -> (u8, u8, u8) {
        (self.local.0, self.specific, self.local.1)
    }
}

fn fits(own: Option<&str>, wanted: Option<&str>) -> bool {
    own.is_none() || own == wanted
}

/// Every visible active style or composition entry that applies to the
/// requested area and component. Specificity counts component twice as much
/// as area within the same locality group.
fn candidates<'a>(
    store: &Store,
    records: &'a [Record],
    area: Option<&str>,
    component: Option<&str>,
) -> Vec<Candidate<'a>> {
    let by_id: HashMap<&str, &Record> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut out = Vec::new();
    for record in records {
        if !record.active
            || !fits(record.area.as_deref(), area)
            || (record.kind == Kind::Composition && record.components.is_empty())
        {
            continue;
        }
        let local = locality(store, &record.access);
        let area_bit = u8::from(record.area.is_some());
        match record.kind {
            Kind::Style if fits(record.component.as_deref(), component) => out.push(Candidate {
                target: record,
                via: None,
                specific: 2 * u8::from(record.component.is_some()) + area_bit,
                local,
            }),
            Kind::Style => (),
            Kind::Composition => match component {
                Some(c) => {
                    let target = record
                        .components
                        .get(c)
                        .and_then(|id| by_id.get(id.as_str()))
                        .filter(|t| t.kind == Kind::Style && t.access.visible(store));
                    if let Some(target) = target {
                        out.push(Candidate {
                            target,
                            via: Some(record),
                            specific: 2 + area_bit,
                            local,
                        });
                    }
                }
                None => out.push(Candidate {
                    target: record,
                    via: None,
                    specific: area_bit,
                    local,
                }),
            },
        }
    }
    out
}

enum Choice<'a> {
    Empty,
    One(Candidate<'a>),
    Many(Vec<Candidate<'a>>),
}

fn choose<'a>(mut cands: Vec<Candidate<'a>>) -> Choice<'a> {
    let Some(top) = cands.iter().map(Candidate::rank).max() else {
        return Choice::Empty;
    };
    cands.retain(|c| c.rank() == top);
    cands.sort_by(|a, b| a.target.id.cmp(&b.target.id));
    // Two routes to the same style are not a conflict.
    cands.dedup_by(|a, b| a.target.id == b.target.id);
    if cands.len() == 1 {
        Choice::One(cands[0])
    } else {
        Choice::Many(cands)
    }
}

/// Unique active style for an area and component, for automatic assignment
/// (for example by asset import). `Ok(None)` when nothing applies; an
/// [`Ambiguous`] error when several styles rank equally.
pub(crate) fn select(
    store: &Store,
    lib: &Library,
    area: Option<&str>,
    component: Option<&str>,
) -> Result<Option<String>> {
    let area = optional_key(area, "Area")?;
    let component = optional_key(component, "Component")?;
    let records = readable(store, &styles_dir(lib)?, None)?;
    match choose(candidates(
        store,
        &records,
        area.as_deref(),
        component.as_deref(),
    )) {
        Choice::Empty => Ok(None),
        Choice::One(c) => Ok(Some(c.target.id.clone())),
        Choice::Many(many) => Err(Ambiguous {
            ids: many.into_iter().map(|c| c.target.id.clone()).collect(),
        }
        .into()),
    }
}

/// Whether a style or composition ID exists and is visible to this caller.
pub(crate) fn visible(store: &Store, lib: &Library, id: &str) -> Result<bool> {
    if !is_style_id(id) {
        return Ok(false);
    }
    Ok(load(&styles_dir(lib)?, id)?.is_some_and(|r| r.access.visible(store)))
}

/// Onboarding never infers an assignment to an inactive or foreign design.
pub(crate) fn owned(store: &Store, lib: &Library, id: &str) -> Result<bool> {
    if !is_style_id(id) {
        return Ok(false);
    }
    Ok(load(&styles_dir(lib)?, id)?.is_some_and(|r| {
        r.active && r.access.visible(store) && r.access.owned(store) && r.access.scope() != "global"
    }))
}

/// Tag of styles derived automatically from image palettes during onboarding.
pub(crate) const SUGGESTION_TAG: &str = "onboard-suggestion";
const SUGGESTED_COLORS: usize = 8;

/// One derived palette suggestion: its directory marker tag, generated name,
/// area and component, and the image asset that contributes to it.
pub(crate) struct Suggestion<'a> {
    pub(crate) marker: &'a str,
    pub(crate) name: &'a str,
    pub(crate) area: Option<&'a str>,
    pub(crate) component: Option<&'a str>,
    pub(crate) asset: &'a str,
}

/// Links `asset` to the inactive palette suggestion for its directory and
/// component and recomputes the colors from all linked images. Suggestions
/// are private, inactive and never selected or mixed automatically. Once a
/// user explicitly saves a suggestion, even with its colors alone, it is
/// user-managed and left untouched. Returns the pristine suggestion ID, or
/// `None` when the user took it over or no palette is available.
pub(crate) fn suggest_palette(
    store: &Store,
    lib: &Library,
    s: &Suggestion<'_>,
) -> Result<Option<String>> {
    let area = optional_key(s.area, "Area")?;
    let component = optional_key(s.component, "Component")?;
    let marker = s.marker.trim().to_lowercase();
    single_line(&marker, "Tag", MAX_TAG)?;
    ensure!(marker != SUGGESTION_TAG, "Invalid suggestion marker");
    let name = s.name.trim().to_owned();
    single_line(&name, "Style name", MAX_NAME)?;
    asset_id(s.asset)?;
    let mut tags = vec![marker.clone(), SUGGESTION_TAG.to_owned()];
    tags.sort();
    let dir = styles_dir(lib)?;
    let (records, _) = scan(&dir)?;
    let matches: Vec<&Record> = records
        .iter()
        .filter(|r| {
            r.kind == Kind::Style
                && r.access.owned(store)
                && r.tags.contains(&marker)
                && r.area == area
                && r.component == component
        })
        .collect();
    let pristine = |r: &Record| {
        r.generated_palette.as_ref() == Some(&marker)
            && !r.active
            && r.access.scope() == "private"
            && r.name == name
            && r.tags == tags
            && r.rules.typography.is_empty()
            && r.rules.layout.is_empty()
            && r.rules.interactions.is_empty()
            && r.rules.variants.is_empty()
            && r.rules
                .colors
                .keys()
                .all(|k| k == "palette" || k == "primary")
    };
    // Any taken-over record for this place is a user decision: stay out.
    if matches.iter().any(|r| !pristine(r)) {
        return Ok(None);
    }
    let existing = matches.first().map(|r| (*r).clone());
    let mut assets: Vec<String> = existing
        .as_ref()
        .map(|r| r.assets.clone())
        .unwrap_or_default();
    assets.retain(|a| crate::asset::visible(store, lib, a).unwrap_or(false));
    if !assets.iter().any(|a| a == s.asset) {
        if assets.len() >= MAX_ASSETS {
            return Ok(existing.map(|r| r.id));
        }
        assets.push(s.asset.to_owned());
    }
    let Some(colors) = palette_colors(store, lib, &assets)? else {
        return Ok(existing.map(|r| r.id));
    };
    let stamp = now();
    match existing {
        Some(mut record) => {
            if record.assets != assets || record.rules.colors != colors {
                record.assets = assets;
                record.rules.colors = colors;
                record.revision += 1;
                record.updated = stamp;
                write(&dir, &record, false)?;
            }
            Ok(Some(record.id))
        }
        None => {
            let record = Record {
                id: format!("{PREFIX}{}", uuid::Uuid::new_v4().simple()),
                kind: Kind::Style,
                name,
                area,
                component,
                rules: Rules {
                    colors,
                    ..Rules::default()
                },
                components: BTreeMap::new(),
                components_filtered: false,
                assets,
                tags,
                active: false,
                generated_palette: Some(marker),
                revision: 1,
                created: stamp.clone(),
                updated: stamp,
                access: new_access(store, Some("private"))?,
            };
            write(&dir, &record, true)?;
            Ok(Some(record.id))
        }
    }
}

/// Share-weighted union of the linked images' palettes; deterministic order.
fn palette_colors(store: &Store, lib: &Library, assets: &[String]) -> Result<Option<Section>> {
    let mut weights: BTreeMap<String, f64> = BTreeMap::new();
    let mut images = 0usize;
    for id in assets {
        let colors = crate::asset::palette(store, lib, id)?;
        if colors.is_empty() {
            continue;
        }
        images += 1;
        for (hex, share) in colors {
            *weights.entry(hex).or_default() += share;
        }
    }
    if images == 0 {
        return Ok(None);
    }
    let mut ranked: Vec<(String, f64)> = weights.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let hex: Vec<String> = ranked
        .into_iter()
        .take(SUGGESTED_COLORS)
        .map(|c| c.0)
        .collect();
    let mut colors = Section::new();
    colors.insert("primary".into(), json!(hex[0]));
    colors.insert("palette".into(), json!(hex));
    Ok(Some(colors))
}

// ---------------------------------------------------------------- views

fn tokens(value: &Value) -> usize {
    serde_json::to_string(value).map_or(0, |s| s.len().div_ceil(3))
}

fn budget(input: &Input) -> usize {
    input
        .budget
        .unwrap_or(DEFAULT_BUDGET)
        .clamp(MIN_BUDGET, MAX_BUDGET)
}

fn known(input: &Input) -> Result<BTreeSet<String>> {
    let Some(raw) = input.known.as_deref() else {
        return Ok(BTreeSet::new());
    };
    let ids: BTreeSet<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    ensure!(
        ids.len() <= MAX_KNOWN,
        "--known holds at most {MAX_KNOWN} IDs"
    );
    Ok(ids)
}

fn summary(record: &Record) -> Value {
    let mut out = json!({
        "id": record.id,
        "kind": record.kind.as_str(),
        "name": record.name,
        "scope": record.access.scope(),
        "active": record.active,
    });
    let map = out.as_object_mut().expect("object");
    if let Some(a) = &record.area {
        map.insert("area".into(), json!(a));
    }
    if let Some(c) = &record.component {
        map.insert("component".into(), json!(c));
    }
    if !record.tags.is_empty() {
        map.insert("tags".into(), json!(record.tags));
    }
    if record.components_filtered {
        map.insert("partial".into(), json!(true));
    }
    out
}

/// Asset IDs the caller may see. Linked assets that are private to someone
/// else, deleted or never existed are dropped silently.
fn visible_assets(store: &Store, lib: &Library, record: &Record) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for id in &record.assets {
        if crate::asset::visible(store, lib, id)? {
            out.push(id.clone());
        }
    }
    Ok(out)
}

/// Component assignments whose style the caller may see.
fn visible_components(store: &Store, by_id: &HashMap<&str, &Record>, record: &Record) -> Value {
    let mut out = Map::new();
    for (component, id) in &record.components {
        if let Some(t) = by_id
            .get(id.as_str())
            .filter(|t| t.kind == Kind::Style && t.access.visible(store))
        {
            out.insert(component.clone(), json!({"id": t.id, "name": t.name}));
        }
    }
    Value::Object(out)
}

#[derive(Default)]
struct Pick {
    sections: Vec<&'static str>,
    variants: bool,
    only_variants: Vec<String>,
    assets: bool,
}

/// `get` and `resolve` accept a comma separated section list in `query`:
/// colors, typography, layout, interactions, variants, variants.NAME, assets.
fn pick(query: Option<&str>) -> Result<Pick> {
    let Some(q) = query.map(str::trim).filter(|q| !q.is_empty()) else {
        return Ok(Pick {
            sections: SECTIONS.to_vec(),
            variants: true,
            only_variants: Vec::new(),
            assets: true,
        });
    };
    let mut p = Pick::default();
    for part in q.split(',').map(|s| s.trim().to_lowercase()) {
        if let Some(name) = part.strip_prefix("variants.") {
            p.only_variants.push(key(name, "Variant name")?);
            p.variants = true;
        } else if part == "variants" {
            p.variants = true;
        } else if part == "assets" {
            p.assets = true;
        } else if let Some(s) = SECTIONS.iter().find(|s| **s == part) {
            p.sections.push(s);
        } else {
            bail!(
                "Unknown style section {part}. Use colors, typography, layout, interactions, variants, variants.NAME or assets"
            );
        }
    }
    Ok(p)
}

/// Rule groups in a fixed order, each added only while within budget.
fn fit_rules(rules: &Rules, pick: &Pick, budget: usize) -> (Value, Vec<String>) {
    struct Fit {
        out: Map<String, Value>,
        omitted: Vec<String>,
        used: usize,
        budget: usize,
    }
    impl Fit {
        fn cost(name: &str, value: &Value) -> usize {
            tokens(value) + name.len().div_ceil(3) + 2
        }
        fn fits(&self, name: &str, value: &Value) -> bool {
            self.used + Self::cost(name, value) <= self.budget
        }
        fn add(&mut self, name: &str, value: Value) {
            if self.fits(name, &value) {
                self.used += Self::cost(name, &value);
                self.out.insert(name.to_owned(), value);
            } else {
                self.omitted.push(name.to_owned());
            }
        }
    }
    let mut fit = Fit {
        out: Map::new(),
        omitted: Vec::new(),
        used: 2,
        budget,
    };
    for (name, s) in rules.sections() {
        if pick.sections.contains(&name) && !s.is_empty() {
            fit.add(name, Value::Object(s.clone()));
        }
    }
    if pick.variants && !rules.variants.is_empty() {
        let mut variants = Map::new();
        for (name, v) in &rules.variants {
            if pick.only_variants.is_empty() || pick.only_variants.contains(name) {
                variants.insert(name.clone(), serde_json::to_value(v).unwrap_or_default());
            }
        }
        if !variants.is_empty() {
            let names: Vec<String> = variants.keys().cloned().collect();
            let value = Value::Object(variants);
            if fit.fits("variants", &value) {
                fit.add("variants", value);
            } else {
                // Names only, so the caller can fetch one variant precisely.
                fit.add("variant_names", json!(names));
                fit.omitted.push("variants".into());
            }
        }
    }
    for name in &pick.only_variants {
        if !rules.variants.contains_key(name) {
            fit.omitted.push(format!("variants.{name} (missing)"));
        }
    }
    (Value::Object(fit.out), fit.omitted)
}

/// Only an explicit request for a whole composition expands its visible
/// members. Keep rules under their component, never merge them.
fn expand_components(
    view: &mut Value,
    by_id: &HashMap<&str, &Record>,
    pick: &Pick,
    known: &BTreeSet<String>,
    budget: usize,
) -> bool {
    let mut remaining = budget.saturating_sub(tokens(view) + 32);
    let Some(parts) = view.get_mut("components").and_then(Value::as_object_mut) else {
        return false;
    };
    let mut partial = false;
    for part in parts.values_mut() {
        let Some(id) = part["id"].as_str() else {
            continue;
        };
        if known.contains(id) {
            continue;
        }
        let Some(style) = by_id.get(id) else { continue };
        let (rules, omitted) = fit_rules(&style.rules, pick, remaining.saturating_sub(4));
        partial |= !omitted.is_empty();
        if rules.as_object().is_some_and(|r| !r.is_empty()) {
            remaining = remaining.saturating_sub(tokens(&rules) + 4);
            part["rules"] = rules;
        }
    }
    partial
}

fn full_view(
    store: &Store,
    lib: &Library,
    by_id: &HashMap<&str, &Record>,
    record: &Record,
    pick: &Pick,
    budget: usize,
) -> Result<(Value, bool)> {
    let mut out = summary(record);
    let map = out.as_object_mut().expect("object");
    map.insert("revision".into(), json!(record.revision));
    map.insert("updated".into(), json!(record.updated));
    let mut partial = false;
    if record.kind == Kind::Composition {
        let visible = visible_components(store, by_id, record);
        partial = record.components_filtered
            || visible
                .as_object()
                .is_some_and(|m| m.len() != record.components.len());
        map.insert("components".into(), visible);
    } else {
        if pick.assets {
            let assets = visible_assets(store, lib, record)?;
            if !assets.is_empty() {
                map.insert("assets".into(), json!(assets));
            }
        }
        let used = tokens(&Value::Object(map.clone()));
        let (rules, omitted) = fit_rules(&record.rules, pick, budget.saturating_sub(used));
        map.insert("rules".into(), rules);
        if omitted.iter().any(|o| !o.ends_with("(missing)")) {
            partial = true;
        }
        if !omitted.is_empty() {
            map.insert("omitted".into(), json!(omitted));
        }
    }
    map.insert("partial".into(), json!(partial));
    Ok((out, partial))
}

// ---------------------------------------------------------------- search

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .map(str::to_owned)
        .collect()
}

fn word_match(query: &str, word: &str) -> bool {
    query == word
        || (query.len() >= 4
            && word.len() >= 4
            && (word.starts_with(query) || query.starts_with(word)))
}

fn rule_words(rules: &Rules, out: &mut Vec<String>) {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(s) => out.extend(words(s)),
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            Value::Object(m) => m.iter().for_each(|(k, v)| {
                out.extend(words(k));
                walk(v, out);
            }),
            _ => (),
        }
    }
    let mut groups = vec![rules.sections()];
    for (name, v) in &rules.variants {
        out.extend(words(name));
        groups.push(v.sections());
    }
    for g in groups {
        for (name, s) in g {
            if !s.is_empty() {
                out.push(name.to_owned());
                walk(&Value::Object(s.clone()), out);
            }
        }
    }
}

/// Weighted share of query words found. Names and tags weigh 3, area and
/// component 2, rule keys and values 1. At least half the query words must
/// match, so loosely related styles stay out.
fn score(record: &Record, query: &[String]) -> u32 {
    let strong: Vec<String> = words(&record.name)
        .into_iter()
        .chain(record.tags.iter().flat_map(|t| words(t)))
        .collect();
    let medium: Vec<String> = [&record.area, &record.component]
        .into_iter()
        .flatten()
        .flat_map(|k| words(k))
        .chain(record.components.keys().flat_map(|k| words(k)))
        .collect();
    let mut weak = Vec::new();
    rule_words(&record.rules, &mut weak);
    let mut total = 0;
    let mut matched = 0;
    for q in query {
        let hit = |list: &[String]| list.iter().any(|w| word_match(q, w));
        let w = if hit(&strong) {
            3
        } else if hit(&medium) {
            2
        } else if hit(&weak) {
            1
        } else {
            0
        };
        if w > 0 {
            matched += 1;
        }
        total += w;
    }
    if matched * 2 < query.len() { 0 } else { total }
}

fn search(store: &Store, lib: &Library, input: &Input) -> Result<Value> {
    let dir = styles_dir(lib)?;
    let query = input.query.as_deref().map(str::trim).unwrap_or_default();
    ensure!(query.chars().count() <= MAX_QUERY, "Query too long");
    let qwords = words(query);
    ensure!(
        query.is_empty() || !qwords.is_empty(),
        "Query needs at least one word of two or more characters"
    );
    let scope = input.scope.as_deref();
    if let Some(s) = scope {
        ensure!(
            matches!(s, "private" | "project" | "global"),
            "Choose scope private, project or global"
        );
    }
    let area = optional_key(input.area.as_deref(), "Area")?;
    let component = optional_key(input.component.as_deref(), "Component")?;
    let detail = input.detail.as_deref().unwrap_or("compact");
    ensure!(
        matches!(detail, "ids" | "compact" | "full"),
        "Choose detail ids, compact or full"
    );
    let known = known(input)?;
    let limit = input.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let offset = input.offset.unwrap_or(0);
    let budget = budget(input);

    let records = readable(store, &dir, scope)?;
    let mut hits: Vec<(u32, &Record)> = Vec::new();
    let mut skipped_known = 0;
    for r in &records {
        if area
            .as_deref()
            .is_some_and(|a| r.area.as_deref() != Some(a))
            || component
                .as_deref()
                .is_some_and(|c| r.component.as_deref() != Some(c) && !r.components.contains_key(c))
        {
            continue;
        }
        let s = if qwords.is_empty() {
            0
        } else {
            score(r, &qwords)
        };
        if !qwords.is_empty() && s == 0 {
            continue;
        }
        if known.contains(&r.id) {
            skipped_known += 1;
            continue;
        }
        hits.push((s, r));
    }
    hits.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.active.cmp(&a.1.active))
            .then_with(|| b.1.updated.cmp(&a.1.updated))
            .then_with(|| a.1.id.cmp(&b.1.id))
    });
    let total = hits.len();
    let mut items = Vec::new();
    let mut used = 20;
    let mut next = offset;
    for (s, r) in hits.iter().skip(offset).take(limit) {
        let mut item = match detail {
            "ids" => json!({"id": r.id}),
            _ => summary(r),
        };
        if detail == "full" {
            let map = item.as_object_mut().expect("object");
            if r.kind == Kind::Composition {
                map.insert(
                    "components".into(),
                    json!(r.components.keys().collect::<Vec<_>>()),
                );
            } else {
                let groups: Vec<&str> = r
                    .rules
                    .sections()
                    .into_iter()
                    .filter(|(_, s)| !s.is_empty())
                    .map(|(n, _)| n)
                    .collect();
                map.insert("rule_groups".into(), json!(groups));
                if !r.rules.variants.is_empty() {
                    map.insert(
                        "variants".into(),
                        json!(r.rules.variants.keys().collect::<Vec<_>>()),
                    );
                }
                let assets = visible_assets(store, lib, r)?.len();
                if assets > 0 {
                    map.insert("asset_count".into(), json!(assets));
                }
            }
        }
        if !qwords.is_empty() && detail != "ids" {
            item.as_object_mut()
                .expect("object")
                .insert("score".into(), json!(s));
        }
        let cost = tokens(&item) + 1;
        if used + cost > budget && !items.is_empty() {
            break;
        }
        used += cost;
        items.push(item);
        next += 1;
    }
    let partial = next < total;
    let mut out = json!({"items": items, "total": total, "partial": partial});
    let map = out.as_object_mut().expect("object");
    if partial {
        map.insert("next_offset".into(), json!(next));
    }
    if skipped_known > 0 {
        map.insert("known_skipped".into(), json!(skipped_known));
    }
    Ok(out)
}

// ---------------------------------------------------------------- actions

fn not_found(id: &str) -> anyhow::Error {
    anyhow::anyhow!("Style {id} not found")
}

/// A visible record. Missing and invisible records fail identically so
/// foreign IDs cannot be probed.
fn fetch(store: &Store, dir: &Path, id: &str) -> Result<Record> {
    style_id(id)?;
    load(dir, id)?
        .filter(|r| r.access.visible(store))
        .ok_or_else(|| not_found(id))
}

fn fetch_owned(store: &Store, dir: &Path, id: &str) -> Result<Record> {
    let record = fetch(store, dir, id)?;
    ensure!(
        record.access.owned(store),
        "Only the owner can change style {id}"
    );
    Ok(record)
}

fn new_access(store: &Store, scope: Option<&str>) -> Result<Access> {
    match scope {
        None | Some("private") | Some("project") => Access::new(store, scope),
        Some("global") => bail!("Global styles only come from grant with data {{\"global\":true}}"),
        Some(other) => bail!("Choose scope private or project, not {other}"),
    }
}

fn parse<T: serde::de::DeserializeOwned>(
    data: Option<&Map<String, Value>>,
    what: &str,
) -> Result<T> {
    let data = data.ok_or_else(|| anyhow::anyhow!("{what} needs --data"))?;
    serde_json::from_value(Value::Object(data.clone()))
        .map_err(|e| anyhow::anyhow!("Invalid {what} data: {e}"))
}

/// Visible IDs of other active records that now tie with `record` for its
/// own area and component, so the caller can clarify right away.
fn conflicts(store: &Store, records: &[Record], record: &Record) -> Vec<String> {
    if !record.active {
        return Vec::new();
    }
    let component = if record.kind == Kind::Composition {
        None
    } else {
        record.component.as_deref()
    };
    match choose(candidates(
        store,
        records,
        record.area.as_deref(),
        component,
    )) {
        Choice::Many(many) if many.iter().any(|c| c.target.id == record.id) => many
            .into_iter()
            .map(|c| c.target.id.clone())
            .filter(|id| *id != record.id)
            .collect(),
        _ => Vec::new(),
    }
}

fn saved(store: &Store, dir: &Path, record: &Record, created: bool) -> Result<Value> {
    let records = readable(store, dir, None)?;
    let mut out = summary(record);
    let map = out.as_object_mut().expect("object");
    map.insert("revision".into(), json!(record.revision));
    map.insert("created".into(), json!(created));
    let tied = conflicts(store, &records, record);
    if !tied.is_empty() {
        map.insert("ambiguous_with".into(), json!(tied));
        map.insert(
            "hint".into(),
            json!("Equally ranked active styles. Deactivate one, narrow area or component, or pass --style"),
        );
    }
    Ok(out)
}

/// Empty string clears an area or component on update.
fn update_key(target: &mut Option<String>, value: Option<&str>, what: &str) -> Result<()> {
    if let Some(v) = value {
        *target = if v.trim().is_empty() {
            None
        } else {
            Some(key(v, what)?)
        };
    }
    Ok(())
}

fn check_assets(store: &Store, lib: &Library, assets: Vec<String>) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for id in assets {
        let id = id.trim().to_owned();
        asset_id(&id)?;
        ensure!(
            crate::asset::visible(store, lib, &id)?,
            "Asset {id} not found"
        );
        if !out.contains(&id) {
            out.push(id);
        }
    }
    ensure!(
        out.len() <= MAX_ASSETS,
        "A style links at most {MAX_ASSETS} assets"
    );
    Ok(out)
}

fn save(store: &Store, lib: &Library, input: &Input) -> Result<Value> {
    let dir = styles_dir(lib)?;
    let data: SaveData = parse(input.data.as_ref(), "save")?;
    let rules = data.rules.map(normalize_rules).transpose()?;
    let tags = data.tags.map(normalize_tags).transpose()?;
    let assets = data
        .assets
        .map(|a| check_assets(store, lib, a))
        .transpose()?;
    let name = data
        .name
        .map(|n| -> Result<String> {
            let n = n.trim().to_owned();
            single_line(&n, "Style name", MAX_NAME)?;
            Ok(n)
        })
        .transpose()?;
    let stamp = now();
    if let Some(id) = input.id.as_deref() {
        let mut record = fetch_owned(store, &dir, id)?;
        if let Some(scope) = input.scope.as_deref() {
            ensure!(
                scope == record.access.scope(),
                "Save keeps the scope; use grant to share style {id}"
            );
        }
        if record.kind == Kind::Composition {
            ensure!(
                rules.is_none() && assets.is_none() && input.component.is_none(),
                "Compositions take only name, tags, active and area; use compose to reassign components"
            );
        }
        if let Some(n) = name {
            record.name = n;
        }
        if let Some(r) = rules {
            record.rules = r;
        }
        if let Some(t) = tags {
            record.tags = t;
        }
        if let Some(a) = assets {
            record.assets = a;
        }
        if let Some(a) = data.active {
            record.active = a;
        }
        record.generated_palette = None;
        update_key(&mut record.area, input.area.as_deref(), "Area")?;
        update_key(
            &mut record.component,
            input.component.as_deref(),
            "Component",
        )?;
        record.revision += 1;
        record.updated = stamp;
        write(&dir, &record, false)?;
        return saved(store, &dir, &record, false);
    }
    let record = Record {
        id: format!("{PREFIX}{}", uuid::Uuid::new_v4().simple()),
        kind: Kind::Style,
        name: name.ok_or_else(|| anyhow::anyhow!("A new style needs data.name"))?,
        area: optional_key(input.area.as_deref(), "Area")?,
        component: optional_key(input.component.as_deref(), "Component")?,
        rules: rules.unwrap_or_default(),
        components: BTreeMap::new(),
        components_filtered: false,
        assets: assets.unwrap_or_default(),
        tags: tags.unwrap_or_default(),
        active: data.active.unwrap_or(true),
        generated_palette: None,
        revision: 1,
        created: stamp.clone(),
        updated: stamp,
        access: new_access(store, input.scope.as_deref())?,
    };
    write(&dir, &record, true)?;
    saved(store, &dir, &record, true)
}

fn composition_name(id: &str) -> String {
    format!("Composition {}", &id[PREFIX.len()..PREFIX.len() + 8])
}

fn compose(store: &Store, lib: &Library, input: &Input) -> Result<Value> {
    let dir = styles_dir(lib)?;
    let data: ComposeData = parse(input.data.as_ref(), "compose")?;
    ensure!(
        input.component.is_none(),
        "A composition covers several components; name them in data.components"
    );
    ensure!(
        !data.components.is_empty() && data.components.len() <= MAX_COMPONENTS,
        "data.components assigns 1 to {MAX_COMPONENTS} components"
    );
    let mut components = BTreeMap::new();
    for (component, id) in data.components {
        let component = key(&component, "Component")?;
        let id = id.trim().to_owned();
        let target = fetch(store, &dir, &id)?;
        ensure!(
            target.kind == Kind::Style,
            "Compose styles, not compositions ({id})"
        );
        ensure!(
            components.insert(component.clone(), id).is_none(),
            "Component {component} assigned twice"
        );
    }
    let stamp = now();
    if let Some(id) = input.id.as_deref() {
        let mut record = fetch_owned(store, &dir, id)?;
        ensure!(
            record.kind == Kind::Composition,
            "Style {id} is not a composition"
        );
        if let Some(scope) = input.scope.as_deref() {
            ensure!(
                scope == record.access.scope(),
                "Compose keeps the scope; use grant to share {id}"
            );
        }
        ensure!(
            !components.values().any(|v| v == id),
            "A composition cannot contain itself"
        );
        record.components = components;
        update_key(&mut record.area, input.area.as_deref(), "Area")?;
        record.revision += 1;
        record.updated = stamp;
        write(&dir, &record, false)?;
        return saved(store, &dir, &record, false);
    }
    let id = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
    let record = Record {
        name: composition_name(&id),
        id,
        kind: Kind::Composition,
        area: optional_key(input.area.as_deref(), "Area")?,
        component: None,
        rules: Rules::default(),
        components,
        components_filtered: false,
        assets: Vec::new(),
        tags: Vec::new(),
        active: true,
        generated_palette: None,
        revision: 1,
        created: stamp.clone(),
        updated: stamp,
        access: new_access(store, input.scope.as_deref())?,
    };
    write(&dir, &record, true)?;
    saved(store, &dir, &record, true)
}

fn get(store: &Store, lib: &Library, input: &Input) -> Result<Value> {
    let id = input
        .id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("get needs --id"))?;
    let dir = styles_dir(lib)?;
    let record = fetch(store, &dir, id)?;
    let pick = pick(input.query.as_deref())?;
    let (records, _) = if record.kind == Kind::Composition {
        scan(&dir)?
    } else {
        (Vec::new(), 0)
    };
    let by_id: HashMap<&str, &Record> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    Ok(full_view(store, lib, &by_id, &record, &pick, budget(input))?.0)
}

fn grant(store: &Store, lib: &Library, input: &Input) -> Result<Value> {
    let id = input
        .id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("grant needs --id"))?;
    let raw = input.data.as_ref().ok_or_else(|| {
        anyhow::anyhow!("grant needs data {{\"project\":PATH}} or {{\"global\":true}}")
    })?;
    let data: GrantData = parse(Some(raw), "grant")?;
    match (&data.project, data.global) {
        (Some(p), None) => ensure!(
            Path::new(p).is_absolute(),
            "data.project must be an absolute path"
        ),
        (None, Some(true)) => (),
        _ => bail!("grant needs exactly data {{\"project\":PATH}} or {{\"global\":true}}"),
    }
    let dir = styles_dir(lib)?;
    let mut record = fetch_owned(store, &dir, id)?;
    ensure!(
        record.access.scope() != "private",
        "Private styles cannot be shared. Save a copy with --scope project first"
    );
    record.access.grant(store, &Value::Object(raw.clone()))?;
    record.revision += 1;
    record.updated = now();
    write(&dir, &record, false)?;
    Ok(json!({
        "id": record.id,
        "scope": record.access.scope(),
        "revision": record.revision,
    }))
}

fn by_name<'a>(store: &Store, records: &'a [Record], name: &str) -> Vec<&'a Record> {
    let wanted = name.trim().to_lowercase();
    records
        .iter()
        .filter(|r| r.access.visible(store) && r.name.to_lowercase() == wanted)
        .collect()
}

fn resolve(store: &Store, lib: &Library, input: &Input) -> Result<Value> {
    let dir = styles_dir(lib)?;
    let area = optional_key(input.area.as_deref(), "Area")?;
    let component = optional_key(input.component.as_deref(), "Component")?;
    let known = known(input)?;
    let budget = budget(input);
    let scope = input.scope.as_deref();
    if let Some(s) = scope {
        ensure!(
            matches!(s, "private" | "project" | "global"),
            "Choose scope private, project or global"
        );
    }
    let records = readable(store, &dir, scope)?;
    let by_id: HashMap<&str, &Record> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    let query = input.query.as_deref().map(str::trim).unwrap_or_default();
    ensure!(query.chars().count() <= MAX_QUERY, "Query too long");

    let mut reason = "automatic";
    let chosen: Choice = if let Some(style) = input.style.as_deref().map(str::trim) {
        reason = "explicit";
        let explicit: Vec<&Record> = if is_style_id(style) {
            // Preserve the usual not-found response for inaccessible IDs.
            // A visible ID outside the requested scope simply has no match.
            let r = fetch(store, &dir, style)?;
            by_id.get(r.id.as_str()).copied().into_iter().collect()
        } else {
            by_name(store, &records, style)
        };
        let mut cands = Vec::new();
        for r in explicit {
            // An explicit composition still assigns per component.
            if let (Kind::Composition, Some(c)) = (r.kind, component.as_deref()) {
                match r.components.get(c).and_then(|id| by_id.get(id.as_str())) {
                    Some(t) if t.access.visible(store) => cands.push(Candidate {
                        target: t,
                        via: Some(r),
                        specific: 0,
                        local: (0, 0),
                    }),
                    _ => (),
                }
            } else {
                cands.push(Candidate {
                    target: r,
                    via: None,
                    specific: 0,
                    local: (0, 0),
                });
            }
        }
        if cands.is_empty() && !is_style_id(style) {
            return Ok(json!({
                "status": "empty",
                "reason": format!("No visible style named {style}"),
                "partial": false,
            }));
        }
        choose(cands)
    } else {
        choose(candidates(
            store,
            &records,
            area.as_deref(),
            component.as_deref(),
        ))
    };

    let chosen = match chosen {
        // The feature query breaks a tie only when it clearly favours one.
        Choice::Many(many) if !words(query).is_empty() => {
            let q = words(query);
            let mut scored: Vec<(u32, Candidate)> =
                many.iter().map(|c| (score(c.target, &q), *c)).collect();
            scored.sort_by_key(|item| std::cmp::Reverse(item.0));
            if scored[0].0 > 0 && scored[0].0 > scored[1].0 {
                reason = "query";
                Choice::One(scored[0].1)
            } else {
                Choice::Many(many)
            }
        }
        other => other,
    };

    match chosen {
        Choice::Empty => Ok(json!({
            "status": "empty",
            "reason": "No active style applies. Save one or pass --style",
            "partial": false,
        })),
        Choice::Many(many) => {
            let mut items = Vec::new();
            let mut used = 60;
            for c in &many {
                let mut item = summary(c.target);
                if let Some(v) = c.via {
                    item.as_object_mut()
                        .expect("object")
                        .insert("via".into(), json!(v.id));
                }
                let cost = tokens(&item);
                if used + cost > budget && !items.is_empty() {
                    break;
                }
                used += cost;
                items.push(item);
            }
            Ok(json!({
                "status": "ambiguous",
                "items": items,
                "partial": items.len() < many.len(),
                "hint": "Several styles rank equally. Pass --style ID, narrow --area/--component, or deactivate one with save data {\"active\":false}",
            }))
        }
        Choice::One(c) => {
            let specific = match (
                c.via.is_some() || c.target.component.is_some(),
                c.target.area.is_some() || c.via.is_some_and(|v| v.area.is_some()),
            ) {
                (true, true) => "area+component",
                (true, false) => "component",
                (false, true) => "area",
                (false, false) => "general",
            };
            if known.contains(&c.target.id) {
                let mut out = json!({
                    "status": "resolved",
                    "id": c.target.id,
                    "known": true,
                    "reason": reason,
                    "match": specific,
                    "partial": c.target.components_filtered,
                });
                if let Some(v) = c.via {
                    out.as_object_mut()
                        .expect("object")
                        .insert("via".into(), json!(v.id));
                }
                return Ok(out);
            }
            // In resolve, query is the feature description, not a section list.
            let pick = pick(None)?;
            let (mut view, mut partial) = full_view(store, lib, &by_id, c.target, &pick, budget)?;
            if input.style.is_some() && c.target.kind == Kind::Composition {
                partial |= expand_components(&mut view, &by_id, &pick, &known, budget);
            }
            let map = view.as_object_mut().expect("object");
            map.insert("status".into(), json!("resolved"));
            map.insert("reason".into(), json!(reason));
            map.insert("match".into(), json!(specific));
            map.insert("partial".into(), json!(partial));
            if let Some(v) = c.via {
                map.insert("via".into(), json!(v.id));
            }
            Ok(view)
        }
    }
}

/// Entry point for CLI and MCP `style` requests.
pub(crate) fn dispatch(store: &Store, args: Value) -> Result<Value> {
    let input: Input =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Invalid style request: {e}"))?;
    ensure!(
        input.path.is_none(),
        "Style actions take no --path; link files as assets first"
    );
    let lib = Library::open(store)?;
    match input.action.as_str() {
        "save" => save(store, &lib, &input),
        "search" => search(store, &lib, &input),
        "get" => get(store, &lib, &input),
        "resolve" => resolve(store, &lib, &input),
        "compose" => compose(store, &lib, &input),
        "grant" => grant(store, &lib, &input),
        other => bail!("Unknown style action {other}. Use {ACTIONS}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    struct Env {
        home: TempDir,
        games: Vec<TempDir>,
    }

    impl Env {
        fn new() -> Self {
            Self {
                home: tempfile::tempdir().unwrap(),
                games: Vec::new(),
            }
        }

        fn game(&mut self) -> Store {
            let dir = tempfile::tempdir().unwrap();
            let store =
                Store::open_in(dir.path(), true, Some(self.home.path().to_owned())).unwrap();
            self.games.push(dir);
            store
        }
    }

    fn call(store: &Store, args: Value) -> Result<Value> {
        dispatch(store, args)
    }

    fn with(base: Value, extra: Value) -> Value {
        let mut out = base;
        for (k, v) in extra.as_object().unwrap() {
            out[k] = v.clone();
        }
        out
    }

    fn save(store: &Store, extra: Value, data: Value) -> String {
        let args = with(json!({"action": "save", "data": data}), extra);
        call(store, args).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn resolve(store: &Store, args: Value) -> Value {
        call(store, with(json!({"action": "resolve"}), args)).unwrap()
    }

    fn rules(color: &str) -> Value {
        json!({
            "colors": {"primary": color, "text": "#ffffff"},
            "typography": {"font": "GothamSSm", "size": 18},
            "layout": {"padding": 8, "corner": {"radius": 6}},
            "interactions": {"hover": "lighten 10%"},
            "variants": {"Danger": {"colors": {"primary": "#ff0000"}}}
        })
    }

    #[test]
    fn save_get_round_trip_with_sections_and_variants() {
        let mut env = Env::new();
        let game = env.game();
        let id = save(
            &game,
            json!({"component": "Buttons"}),
            json!({"name": "Neon", "rules": rules("#00ffcc"), "tags": ["Dark", "dark", "neon"]}),
        );
        assert!(is_style_id(&id));
        let full = call(&game, json!({"action": "get", "id": id})).unwrap();
        assert_eq!(full["id"], id);
        assert_eq!(full["scope"], "private");
        assert_eq!(full["component"], "buttons");
        assert_eq!(full["tags"], json!(["dark", "neon"]));
        assert_eq!(full["rules"]["colors"]["primary"], "#00ffcc");
        assert_eq!(
            full["rules"]["variants"]["danger"]["colors"]["primary"],
            "#ff0000"
        );
        assert_eq!(full["partial"], false);
        assert!(full.get("access").is_none() && !full.to_string().contains("grants"));

        let part = call(
            &game,
            json!({"action": "get", "id": id, "query": "colors,variants.danger"}),
        )
        .unwrap();
        let groups = part["rules"].as_object().unwrap();
        assert_eq!(groups.keys().collect::<Vec<_>>(), ["colors", "variants"]);
        assert!(call(&game, json!({"action": "get", "id": id, "query": "sounds"})).is_err());

        // Tight budget: whole groups dropped, variants reduced to names.
        let small = call(&game, json!({"action": "get", "id": id, "budget": 60})).unwrap();
        assert_eq!(small["partial"], true);
        assert!(!small["omitted"].as_array().unwrap().is_empty());
    }

    #[test]
    fn strict_input_and_storage_limits() {
        let mut env = Env::new();
        let game = env.game();
        let bad = [
            json!({"action": "save", "data": {"name": "x", "colour": 1}}),
            json!({"action": "save", "data": {"name": "x", "rules": {"sounds": {}}}}),
            json!({"action": "save", "data": {"name": "x", "rules": {"colors": {"a": null}}}}),
            json!({"action": "save", "data": {"name": "x", "rules": {"variants": {"v": {"variants": {}}}}}}),
            json!({"action": "save", "data": {"name": "x", "rules": {"layout": {"a": {"b": {"c": {"d": 1}}}}}}}),
            json!({"action": "save", "data": {"name": "two\nlines"}}),
            json!({"action": "save", "data": {"rules": {}}}),
            json!({"action": "save", "scope": "global", "data": {"name": "x"}}),
            json!({"action": "save", "component": "bad name", "data": {"name": "x"}}),
            json!({"action": "save", "data": {"name": "x", "assets": ["missing-asset"]}}),
            json!({"action": "save", "data": {"name": "x", "assets": ["../evil"]}}),
            json!({"action": "save", "path": "a.png", "data": {"name": "x"}}),
            json!({"action": "save", "unknown": 1, "data": {"name": "x"}}),
            json!({"action": "explode"}),
            json!({"action": "get", "id": "../../etc"}),
        ];
        for args in bad {
            assert!(call(&game, args.clone()).is_err(), "{args}");
        }
        // Many keys of long text exceed the record ceiling.
        let mut huge = Map::new();
        for i in 0..MAX_ENTRIES {
            huge.insert(format!("k{i}"), json!("x".repeat(MAX_TEXT)));
        }
        let mut variants = Map::new();
        for v in 0..4 {
            variants.insert(format!("v{v}"), json!({"colors": huge.clone()}));
        }
        let err = call(
            &game,
            json!({"action": "save", "data": {"name": "big", "rules": {"colors": huge, "variants": variants}}}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("KiB"), "{err}");

        // Nothing partial is left behind and a damaged file never blocks reads.
        let id = save(&game, json!({}), json!({"name": "ok"}));
        let lib = Library::open(&game).unwrap();
        let dir = styles_dir(&lib).unwrap();
        fs::write(
            dir.join(format!("{PREFIX}{}.json", "0".repeat(32))),
            b"{broken",
        )
        .unwrap();
        let (records, skipped) = scan(&dir).unwrap();
        assert_eq!((records.len(), skipped), (1, 1));
        assert!(
            fs::read_dir(&dir)
                .unwrap()
                .all(|e| { !e.unwrap().file_name().to_string_lossy().starts_with(".tmp") })
        );
        drop(lib);
        assert_eq!(
            call(&game, json!({"action": "get", "id": id})).unwrap()["name"],
            "ok"
        );
    }

    #[test]
    fn resolve_prefers_specific_within_local_styles_and_never_mixes() {
        let mut env = Env::new();
        let game = env.game();
        let general = save(
            &game,
            json!({}),
            json!({"name": "Base", "rules": rules("#111111")}),
        );
        let buttons = save(
            &game,
            json!({"component": "buttons"}),
            json!({"name": "Buttons", "rules": {"colors": {"primary": "#222222"}}}),
        );
        let shop_buttons = save(
            &game,
            json!({"component": "buttons", "area": "shop"}),
            json!({"name": "Shop buttons", "rules": {"colors": {"primary": "#333333"}}}),
        );
        let r = resolve(&game, json!({}));
        assert_eq!(r["status"], "resolved");
        assert_eq!(r["id"], general);
        assert_eq!(r["match"], "general");
        assert_eq!(
            resolve(&game, json!({"component": "buttons"}))["id"],
            buttons
        );
        let r = resolve(&game, json!({"component": "buttons", "area": "shop"}));
        assert_eq!(r["id"], shop_buttons);
        assert_eq!(r["match"], "area+component");
        // No mixing: the general typography is not merged into the winner.
        assert!(r["rules"].get("typography").is_none());
        // An area-specific style does not leak into other areas.
        let r = resolve(&game, json!({"component": "buttons", "area": "lobby"}));
        assert_eq!(r["id"], buttons);

        let lib = Library::open(&game).unwrap();
        assert_eq!(
            select(&game, &lib, Some("shop"), Some("Buttons")).unwrap(),
            Some(shop_buttons.clone())
        );
        assert_eq!(
            select(&game, &lib, None, Some("panels")).unwrap(),
            Some(general.clone())
        );
        drop(lib);

        // Project and private at equal specificity: private wins.
        let project = save(
            &game,
            json!({"scope": "project", "component": "panels"}),
            json!({"name": "Team panels"}),
        );
        let private = save(
            &game,
            json!({"component": "panels"}),
            json!({"name": "My panels"}),
        );
        assert_eq!(
            resolve(&game, json!({"component": "panels"}))["id"],
            private
        );
        assert_eq!(
            resolve(&game, json!({"component": "panels", "scope": "project"}))["id"],
            project
        );
        // Inactive styles are never chosen automatically, only explicitly.
        call(
            &game,
            json!({"action": "save", "id": private, "data": {"active": false}}),
        )
        .unwrap();
        assert_eq!(
            resolve(&game, json!({"component": "panels"}))["id"],
            project
        );
        let r = resolve(&game, json!({"style": private}));
        assert_eq!(r["id"], private);
        assert_eq!(r["reason"], "explicit");
        assert_eq!(resolve(&game, json!({"style": "my PANELS"}))["id"], private);
    }

    #[test]
    fn ambiguity_is_reported_and_clarified() {
        let mut env = Env::new();
        let game = env.game();
        let a = save(
            &game,
            json!({}),
            json!({"name": "Pastel", "tags": ["cozy"]}),
        );
        let out = call(
            &game,
            json!({"action": "save", "data": {"name": "Grim", "tags": ["horror"]}}),
        )
        .unwrap();
        let b = out["id"].as_str().unwrap().to_owned();
        assert_eq!(out["ambiguous_with"], json!([a]));

        let r = resolve(&game, json!({}));
        assert_eq!(r["status"], "ambiguous");
        let mut ids: Vec<&str> = r["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect();
        ids.sort();
        let mut want = vec![a.as_str(), b.as_str()];
        want.sort();
        assert_eq!(ids, want);
        assert!(r.get("rules").is_none());

        let lib = Library::open(&game).unwrap();
        let err = select(&game, &lib, None, None).unwrap_err();
        assert!(err.downcast_ref::<Ambiguous>().is_some());
        drop(lib);

        // A clearly matching feature query settles the tie; a vague one does not.
        let r = resolve(&game, json!({"query": "horror lobby"}));
        assert_eq!(r["id"], b);
        assert_eq!(r["reason"], "query");
        assert_eq!(
            resolve(&game, json!({"query": "inventory"}))["status"],
            "ambiguous"
        );

        // Duplicate names are ambiguous for explicit selection too.
        save(
            &game,
            json!({"component": "x"}),
            json!({"name": "Pastel", "active": false}),
        );
        assert_eq!(
            resolve(&game, json!({"style": "pastel"}))["status"],
            "ambiguous"
        );
        assert_eq!(resolve(&game, json!({"style": "nope"}))["status"], "empty");

        call(
            &game,
            json!({"action": "save", "id": a, "data": {"active": false}}),
        )
        .unwrap();
        assert_eq!(resolve(&game, json!({}))["id"], b);
    }

    #[test]
    fn compositions_assign_one_style_per_component() {
        let mut env = Env::new();
        let game = env.game();
        let general = save(&game, json!({}), json!({"name": "General"}));
        let a = save(
            &game,
            json!({}),
            json!({"name": "A", "active": false, "rules": {"colors": {"primary": "#a"}}}),
        );
        let b = save(
            &game,
            json!({}),
            json!({"name": "B", "active": false, "rules": {"colors": {"primary": "#b"}}}),
        );
        let comp = call(
            &game,
            json!({"action": "compose", "area": "hud", "data": {"components": {"Buttons": a, "panels": b}}}),
        )
        .unwrap();
        let comp_id = comp["id"].as_str().unwrap().to_owned();
        assert_eq!(comp["kind"], "composition");

        let r = resolve(&game, json!({"area": "hud", "component": "buttons"}));
        assert_eq!(r["id"], a);
        assert_eq!(r["via"], comp_id);
        assert_eq!(r["rules"]["colors"]["primary"], "#a");
        assert_eq!(
            resolve(&game, json!({"area": "hud", "component": "panels"}))["id"],
            b
        );
        // Components the composition does not cover fall back cleanly.
        assert_eq!(
            resolve(&game, json!({"area": "hud", "component": "labels"}))["id"],
            general
        );
        // Without a component the whole composition answers with its parts.
        let r = resolve(&game, json!({"area": "hud"}));
        assert_eq!(r["id"], comp_id);
        assert_eq!(r["components"]["buttons"]["id"], a);
        // Explicit composition plus component.
        assert_eq!(
            resolve(&game, json!({"style": comp_id, "component": "panels"}))["id"],
            b
        );

        let lib = Library::open(&game).unwrap();
        assert_eq!(
            select(&game, &lib, Some("hud"), Some("buttons")).unwrap(),
            Some(a.clone())
        );
        drop(lib);

        for bad in [
            json!({"action": "compose", "data": {"components": {}}}),
            json!({"action": "compose", "data": {"components": {"x": comp_id}}}),
            json!({"action": "compose", "component": "x", "data": {"components": {"x": a}}}),
            json!({"action": "compose", "data": {"components": {"x": format!("{PREFIX}{}", "1".repeat(32))}}}),
            json!({"action": "save", "id": comp_id, "data": {"rules": {}}}),
        ] {
            assert!(call(&game, bad.clone()).is_err(), "{bad}");
        }
        // Reassign in place.
        let upd = call(
            &game,
            json!({"action": "compose", "id": comp_id, "data": {"components": {"buttons": b}}}),
        )
        .unwrap();
        assert_eq!(upd["revision"], 2);
        assert_eq!(
            resolve(&game, json!({"area": "hud", "component": "buttons"}))["id"],
            b
        );
    }

    #[test]
    fn visibility_ownership_and_grants() {
        let mut env = Env::new();
        let owner = env.game();
        let other = env.game();
        let private = save(&owner, json!({}), json!({"name": "Secret look"}));
        let shared = save(
            &owner,
            json!({"scope": "project"}),
            json!({"name": "Shared look"}),
        );

        // Foreign IDs fail exactly like missing ones.
        let missing = format!("{PREFIX}{}", "a".repeat(32));
        let e1 = call(&other, json!({"action": "get", "id": private}))
            .unwrap_err()
            .to_string();
        let e2 = call(&other, json!({"action": "get", "id": missing}))
            .unwrap_err()
            .to_string();
        assert_eq!(e1.replace(&private, "ID"), e2.replace(&missing, "ID"));
        let found = call(&other, json!({"action": "search", "query": "look"})).unwrap();
        assert_eq!(found["items"], json!([]));
        assert_eq!(resolve(&other, json!({}))["status"], "empty");
        assert!(
            call(
                &other,
                json!({"action": "compose", "data": {"components": {"b": shared}}})
            )
            .is_err()
        );

        // Grants: private never, project only with explicit data, owner only.
        let root = env.games[1].path().canonicalize().unwrap();
        let to_other = json!({"project": root.to_string_lossy()});
        assert!(
            call(
                &owner,
                json!({"action": "grant", "id": private, "data": to_other})
            )
            .is_err()
        );
        assert!(call(&owner, json!({"action": "grant", "id": shared})).is_err());
        assert!(
            call(
                &owner,
                json!({"action": "grant", "id": shared, "data": {"global": false}})
            )
            .is_err()
        );
        assert!(
            call(
                &owner,
                json!({"action": "grant", "id": shared, "data": {"project": "relative"}})
            )
            .is_err()
        );
        let g = call(
            &owner,
            json!({"action": "grant", "id": shared, "data": to_other}),
        )
        .unwrap();
        assert_eq!(g, json!({"id": shared, "scope": "project", "revision": 2}));
        assert_eq!(
            call(&other, json!({"action": "get", "id": shared})).unwrap()["name"],
            "Shared look"
        );
        assert!(
            call(
                &other,
                json!({"action": "save", "id": shared, "data": {"name": "Mine"}})
            )
            .is_err()
        );
        assert!(
            call(
                &other,
                json!({"action": "grant", "id": shared, "data": {"global": true}})
            )
            .is_err()
        );
        // Save cannot change the scope.
        assert!(
            call(
                &owner,
                json!({"action": "save", "id": shared, "scope": "private", "data": {}})
            )
            .is_err()
        );

        // A granted style ranks below the receiver's own style.
        assert_eq!(resolve(&other, json!({}))["id"], shared);
        let own = save(&other, json!({"scope": "project"}), json!({"name": "Own"}));
        assert_eq!(resolve(&other, json!({}))["id"], own);

        // A shared composition never reveals the owner's private parts.
        let comp = call(
            &owner,
            json!({"action": "compose", "scope": "project", "data": {"components": {"buttons": private, "panels": shared}}}),
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        call(
            &owner,
            json!({"action": "grant", "id": comp, "data": to_other}),
        )
        .unwrap();
        let seen = call(&other, json!({"action": "get", "id": comp})).unwrap();
        assert!(!seen.to_string().contains(&private));
        assert_eq!(seen["components"]["panels"]["id"], shared);
        let r = resolve(&other, json!({"style": comp, "component": "buttons"}));
        assert_eq!(r["status"], "empty");

        let lib = Library::open(&other).unwrap();
        assert!(!visible(&other, &lib, &private).unwrap());
        assert!(visible(&other, &lib, &shared).unwrap());
        assert!(!visible(&other, &lib, "garbage").unwrap());
    }

    #[test]
    fn search_is_relevant_budgeted_and_skips_known() {
        let mut env = Env::new();
        let game = env.game();
        let neon = save(
            &game,
            json!({"component": "buttons"}),
            json!({"name": "Neon buttons", "tags": ["cyber"]}),
        );
        let wood = save(
            &game,
            json!({"area": "village"}),
            json!({"name": "Rustic", "rules": {"colors": {"primary": "walnut brown"}}}),
        );
        for i in 0..12 {
            save(
                &game,
                json!({"area": "filler"}),
                json!({"name": format!("Filler style {i}"), "active": false}),
            );
        }
        let r = call(&game, json!({"action": "search", "query": "neon"})).unwrap();
        assert_eq!(r["items"].as_array().unwrap().len(), 1);
        assert_eq!(r["items"][0]["id"], neon);
        let r = call(&game, json!({"action": "search", "query": "walnut"})).unwrap();
        assert_eq!(r["items"][0]["id"], wood);
        let r = call(&game, json!({"action": "search", "query": "spaceship"})).unwrap();
        assert_eq!(r["items"], json!([]));

        let r = call(
            &game,
            json!({"action": "search", "query": "neon", "known": neon}),
        )
        .unwrap();
        assert_eq!(r["items"], json!([]));
        assert_eq!(r["known_skipped"], 1);

        let r = call(
            &game,
            json!({"action": "search", "area": "filler", "limit": 5}),
        )
        .unwrap();
        assert_eq!(r["total"], 12);
        assert_eq!(r["partial"], true);
        assert_eq!(r["next_offset"], 5);
        let r = call(
            &game,
            json!({"action": "search", "area": "filler", "offset": 10, "limit": 5}),
        )
        .unwrap();
        assert_eq!(r["items"].as_array().unwrap().len(), 2);
        assert_eq!(r["partial"], false);
        let r = call(
            &game,
            json!({"action": "search", "area": "filler", "limit": 50, "budget": 60}),
        )
        .unwrap();
        assert!(r["partial"] == true && r["items"].as_array().unwrap().len() < 12);
        let r = call(
            &game,
            json!({"action": "search", "query": "neon", "detail": "ids"}),
        )
        .unwrap();
        assert_eq!(r["items"], json!([{"id": neon}]));
        let r = call(
            &game,
            json!({"action": "search", "component": "buttons", "detail": "full"}),
        )
        .unwrap();
        assert_eq!(r["items"][0]["id"], neon);

        // Resolve with a known ID answers only the reference.
        let r = resolve(&game, json!({"component": "buttons", "known": neon}));
        assert_eq!(r["known"], true);
        assert!(r.get("rules").is_none());
    }

    #[test]
    fn updates_bump_revision_and_keep_identity() {
        let mut env = Env::new();
        let game = env.game();
        let id = save(
            &game,
            json!({"component": "buttons"}),
            json!({"name": "First", "rules": rules("#000000")}),
        );
        let out = call(
            &game,
            json!({"action": "save", "id": id, "component": "", "area": "Shop",
                   "data": {"name": "Second", "rules": {"colors": {"primary": "#fff"}}}}),
        )
        .unwrap();
        assert_eq!(out["revision"], 2);
        assert_eq!(out["created"], false);
        let got = call(&game, json!({"action": "get", "id": id})).unwrap();
        assert_eq!(got["name"], "Second");
        assert_eq!(got["area"], "shop");
        assert!(got.get("component").is_none());
        assert!(got["rules"].get("typography").is_none());
    }
}
