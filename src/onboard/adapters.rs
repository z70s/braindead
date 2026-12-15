//! Pure, bounded adapters for Roblox (Rojo / Renium) project detection,
//! content classification, and safe metadata extraction.
//!
//! No filesystem, network, or script execution is performed anywhere in this
//! module. All inputs are treated as untrusted and strictly bounded.

use super::Facts;
use crate::intel::luau;
use image::{ImageFormat, ImageReader, Limits};
use pulldown_cmark::{Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};
use serde_json::{Map, Value};
use std::io::Cursor;

const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_PATH_LEN: usize = 512;
const MAX_PATH_DEPTH: usize = 32;
const MAX_TREE_DEPTH: usize = 32;
const MAX_TREE_NODES: usize = 4_096;
const MAX_MD_EVENTS: usize = 16_384;
const MAX_TEXT_LINES: usize = 4_096;
const MAX_PURPOSE_CHARS: usize = 120;
const MAX_LIST_ITEMS: usize = 8;
const MAX_ITEM_CHARS: usize = 96;
const MAX_TAG_CHARS: usize = 40;
const MAX_IMAGE_DIM: u32 = 8_192;
const MAX_IMAGE_PIXELS: u64 = 16_777_216;
const MAX_IMAGE_ALLOC: u64 = 4 * 1024 * 1024;

/// Recognized top-level Roblox services used to validate unambiguous Rojo trees.
const ROBLOX_SERVICES: &[&str] = &[
    "AnalyticsService",
    "AssetService",
    "AvatarEditorService",
    "BadgeService",
    "Chat",
    "CollectionService",
    "ContentProvider",
    "ContextActionService",
    "DataStoreService",
    "GuiService",
    "HapticService",
    "HttpService",
    "InsertService",
    "Lighting",
    "LocalizationService",
    "MarketplaceService",
    "MaterialService",
    "MemoryStoreService",
    "MessagingService",
    "NetworkClient",
    "PathfindingService",
    "PhysicsService",
    "Players",
    "PolicyService",
    "ProximityPromptService",
    "ReplicatedFirst",
    "ReplicatedStorage",
    "RunService",
    "ServerScriptService",
    "ServerStorage",
    "SocialService",
    "SoundService",
    "StarterCharacterScripts",
    "StarterGui",
    "StarterPack",
    "StarterPlayer",
    "StarterPlayerScripts",
    "Teams",
    "TestService",
    "TextChatService",
    "TweenService",
    "UserInputService",
    "VRService",
    "VoiceChatService",
    "Workspace",
];

/// Validates a root `*.project.json`, `*.project.jsonc`, or `renium.project.jsonc`
/// marker as a genuine Roblox project without escaping paths or ambiguous shapes.
pub(super) fn marker(path: &str, bytes: &[u8]) -> bool {
    project_shape(path, bytes) == Some(ProjectShape::Game)
}

/// A Rojo subtree such as a Folder mapping is part of the enclosing game.
/// A broken or unreadable nested marker must not expose another game.
pub(super) fn fragment(path: &str, bytes: &[u8]) -> bool {
    project_shape(path, bytes) == Some(ProjectShape::Fragment)
}

#[derive(PartialEq)]
enum ProjectShape {
    Game,
    Fragment,
}

fn project_shape(path: &str, bytes: &[u8]) -> Option<ProjectShape> {
    if bytes.is_empty() || bytes.len() > MAX_INPUT_BYTES {
        return None;
    }
    if path.contains(['/', '\\']) || !allowed_segment(path) {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    let is_renium = lower == "renium.project.jsonc";
    let is_jsonc = lower.ends_with(".project.jsonc") && lower.len() > ".project.jsonc".len();
    let is_json = lower.ends_with(".project.json") && lower.len() > ".project.json".len();
    if !is_json && !is_jsonc {
        return None;
    }
    let stem = if is_jsonc {
        &path[..path.len() - ".project.jsonc".len()]
    } else {
        &path[..path.len() - ".project.json".len()]
    };
    if stem.is_empty() || stem.starts_with(['.', '$']) {
        return None;
    }

    let raw = std::str::from_utf8(bytes).ok()?;
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let value = if is_jsonc {
        parse_jsonc(text)
    } else {
        serde_json::from_str::<Value>(text).ok()
    }?;
    let obj = value.as_object()?;
    if is_renium {
        return valid_renium_project(obj).then_some(ProjectShape::Game);
    }
    if !valid_rojo_project(obj) {
        return None;
    }
    let tree = obj.get("tree")?.as_object()?;
    if tree.get("$className").and_then(Value::as_str) == Some("DataModel")
        || tree.keys().any(|name| is_roblox_service(name))
    {
        Some(ProjectShape::Game)
    } else {
        Some(ProjectShape::Fragment)
    }
}

/// Classifies a normalized project-relative path into a canonical kind shared
/// with `src/asset.rs` (`KINDS`) and `src/onboard/library.rs`.
///
/// Marker files, hidden/sensitive paths, boilerplate docs, and unsupported
/// formats return `None`.
pub(super) fn classify(path: &str) -> Option<&'static str> {
    if !valid_relative_path(path) {
        return None;
    }
    let file = path.rsplit('/').next()?;
    let lower = file.to_ascii_lowercase();
    if lower.ends_with(".project.json") || lower.ends_with(".project.jsonc") {
        return None;
    }
    let (stem, ext) = lower.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    match ext {
        "luau" | "lua" => Some("script"),
        "md" | "markdown" => relevant_markdown(stem).then_some("document"),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tga" | "tif" | "tiff" | "dds"
        | "ktx" | "ktx2" | "exr" | "hdr" | "psd" | "svg" => Some("image"),
        "obj" | "mtl" | "fbx" | "glb" | "gltf" | "dae" | "stl" | "ply" | "blend" | "usd"
        | "usda" | "usdc" | "usdz" | "3ds" | "rbxm" | "rbxmx" | "mesh" => Some("model"),
        "rbxl" | "rbxlx" => Some("place"),
        "wav" | "ogg" | "mp3" | "flac" | "m4a" | "aac" => Some("audio"),
        "mp4" | "webm" | "mov" | "avi" | "mkv" => Some("video"),
        "ttf" | "otf" | "woff" | "woff2" => Some("font"),
        "anim" | "bvh" => Some("animation"),
        _ => None,
    }
}

/// Derives bounded, non-sensitive structural facts for a classified project file.
pub(super) fn describe(path: &str, kind: &str, bytes: &[u8]) -> Facts {
    if !valid_relative_path(path) {
        return Facts {
            purpose: clean_purpose("Untrusted path"),
            ..Default::default()
        };
    }
    let raw = match kind {
        "script" => describe_script(path, bytes),
        "document" => describe_document(path, bytes),
        "image" | "model" | "place" | "audio" | "video" | "font" | "animation" => {
            describe_media(path, kind, bytes)
        }
        _ => Facts {
            purpose: clean_purpose(&format!("Project item {}", display_stem(path))),
            tags: path_tags(path, &[]),
            ..Default::default()
        },
    };
    finalize(raw)
}

// ------------------------------------------------------------------ marker

fn parse_jsonc(text: &str) -> Option<Value> {
    let stripped = strip_jsonc_comments(text.as_bytes())?;
    let cleaned = strip_trailing_commas(&stripped);
    serde_json::from_slice(&cleaned).ok()
}

fn strip_jsonc_comments(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            out.push(b);
            i += 1;
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            i += 1;
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return None;
            }
            out.push(b' ');
        } else {
            out.push(b);
            i += 1;
        }
    }
    (!in_string).then_some(out)
}

fn strip_trailing_commas(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut prev_sig: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
                prev_sig = Some(b'"');
            }
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            continue;
        }
        if b == b',' {
            let next_sig = bytes[i + 1..]
                .iter()
                .copied()
                .find(|c| !matches!(c, b' ' | b'\t' | b'\r' | b'\n'));
            if matches!(next_sig, Some(b'}' | b']'))
                && prev_sig.is_some_and(|p| !matches!(p, b'{' | b'[' | b','))
            {
                continue;
            }
        }
        out.push(b);
        if !matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            prev_sig = Some(b);
        }
    }
    out
}

#[derive(Default)]
struct TreeStats {
    paths: usize,
    class_names: usize,
    services: usize,
    root_datamodel: bool,
}

fn valid_rojo_project(obj: &Map<String, Value>) -> bool {
    if !valid_rojo_top_level(obj) {
        return false;
    }
    let Some(tree) = obj.get("tree") else {
        return false;
    };
    valid_rojo_tree(obj, tree)
}

fn valid_renium_project(obj: &Map<String, Value>) -> bool {
    if obj.is_empty() {
        return false;
    }
    if let Some(name) = obj.get("name")
        && !valid_project_name(name)
    {
        return false;
    }
    if let Some(globs) = obj.get("globIgnorePaths")
        && !valid_glob_list(globs)
    {
        return false;
    }

    let mut budget = MAX_TREE_NODES;
    if !renium_paths_safe(obj, 0, &mut budget) {
        return false;
    }

    let has_valid_schema = match obj.get("schemaVersion") {
        None => false,
        Some(v) => match v.as_u64() {
            Some(1..=100) => true,
            _ => return false,
        },
    };

    if let Some(tree) = obj.get("tree") {
        return valid_rojo_tree(obj, tree);
    }

    has_valid_schema
}

fn valid_rojo_top_level(obj: &Map<String, Value>) -> bool {
    if let Some(name) = obj.get("name")
        && !valid_project_name(name)
    {
        return false;
    }
    if let Some(globs) = obj.get("globIgnorePaths")
        && !valid_glob_list(globs)
    {
        return false;
    }
    if let Some(port) = obj.get("servePort")
        && port.as_u64().is_none_or(|p| p == 0 || p > 65_535)
    {
        return false;
    }
    if let Some(addr) = obj.get("serveAddress")
        && !addr
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
    {
        return false;
    }
    if let Some(legacy) = obj.get("emitLegacyScripts")
        && !legacy.is_boolean()
    {
        return false;
    }
    true
}

fn valid_project_name(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        let trimmed = s.trim();
        !trimmed.is_empty()
            && trimmed.chars().count() <= 128
            && !trimmed.chars().any(char::is_control)
    })
}

fn valid_glob_list(v: &Value) -> bool {
    let Some(arr) = v.as_array() else {
        return false;
    };
    if arr.len() > 256 {
        return false;
    }
    arr.iter().all(|item| {
        item.as_str().is_some_and(|s| {
            !s.is_empty()
                && s.len() <= MAX_PATH_LEN
                && !s.chars().any(char::is_control)
                && !s.replace('\\', "/").split('/').any(|seg| seg == "..")
        })
    })
}

fn valid_rojo_tree(root_obj: &Map<String, Value>, tree: &Value) -> bool {
    let mut stats = TreeStats::default();
    let mut budget = MAX_TREE_NODES;
    if !walk_rojo_node(tree, 0, &mut budget, &mut stats) {
        return false;
    }
    let has_name = root_obj.get("name").is_some_and(valid_project_name);
    (stats.paths > 0 && (stats.class_names > 0 || stats.services > 0 || has_name))
        || (stats.root_datamodel && stats.services > 0)
}

fn walk_rojo_node(node: &Value, depth: usize, budget: &mut usize, stats: &mut TreeStats) -> bool {
    if depth > MAX_TREE_DEPTH || *budget == 0 {
        return false;
    }
    *budget -= 1;
    let Some(obj) = node.as_object() else {
        return false;
    };
    for (key, value) in obj {
        if key.starts_with('$') {
            match key.as_str() {
                "$className" => {
                    let Some(cls) = value.as_str() else {
                        return false;
                    };
                    if !is_valid_roblox_class(cls) {
                        return false;
                    }
                    stats.class_names += 1;
                    if depth == 0 && cls == "DataModel" {
                        stats.root_datamodel = true;
                    }
                }
                "$path" => {
                    let Some(path) = extract_rojo_path(value) else {
                        return false;
                    };
                    if !safe_project_path(path) {
                        return false;
                    }
                    stats.paths += 1;
                }
                "$properties" | "$attributes" => {
                    if !value.is_object() {
                        return false;
                    }
                }
                "$ignoreUnknownInstances" => {
                    if !value.is_boolean() {
                        return false;
                    }
                }
                _ => return false,
            }
        } else {
            if key.is_empty()
                || key.chars().count() > 128
                || key.contains(['/', '\\'])
                || key.chars().any(char::is_control)
            {
                return false;
            }
            if depth == 0 && is_roblox_service(key) {
                stats.services += 1;
            }
            if !walk_rojo_node(value, depth + 1, budget, stats) {
                return false;
            }
        }
    }
    true
}

fn extract_rojo_path(value: &Value) -> Option<&str> {
    if let Some(path) = value.as_str() {
        return Some(path);
    }
    let obj = value.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    obj.get("optional")?.as_str()
}

fn renium_paths_safe(obj: &Map<String, Value>, depth: usize, budget: &mut usize) -> bool {
    if depth > MAX_TREE_DEPTH || *budget == 0 {
        return false;
    }
    *budget -= 1;
    for (key, value) in obj {
        if key == "tree" {
            continue;
        }
        let lower = key.to_ascii_lowercase();
        let expects_path = is_path_key(&lower);
        if !check_renium_value(value, expects_path, depth + 1, budget) {
            return false;
        }
    }
    true
}

fn check_renium_value(value: &Value, expects_path: bool, depth: usize, budget: &mut usize) -> bool {
    if depth > MAX_TREE_DEPTH || *budget == 0 {
        return false;
    }
    *budget -= 1;
    match value {
        Value::String(s) => !expects_path || safe_project_path(s),
        Value::Array(items) => items
            .iter()
            .all(|item| check_renium_value(item, expects_path, depth + 1, budget)),
        Value::Object(map) => map.iter().all(|(k, v)| {
            let lower = k.to_ascii_lowercase();
            let non_path = matches!(
                lower.as_str(),
                "mode"
                    | "address"
                    | "host"
                    | "url"
                    | "name"
                    | "id"
                    | "classname"
                    | "$classname"
                    | "$schema"
            );
            let child_expects_path = if non_path {
                false
            } else {
                expects_path || is_path_key(&lower)
            };
            check_renium_value(v, child_expects_path, depth + 1, budget)
        }),
        _ => true,
    }
}

fn is_path_key(lower: &str) -> bool {
    matches!(
        lower,
        "$path"
            | "path"
            | "paths"
            | "root"
            | "roots"
            | "source"
            | "sources"
            | "src"
            | "dir"
            | "dirs"
            | "directory"
            | "directories"
            | "out"
            | "output"
            | "project"
            | "place"
            | "file"
            | "files"
            | "mappings"
            | "mounts"
            | "entry"
            | "include"
            | "optional"
    ) || lower.ends_with("path")
        || lower.ends_with("dir")
        || lower.ends_with("root")
        || lower.ends_with("file")
}

fn is_roblox_service(name: &str) -> bool {
    ROBLOX_SERVICES.contains(&name)
}

fn is_valid_roblox_class(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn safe_project_path(raw: &str) -> bool {
    if raw.is_empty()
        || raw.len() > MAX_PATH_LEN
        || raw.starts_with(['/', '\\', '~'])
        || raw.contains([':', '\0', '*', '?', '<', '>', '|', '"'])
        || raw.chars().any(char::is_control)
    {
        return false;
    }
    let normalized = raw.replace('\\', "/");
    let mut depth = 0usize;
    for part in normalized.split('/') {
        if part == ".." {
            return false;
        }
        if part.is_empty() || part == "." {
            continue;
        }
        depth += 1;
        if depth > MAX_PATH_DEPTH || part.ends_with([' ', '.']) {
            return false;
        }
    }
    true
}

// ------------------------------------------------------------------ script

fn describe_script(path: &str, bytes: &[u8]) -> Facts {
    let stem = display_stem(path);
    let ext = extension_of(path);
    let lang = if ext == "lua" { "Lua" } else { "Luau" };
    let role = script_role(path);

    let mut tags = Vec::new();
    push_tag(&mut tags, "script");
    push_tag(&mut tags, if ext == "lua" { "lua" } else { "luau" });
    push_tag(&mut tags, role);

    if bytes.len() > MAX_INPUT_BYTES {
        extend_path_tags(&mut tags, path);
        return Facts {
            purpose: clean_purpose(&format!("{lang} {role} {stem} (oversized input)")),
            tags,
            ..Default::default()
        };
    }
    let Ok(source) = std::str::from_utf8(bytes) else {
        extend_path_tags(&mut tags, path);
        return Facts {
            purpose: clean_purpose(&format!("{lang} {role} {stem} (non-utf8)")),
            tags,
            ..Default::default()
        };
    };

    let parsed = luau::parse(path, source);

    let mut ranked: Vec<(u8, String)> = Vec::new();
    let mut has_exported_type = false;
    for sym in &parsed.symbols {
        let Some(clean) = clean_luau_symbol(&sym.name) else {
            continue;
        };
        let rank = match sym.kind.as_str() {
            "function" | "method" => {
                if is_private_member(&clean) {
                    4
                } else {
                    0
                }
            }
            "exported_type" | "exported_type_function" => {
                has_exported_type = true;
                1
            }
            "module" => 2,
            "local_function" => {
                if clean.starts_with('_') {
                    5
                } else {
                    3
                }
            }
            "type" | "type_function" => 6,
            _ => 7,
        };
        ranked.push((rank, clean));
    }
    ranked.sort_by_key(|(rank, _)| *rank);

    let mut symbols = Vec::new();
    for (_, name) in ranked {
        push_item(&mut symbols, &name);
        if symbols.len() >= MAX_LIST_ITEMS {
            break;
        }
    }

    let mut requires = Vec::new();
    for req in &parsed.requires {
        if req.dynamic {
            continue;
        }
        if let Some(hint) = clean_luau_require(path, &req.expr) {
            push_item(&mut requires, &hint);
            if requires.len() >= MAX_LIST_ITEMS {
                break;
            }
        }
    }

    if !parsed.remotes.is_empty() {
        push_tag(&mut tags, "remotes");
    }
    if has_exported_type {
        push_tag(&mut tags, "typed");
    }
    extend_path_tags(&mut tags, path);

    let purpose = build_script_purpose(
        lang,
        role,
        &stem,
        &symbols,
        requires.len(),
        parsed.remotes.len(),
    );

    Facts {
        purpose,
        symbols,
        requires,
        tags,
    }
}

fn script_role(path: &str) -> &'static str {
    let file = path.rsplit('/').next().unwrap_or(path);
    let lower = file.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".luau")
        .or_else(|| lower.strip_suffix(".lua"))
        .unwrap_or(&lower);
    if stem.ends_with(".server") || stem.ends_with(".legacy") {
        "server"
    } else if stem.ends_with(".client") || stem.ends_with(".local") {
        "client"
    } else if stem.ends_with(".plugin") {
        "plugin"
    } else if stem.ends_with(".spec") || stem.ends_with(".test") {
        "test"
    } else {
        "module"
    }
}

fn clean_luau_symbol(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_ITEM_CHARS
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':'))
        || looks_sensitive(trimmed)
    {
        return None;
    }
    let first = trimmed.as_bytes()[0];
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    Some(trimmed.to_owned())
}

fn is_private_member(name: &str) -> bool {
    let leaf = name.rsplit(['.', ':']).next().unwrap_or(name);
    leaf.starts_with('_')
}

fn clean_luau_require(source_path: &str, expr: &str) -> Option<String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PATH_LEN || trimmed.chars().any(char::is_control) {
        return None;
    }
    // Quoted string literal require: `./...`, `../...`, `@self/...`, `@game/...`, `@alias/...`.
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        if inner.starts_with("./") || inner.starts_with("../") {
            let resolved = resolve_internal_path(source_path, inner)?;
            return (resolved.chars().count() <= MAX_ITEM_CHARS).then_some(resolved);
        }
        if inner.starts_with('@') {
            return clean_luau_alias_path(inner);
        }
        return None;
    }
    // Instance path require: `script...`, `game:GetService("...")...`, `game...`.
    if trimmed.starts_with("script") || trimmed.starts_with("game") {
        if trimmed.chars().count() > MAX_ITEM_CHARS
            || trimmed.contains(['\\', '\n', '\r', '\t'])
            || looks_sensitive(trimmed)
        {
            return None;
        }
        if trimmed.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'_' | b'.' | b':' | b'(' | b')' | b'[' | b']' | b'"' | b'-'
                )
        }) {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn clean_luau_alias_path(raw: &str) -> Option<String> {
    let (alias, rest) = raw.split_once('/')?;
    let alias_name = alias.strip_prefix('@')?;
    if alias_name.is_empty()
        || !alias_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || rest.is_empty()
    {
        return None;
    }
    let mut parts = Vec::new();
    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || !allowed_segment(seg) {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() || parts.len() > MAX_PATH_DEPTH {
        return None;
    }
    let out = format!("@{alias_name}/{}", parts.join("/"));
    (out.chars().count() <= MAX_ITEM_CHARS && !looks_sensitive(&out)).then_some(out)
}

fn build_script_purpose(
    lang: &str,
    role: &str,
    stem: &str,
    symbols: &[String],
    require_count: usize,
    remote_count: usize,
) -> String {
    let mut text = if role == "module" {
        format!("{lang} module {stem}")
    } else {
        format!("{lang} {role} script {stem}")
    };
    if !symbols.is_empty() {
        let verb = if role == "module" {
            "exporting"
        } else {
            "with"
        };
        let preview: Vec<&str> = symbols.iter().take(2).map(String::as_str).collect();
        text.push(' ');
        text.push_str(verb);
        text.push(' ');
        text.push_str(&preview.join(", "));
    } else {
        let mut notes = Vec::new();
        if require_count > 0 {
            notes.push(format!("{require_count} req"));
        }
        if remote_count > 0 {
            notes.push(format!("{remote_count} remote"));
        }
        if !notes.is_empty() {
            text.push_str(" (");
            text.push_str(&notes.join(", "));
            text.push(')');
        }
    }
    clean_purpose(&text)
}

// ---------------------------------------------------------------- document

fn describe_document(path: &str, bytes: &[u8]) -> Facts {
    let stem = display_stem(path);
    let mut tags = Vec::new();
    push_tag(&mut tags, "document");
    push_tag(&mut tags, "markdown");

    if bytes.len() > MAX_INPUT_BYTES {
        extend_path_tags(&mut tags, path);
        return Facts {
            purpose: clean_purpose(&format!("Markdown doc {stem} (oversized input)")),
            tags,
            ..Default::default()
        };
    }
    let Ok(raw) = std::str::from_utf8(bytes) else {
        extend_path_tags(&mut tags, path);
        return Facts {
            purpose: clean_purpose(&format!("Markdown doc {stem} (non-utf8)")),
            tags,
            ..Default::default()
        };
    };

    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let (header, body) = split_frontmatter(text);
    let fm_title = parse_frontmatter(header, &mut tags);

    let mut symbols = Vec::new();
    let mut requires = Vec::new();
    let mut primary_heading: Option<String> = None;
    let mut primary_is_h1 = false;

    let options = Options::ENABLE_WIKILINKS | Options::ENABLE_TABLES;
    let mut in_heading = false;
    let mut heading_level = HeadingLevel::H1;
    let mut heading_buf = String::new();
    let mut in_code_block = false;

    for (count, event) in Parser::new_ext(body, options).enumerate() {
        if count >= MAX_MD_EVENTS {
            break;
        }
        match event {
            Event::Start(Tag::CodeBlock(_)) => in_code_block = true,
            Event::End(TagEnd::CodeBlock) => in_code_block = false,
            Event::Start(Tag::Heading { level, .. }) if !in_code_block => {
                in_heading = true;
                heading_level = level;
                heading_buf.clear();
            }
            Event::End(TagEnd::Heading(_)) if in_heading => {
                in_heading = false;
                if let Some(title) = clean_heading(&heading_buf) {
                    if primary_heading.is_none()
                        || (!primary_is_h1 && heading_level == HeadingLevel::H1)
                    {
                        primary_heading = Some(title.clone());
                        primary_is_h1 = heading_level == HeadingLevel::H1;
                    }
                    push_item(&mut symbols, &title);
                }
                heading_buf.clear();
            }
            Event::Text(content) | Event::Code(content) if in_heading && !in_code_block => {
                if heading_buf.len() < MAX_ITEM_CHARS * 2 {
                    heading_buf.push_str(&content);
                }
            }
            Event::SoftBreak | Event::HardBreak if in_heading => {
                if heading_buf.len() < MAX_ITEM_CHARS * 2 {
                    heading_buf.push(' ');
                }
            }
            Event::Start(
                Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }
                | Tag::Image {
                    link_type,
                    dest_url,
                    ..
                },
            ) if !in_code_block => {
                if requires.len() < MAX_LIST_ITEMS
                    && let Some(target) = clean_markdown_link(
                        path,
                        &dest_url,
                        matches!(link_type, LinkType::WikiLink { .. }),
                    )
                {
                    push_item(&mut requires, &target);
                }
            }
            _ => {}
        }
    }

    extend_path_tags(&mut tags, path);

    let title = fm_title.or(primary_heading);
    let purpose = match title {
        Some(ref t) if !t.eq_ignore_ascii_case(&stem) => {
            clean_purpose(&format!("Markdown doc {stem}: {t}"))
        }
        Some(ref t) => clean_purpose(&format!("Markdown doc: {t}")),
        None => clean_purpose(&format!("Markdown doc {stem}")),
    };

    Facts {
        purpose,
        symbols,
        requires,
        tags,
    }
}

fn split_frontmatter(text: &str) -> (&str, &str) {
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return ("", text);
    };
    if first.trim_end() != "---" {
        return ("", text);
    }
    let mut end = first.len();
    for (idx, line) in lines.enumerate() {
        if idx >= 128 {
            return ("", text);
        }
        if matches!(line.trim_end(), "---" | "...") {
            return (&text[first.len()..end], &text[end + line.len()..]);
        }
        end += line.len();
    }
    ("", text)
}

fn parse_frontmatter(header: &str, tags: &mut Vec<String>) -> Option<String> {
    if header.is_empty() {
        return None;
    }
    let mut title = None;
    let mut in_tags = false;
    for line in header.lines().take(128) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if in_tags && let Some(item) = trimmed.strip_prefix("- ") {
            if let Some(tag) = clean_frontmatter_tag(item) {
                push_tag(tags, &tag);
            }
            continue;
        }
        in_tags = false;
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((key, raw)) = line.split_once(':') else {
            continue;
        };
        let value = raw.trim();
        match unquote(key).to_ascii_lowercase().as_str() {
            "title" => {
                let candidate = unquote(value);
                if !matches!(candidate, "|" | ">") {
                    title = clean_heading(candidate);
                }
            }
            "tags" | "tag" => {
                in_tags = value.is_empty();
                let list = value
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(value);
                for item in list.split(',') {
                    if let Some(tag) = clean_frontmatter_tag(item) {
                        push_tag(tags, &tag);
                    }
                }
            }
            _ => {}
        }
    }
    title
}

fn clean_frontmatter_tag(raw: &str) -> Option<String> {
    let stripped = unquote(raw).trim_start_matches('#').trim();
    if stripped.is_empty()
        || stripped.chars().count() > MAX_TAG_CHARS
        || looks_sensitive(stripped)
        || !stripped
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/'))
    {
        return None;
    }
    Some(stripped.to_ascii_lowercase())
}

fn clean_heading(raw: &str) -> Option<String> {
    let collapsed = collapse_ws(raw);
    if collapsed.is_empty()
        || collapsed.chars().any(char::is_control)
        || collapsed.contains(['<', '>', '`', '{', '}', ';', '='])
        || collapsed.contains("://")
        || looks_sensitive(&collapsed)
    {
        return None;
    }
    let clamped = clamp_chars(&collapsed, MAX_ITEM_CHARS);
    (!clamped.is_empty()).then_some(clamped)
}

fn clean_markdown_link(source_path: &str, raw_dest: &str, wiki: bool) -> Option<String> {
    let dest = raw_dest.trim();
    if dest.is_empty() || dest.starts_with('#') || dest.starts_with("//") {
        return None;
    }
    let lower = dest.to_ascii_lowercase();
    if [
        "http:",
        "https:",
        "mailto:",
        "ftp:",
        "data:",
        "javascript:",
        "file:",
        "tel:",
    ]
    .iter()
    .any(|scheme| lower.starts_with(scheme))
    {
        return None;
    }
    let without_alias = if wiki {
        dest.split('|').next().unwrap_or(dest)
    } else {
        dest
    };
    let without_frag = without_alias.split(['#', '?']).next().unwrap_or("").trim();
    if without_frag.is_empty() {
        return None;
    }
    let resolved = resolve_internal_path(source_path, without_frag)?;
    (resolved.chars().count() <= MAX_ITEM_CHARS).then_some(resolved)
}

fn relevant_markdown(stem: &str) -> bool {
    !matches!(
        stem,
        "license"
            | "copying"
            | "notice"
            | "patents"
            | "changelog"
            | "changes"
            | "history"
            | "code_of_conduct"
            | "code-of-conduct"
            | "contributing"
            | "security"
            | "pull_request_template"
            | "issue_template"
            | "agents"
            | "claude"
            | "codex"
            | "gemini"
    )
}

// ------------------------------------------------------------------- media

fn describe_media(path: &str, kind: &str, bytes: &[u8]) -> Facts {
    let stem = display_stem(path);
    let ext = extension_of(path);
    let mut tags = Vec::new();
    push_tag(&mut tags, kind);

    if bytes.is_empty() || bytes.len() > MAX_INPUT_BYTES {
        extend_path_tags(&mut tags, path);
        let label = capitalize(kind);
        let status = if bytes.is_empty() {
            "empty"
        } else {
            "oversized input"
        };
        return Facts {
            purpose: clean_purpose(&format!("{label} {stem} ({status})")),
            tags,
            ..Default::default()
        };
    }

    let mut requires = Vec::new();
    let label = capitalize(kind);
    let detail = match kind {
        "image" => inspect_image(&ext, bytes, &mut tags),
        "model" => inspect_model(path, &ext, bytes, &mut tags, &mut requires),
        "place" => inspect_place(&ext, bytes, &mut tags),
        "audio" => inspect_audio(&ext, bytes, &mut tags),
        "video" => inspect_video(&ext, bytes, &mut tags),
        "font" => inspect_font(&ext, bytes, &mut tags),
        "animation" => inspect_animation(&ext, &mut tags),
        _ => None,
    };

    extend_path_tags(&mut tags, path);
    let purpose = match detail {
        Some(info) => clean_purpose(&format!("{label} {stem} ({info})")),
        None => clean_purpose(&format!("{label} {stem}")),
    };

    Facts {
        purpose,
        requires,
        tags,
        ..Default::default()
    }
}

fn inspect_image(ext: &str, bytes: &[u8], tags: &mut Vec<String>) -> Option<String> {
    let expected_image = match ext {
        "png" => Some((ImageFormat::Png, "png")),
        "jpg" | "jpeg" => Some((ImageFormat::Jpeg, "jpeg")),
        "webp" => Some((ImageFormat::WebP, "webp")),
        _ => None,
    };
    if let Some((expected, fmt_name)) = expected_image {
        let guessed = image::guess_format(bytes).ok();
        if guessed != Some(expected) {
            return Some(format!("unverified {fmt_name}"));
        }
        let mut reader = ImageReader::with_format(Cursor::new(bytes), expected);
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_IMAGE_DIM);
        limits.max_image_height = Some(MAX_IMAGE_DIM);
        limits.max_alloc = Some(MAX_IMAGE_ALLOC);
        reader.limits(limits);
        let Ok((w, h)) = reader.into_dimensions() else {
            return Some(format!("unverified {fmt_name}"));
        };
        if w == 0
            || h == 0
            || w > MAX_IMAGE_DIM
            || h > MAX_IMAGE_DIM
            || u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS
        {
            return Some(format!("unverified {fmt_name}"));
        }
        push_tag(tags, fmt_name);
        return Some(format!("{fmt_name} {w}x{h}"));
    }

    let verified = match ext {
        "gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "bmp" => bytes.starts_with(b"BM"),
        "dds" => bytes.starts_with(b"DDS "),
        "ktx2" => bytes.starts_with(b"\xABKTX 20"),
        "ktx" => bytes.starts_with(b"\xABKTX"),
        "psd" => bytes.starts_with(b"8BPS"),
        "tif" | "tiff" => bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*"),
        "exr" => bytes.starts_with(&[0x76, 0x2F, 0x31, 0x01]),
        "hdr" => bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE"),
        "svg" => std::str::from_utf8(bytes)
            .ok()
            .is_some_and(|s| s.contains("<svg")),
        "tga" => bytes.len() >= 18,
        _ => false,
    };
    if verified {
        let fmt = if ext == "tif" { "tiff" } else { ext };
        push_tag(tags, fmt);
        Some(fmt.to_owned())
    } else {
        safe_ext(ext).map(|clean| format!("unverified {clean}"))
    }
}

fn inspect_model(
    path: &str,
    ext: &str,
    bytes: &[u8],
    tags: &mut Vec<String>,
    requires: &mut Vec<String>,
) -> Option<String> {
    match ext {
        "glb" => {
            if bytes.len() >= 12 && bytes.starts_with(b"glTF") {
                let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
                push_tag(tags, "glb");
                Some(format!("glb v{version}"))
            } else {
                Some("unverified glb".into())
            }
        }
        "gltf" => {
            let Ok(val) = serde_json::from_slice::<Value>(bytes) else {
                return Some("unverified gltf".into());
            };
            let Some(obj) = val.as_object() else {
                return Some("unverified gltf".into());
            };
            if !obj.contains_key("asset") {
                return Some("unverified gltf".into());
            }
            push_tag(tags, "gltf");
            for field in ["buffers", "images"] {
                if let Some(items) = obj.get(field).and_then(Value::as_array) {
                    for item in items.iter().take(64) {
                        if requires.len() >= MAX_LIST_ITEMS {
                            break;
                        }
                        if let Some(uri) = item.get("uri").and_then(Value::as_str)
                            && let Some(dep) = clean_asset_uri(path, uri)
                        {
                            push_item(requires, &dep);
                        }
                    }
                }
            }
            Some("gltf".into())
        }
        "obj" => {
            let Ok(text) = std::str::from_utf8(bytes) else {
                return Some("unverified obj".into());
            };
            push_tag(tags, "obj");
            for line in text.lines().take(MAX_TEXT_LINES) {
                if requires.len() >= MAX_LIST_ITEMS {
                    break;
                }
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("mtllib ") {
                    for token in rest.split_whitespace().take(4) {
                        if let Some(dep) = clean_asset_uri(path, token) {
                            push_item(requires, &dep);
                        }
                    }
                }
            }
            Some("obj".into())
        }
        "mtl" => {
            let Ok(text) = std::str::from_utf8(bytes) else {
                return Some("unverified mtl".into());
            };
            push_tag(tags, "mtl");
            for line in text.lines().take(MAX_TEXT_LINES) {
                if requires.len() >= MAX_LIST_ITEMS {
                    break;
                }
                let trimmed = line.trim();
                let mut parts = trimmed.split_whitespace();
                let Some(directive) = parts.next() else {
                    continue;
                };
                if matches!(
                    directive.to_ascii_lowercase().as_str(),
                    "map_kd"
                        | "map_ka"
                        | "map_ks"
                        | "map_bump"
                        | "bump"
                        | "map_d"
                        | "norm"
                        | "map_pr"
                        | "map_pm"
                ) && let Some(token) = parts.last()
                    && let Some(dep) = clean_asset_uri(path, token)
                {
                    push_item(requires, &dep);
                }
            }
            Some("mtl".into())
        }
        "fbx" => {
            if bytes.starts_with(b"Kaydara FBX Binary")
                || std::str::from_utf8(bytes)
                    .ok()
                    .is_some_and(|s| s.contains("FBXHeaderExtension"))
            {
                push_tag(tags, "fbx");
                Some("fbx".into())
            } else {
                Some("unverified fbx".into())
            }
        }
        "rbxm" => {
            if bytes.starts_with(b"<roblox!") {
                push_tag(tags, "rbxm");
                Some("rbxm".into())
            } else {
                Some("unverified rbxm".into())
            }
        }
        "rbxmx" => {
            if bytes.starts_with(b"<roblox") && !bytes.starts_with(b"<roblox!") {
                push_tag(tags, "rbxmx");
                Some("rbxmx".into())
            } else {
                Some("unverified rbxmx".into())
            }
        }
        _ => safe_ext(ext).map(|clean| {
            push_tag(tags, clean);
            clean.to_owned()
        }),
    }
}

fn inspect_place(ext: &str, bytes: &[u8], tags: &mut Vec<String>) -> Option<String> {
    let valid = match ext {
        "rbxl" => bytes.starts_with(b"<roblox!"),
        "rbxlx" => bytes.starts_with(b"<roblox") && !bytes.starts_with(b"<roblox!"),
        _ => false,
    };
    if valid {
        push_tag(tags, ext);
        Some(ext.to_owned())
    } else {
        safe_ext(ext).map(|clean| format!("unverified {clean}"))
    }
}

fn inspect_audio(ext: &str, bytes: &[u8], tags: &mut Vec<String>) -> Option<String> {
    let valid = match ext {
        "wav" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
        "ogg" => bytes.starts_with(b"OggS"),
        "flac" => bytes.starts_with(b"fLaC"),
        "mp3" => {
            bytes.starts_with(b"ID3")
                || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
        }
        "m4a" => bytes.len() >= 8 && &bytes[4..8] == b"ftyp",
        "aac" => {
            bytes.starts_with(b"ADIF")
                || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xF0) == 0xF0)
        }
        _ => false,
    };
    if valid {
        push_tag(tags, ext);
        Some(ext.to_owned())
    } else {
        safe_ext(ext).map(|clean| format!("unverified {clean}"))
    }
}

fn inspect_video(ext: &str, bytes: &[u8], tags: &mut Vec<String>) -> Option<String> {
    let valid = match ext {
        "mp4" | "mov" => bytes.len() >= 8 && &bytes[4..8] == b"ftyp",
        "webm" | "mkv" => bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]),
        "avi" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"AVI ",
        _ => false,
    };
    if valid {
        push_tag(tags, ext);
        Some(ext.to_owned())
    } else {
        safe_ext(ext).map(|clean| format!("unverified {clean}"))
    }
}

fn inspect_font(ext: &str, bytes: &[u8], tags: &mut Vec<String>) -> Option<String> {
    let valid = match ext {
        "ttf" => bytes.starts_with(&[0x00, 0x01, 0x00, 0x00]) || bytes.starts_with(b"true"),
        "otf" => bytes.starts_with(b"OTTO"),
        "woff" => bytes.starts_with(b"wOFF"),
        "woff2" => bytes.starts_with(b"wOF2"),
        _ => false,
    };
    if valid {
        push_tag(tags, ext);
        Some(ext.to_owned())
    } else {
        safe_ext(ext).map(|clean| format!("unverified {clean}"))
    }
}

fn inspect_animation(ext: &str, tags: &mut Vec<String>) -> Option<String> {
    safe_ext(ext).map(|clean| {
        push_tag(tags, clean);
        clean.to_owned()
    })
}

fn safe_ext(ext: &str) -> Option<&str> {
    (!ext.is_empty()
        && ext.len() <= 10
        && ext
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    .then_some(ext)
}

fn clean_asset_uri(source_path: &str, uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    if trimmed.is_empty() || trimmed.contains(':') || trimmed.starts_with("//") {
        return None;
    }
    let resolved = resolve_internal_path(source_path, trimmed)?;
    (resolved.chars().count() <= MAX_ITEM_CHARS).then_some(resolved)
}

// ----------------------------------------------------------------- helpers

fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_LEN
        && !path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains('\\')
        && path.split('/').count() <= MAX_PATH_DEPTH
        && path.split('/').all(allowed_segment)
}

fn allowed_segment(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with(['.', '$'])
        || name.ends_with(['.', ' '])
        || name.contains(['\\', '/', ':', '*', '?', '<', '>', '|', '"'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or("").trim_end();
    if matches!(
        stem,
        "node_modules"
            | "target"
            | "packages"
            | "serverpackages"
            | "devpackages"
            | "vendor"
            | "dist"
            | "build"
            | "out"
            | "logs"
            | "cache"
            | "__pycache__"
            | "trash"
            | "backups"
            | "private"
            | "personal"
            | "userdata"
            | "playerdata"
            | "con"
            | "prn"
            | "aux"
            | "nul"
            | "conin$"
            | "conout$"
            | "thumbs"
            | "env"
            | "id_rsa"
            | "id_ed25519"
            | "key"
            | "keys"
            | "cookie"
            | "cookies"
    ) {
        return false;
    }
    if looks_sensitive(&lower) {
        return false;
    }
    !stem
        .strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"))
        .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
}

fn looks_sensitive(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const SENSITIVE: &[&str] = &[
        "secret",
        "password",
        "passwd",
        "credential",
        "apikey",
        "api_key",
        "api-key",
        "privatekey",
        "private_key",
        "access_token",
        "authtoken",
        "auth_token",
        "securitytoken",
        "signingkey",
        "roblosecurity",
        "bearer ",
        "ghp_",
        "sk-",
        "akia",
    ];
    SENSITIVE.iter().any(|word| lower.contains(word))
}

fn resolve_internal_path(source_path: &str, target: &str) -> Option<String> {
    if target.is_empty()
        || target.len() > MAX_PATH_LEN
        || target.starts_with(['/', '\\', '~'])
        || target.contains([':', '\0', '*', '?', '<', '>', '|', '"'])
        || target.chars().any(char::is_control)
    {
        return None;
    }
    let normalized = target.replace('\\', "/");
    let mut stack: Vec<&str> = match source_path.rsplit_once('/') {
        Some((parent, _)) => parent.split('/').collect(),
        None => Vec::new(),
    };
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                stack.pop()?;
            }
            seg => {
                if !allowed_segment(seg) {
                    return None;
                }
                stack.push(seg);
            }
        }
    }
    if stack.is_empty() || stack.len() > MAX_PATH_DEPTH {
        return None;
    }
    let joined = stack.join("/");
    (joined.len() <= MAX_PATH_LEN && !looks_sensitive(&joined)).then_some(joined)
}

fn extension_of(path: &str) -> String {
    path.rsplit('/')
        .next()
        .and_then(|file| file.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn display_stem(path: &str) -> String {
    let mut parts = path.rsplit('/');
    let file = parts.next().unwrap_or(path);
    let raw_stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let clean_stem = raw_stem
        .strip_suffix(".server")
        .or_else(|| raw_stem.strip_suffix(".client"))
        .or_else(|| raw_stem.strip_suffix(".legacy"))
        .or_else(|| raw_stem.strip_suffix(".local"))
        .or_else(|| raw_stem.strip_suffix(".plugin"))
        .or_else(|| raw_stem.strip_suffix(".spec"))
        .or_else(|| raw_stem.strip_suffix(".test"))
        .unwrap_or(raw_stem);
    if clean_stem.eq_ignore_ascii_case("init")
        && let Some(parent) = parts.next()
    {
        return clamp_chars(parent, 48);
    }
    clamp_chars(clean_stem, 48)
}

fn path_tags(path: &str, initial: &[&str]) -> Vec<String> {
    let mut tags = Vec::new();
    for t in initial {
        push_tag(&mut tags, t);
    }
    extend_path_tags(&mut tags, path);
    tags
}

fn extend_path_tags(tags: &mut Vec<String>, path: &str) {
    let Some((parent, _)) = path.rsplit_once('/') else {
        return;
    };
    for seg in parent.split('/') {
        let lower = seg.to_ascii_lowercase();
        let mapped = match lower.as_str() {
            "serverscriptservice" | "serverstorage" => "server",
            "replicatedstorage" | "replicatedfirst" => "shared",
            "startergui" => "ui",
            "starterplayer" | "starterplayerscripts" | "startercharacterscripts" => "client",
            "src" | "source" | "lib" | "scripts" | "modules" | "assets" | "files" => continue,
            _ => lower.as_str(),
        };
        if mapped
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            push_tag(tags, mapped);
        }
        if tags.len() >= MAX_LIST_ITEMS {
            break;
        }
    }
}

fn push_item(list: &mut Vec<String>, value: &str) {
    if list.len() >= MAX_LIST_ITEMS {
        return;
    }
    let clean = clamp_chars(&collapse_ws(value), MAX_ITEM_CHARS);
    if !clean.is_empty()
        && !clean.chars().any(char::is_control)
        && !list.iter().any(|existing| existing == &clean)
    {
        list.push(clean);
    }
}

fn push_tag(tags: &mut Vec<String>, raw: &str) {
    if tags.len() >= MAX_LIST_ITEMS {
        return;
    }
    let tag = raw.trim().to_ascii_lowercase();
    if !tag.is_empty()
        && tag.chars().count() <= MAX_TAG_CHARS
        && !tag.chars().any(char::is_control)
        && !looks_sensitive(&tag)
        && !tags.iter().any(|existing| existing == &tag)
    {
        tags.push(tag);
    }
}

fn clean_purpose(text: &str) -> String {
    clamp_chars(&collapse_ws(text), MAX_PURPOSE_CHARS)
}

fn collapse_ws(text: &str) -> String {
    let mut out = String::new();
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn clamp_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn unquote(value: &str) -> &str {
    let v = value.trim();
    for q in ['"', '\''] {
        if let Some(inner) = v.strip_prefix(q).and_then(|s| s.strip_suffix(q)) {
            return inner.trim();
        }
    }
    v
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(word.len());
    out.extend(first.to_uppercase());
    out.push_str(chars.as_str());
    out
}

fn finalize(facts: Facts) -> Facts {
    let mut symbols = Vec::new();
    for item in facts.symbols {
        push_item(&mut symbols, &item);
    }
    let mut requires = Vec::new();
    for item in facts.requires {
        push_item(&mut requires, &item);
    }
    let mut tags = Vec::new();
    for tag in facts.tags {
        push_tag(&mut tags, &tag);
    }
    Facts {
        purpose: clean_purpose(&facts.purpose),
        symbols,
        requires,
        tags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, RgbImage, Rgba, RgbaImage};

    fn encode_png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let img = RgbaImage::from_pixel(w, h, Rgba([36, 75, 120, 255]));
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    fn encode_jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let img = RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 8) as u8, (y * 8) as u8, 90]));
        DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
            .unwrap();
        out
    }

    fn encode_webp(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let img = RgbaImage::from_pixel(w, h, Rgba([120, 40, 200, 255]));
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::WebP)
            .unwrap();
        out
    }

    #[test]
    fn marker_accepts_valid_rojo_and_renium_projects() {
        let rojo = br#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}"#;
        assert!(marker("default.project.json", rojo));
        assert!(marker("game.project.json", rojo));

        let rojo_optional = br#"{"name":"Harbor","tree":{"$className":"DataModel","ReplicatedStorage":{"$path":{"optional":"./src/shared"}}}}"#;
        assert!(marker("default.project.json", rojo_optional));

        let rojo_jsonc = br#"// Harbor Rojo config
        {
            /* block comment */
            "name": "Harbor",
            "serveAddress": "http://127.0.0.1", // string with // kept intact
            "tree": {
                "$className": "DataModel",
                "ServerScriptService": { "$path": "src/server", },
            },
        }"#;
        assert!(marker("default.project.jsonc", rojo_jsonc));
        let mut with_bom = b"\xef\xbb\xbf".to_vec();
        with_bom.extend_from_slice(br#"// comment
        {"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src",},},}"#);
        assert!(marker("default.project.jsonc", &with_bom));

        assert!(marker("renium.project.jsonc", br#"{"schemaVersion":1}"#));
        let renium_full = br#"
        // Renium project marker
        {
            "schemaVersion": 1,
            "name": "Harbor",
            /* trailing commas + comments */
            "tree": {
                "$className": "DataModel",
                "ReplicatedStorage": { "$path": "src/shared", },
            },
        }"#;
        assert!(marker("renium.project.jsonc", renium_full));
    }

    #[test]
    fn only_a_valid_subtree_can_be_scanned_as_part_of_a_parent_game() {
        let name = "Widgets.project.json";
        let subtree = br#"{"name":"Widgets","tree":{"$className":"Folder","$path":"src"}}"#;
        assert!(fragment(name, subtree));
        assert!(!marker(name, subtree));
        let game = br#"{"name":"Park","tree":{"ServerScriptService":{"$path":"src"}}}"#;
        assert!(marker(name, game));
        assert!(!fragment(name, game));
        assert!(!fragment(name, b"{}"));
        assert!(!fragment("renium.project.jsonc", br#"{"schemaVersion":1}"#));
    }

    #[test]
    fn marker_rejects_ambiguous_escaping_and_malformed_inputs() {
        assert!(!marker(
            "default.project.json",
            br#"{"name":"Harbor","tree":{}}"#
        ));
        assert!(!marker("default.project.json", b"{}"));
        assert!(!marker(
            "default.project.json",
            br#"{"tree":{"$className":"DataModel"}}"#
        ));
        assert!(!marker(
            "default.project.json",
            br#"{"name":"App","dependencies":{}}"#
        ));
        assert!(!marker("renium.project.jsonc", b"{}"));
        assert!(!marker("renium.project.jsonc", br#"{"schemaVersion":0}"#));
        assert!(!marker(
            "renium.project.jsonc",
            br#"{"schemaVersion":1,"tree":{}}"#
        ));

        // Escaping paths in Rojo and Renium.
        let escape_rojo = br#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"../outside"}}}"#;
        assert!(!marker("default.project.json", escape_rojo));
        let escape_opt = br#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":{"optional":"src/../../outside"}}}}"#;
        assert!(!marker("default.project.json", escape_opt));
        let escape_abs = br#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"/etc/passwd"}}}"#;
        assert!(!marker("default.project.json", escape_abs));
        let escape_win = br#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"C:\\outside"}}}"#;
        assert!(!marker("default.project.json", escape_win));
        let escape_renium =
            br#"{"schemaVersion":1,"mappings":{"ServerScriptService":"../outside"}}"#;
        assert!(!marker("renium.project.jsonc", escape_renium));

        // Non-root path or non-marker filename.
        let valid = br#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}"#;
        assert!(!marker("sub/default.project.json", valid));
        assert!(!marker(".project.json", valid));
        assert!(!marker("package.json", valid));

        // Strict JSON rejects comments; JSONC rejects unclosed comments & invalid commas.
        assert!(!marker(
            "default.project.json",
            br#"// comment
            {"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}"#,
        ));
        assert!(!marker(
            "renium.project.jsonc",
            br#"/* unclosed {"schemaVersion":1}"#
        ));
        assert!(!marker(
            "renium.project.jsonc",
            br#"{"schemaVersion":1,"arr":[,]}"#
        ));
        assert!(!marker(
            "renium.project.jsonc",
            br#"{"schemaVersion":1,"arr":[1,,]}"#
        ));

        // Oversized input rejected.
        let huge = vec![b' '; MAX_INPUT_BYTES + 1];
        assert!(!marker("renium.project.jsonc", &huge));
    }

    #[test]
    fn classify_maps_canonical_kinds_and_rejects_markers_and_unsafe_paths() {
        assert_eq!(classify("src/Port/Ferry.luau"), Some("script"));
        assert_eq!(classify("src/Legacy.lua"), Some("script"));
        assert_eq!(classify("README.md"), Some("document"));
        assert_eq!(classify("docs/Harbor.markdown"), Some("document"));
        assert_eq!(classify("art/Moonstone.png"), Some("image"));
        assert_eq!(classify("art/Skybox.webp"), Some("image"));
        assert_eq!(classify("models/Boat.glb"), Some("model"));
        assert_eq!(classify("models/Prop.rbxm"), Some("model"));
        assert_eq!(classify("places/Harbor.rbxl"), Some("place"));
        assert_eq!(classify("audio/Horn.wav"), Some("audio"));
        assert_eq!(classify("video/Intro.mp4"), Some("video"));
        assert_eq!(classify("fonts/Title.ttf"), Some("font"));
        assert_eq!(classify("anim/Walk.bvh"), Some("animation"));

        // Markers, boilerplate docs, unknowns, and blocked/unsafe paths return None.
        assert_eq!(classify("default.project.json"), None);
        assert_eq!(classify("renium.project.jsonc"), None);
        assert_eq!(classify("LICENSE.md"), None);
        assert_eq!(classify("CHANGELOG.md"), None);
        assert_eq!(classify("AGENTS.md"), None);
        assert_eq!(classify("src/Unknown.bin"), None);
        assert_eq!(classify("src/Secrets.luau"), None);
        assert_eq!(classify("private/Notes.luau"), None);
        assert_eq!(classify(".hidden/Cove.luau"), None);
        assert_eq!(classify("node_modules/pkg/index.luau"), None);
        assert_eq!(classify("../outside.luau"), None);
        assert_eq!(classify("src\\Port\\Ferry.luau"), None);
    }

    #[test]
    fn describe_script_extracts_symbols_and_requires_without_leaking_canaries() {
        let src = br#"-- CommentCanary
export type Ticket = { id: number }
local RS = game:GetService("ReplicatedStorage")
local Shared = require(RS.Shared.Catalog)
local Helper = require("./Helper")
local Outside = require("../../../etc/passwd")
local Dynamic = require(script.Parent[pick()])
local Beacon = {}
function Beacon.SignalShips()
    return "StringCanary"
end
function Beacon:Reset() end
error("ExecutionCanary")
return Beacon
"#;
        let facts = describe("src/Port/Beacon.luau", "script", src);
        assert!(facts.symbols.contains(&"Beacon.SignalShips".to_owned()));
        assert!(facts.symbols.contains(&"Beacon:Reset".to_owned()));
        assert!(facts.symbols.contains(&"Ticket".to_owned()));
        assert!(
            facts
                .requires
                .contains(&"game:GetService(\"ReplicatedStorage\").Shared.Catalog".to_owned())
        );
        assert!(facts.requires.contains(&"src/Port/Helper".to_owned()));
        assert!(
            !facts
                .requires
                .iter()
                .any(|r| r.contains("passwd") || r.contains("pick"))
        );
        assert!(facts.tags.contains(&"script".to_owned()));
        assert!(facts.tags.contains(&"luau".to_owned()));
        assert!(facts.tags.contains(&"typed".to_owned()));
        assert!(facts.tags.contains(&"port".to_owned()));

        let combined = format!(
            "{} {:?} {:?} {:?}",
            facts.purpose, facts.symbols, facts.requires, facts.tags
        );
        for canary in ["CommentCanary", "StringCanary", "ExecutionCanary"] {
            assert!(!combined.contains(canary), "leaked {canary}: {combined}");
        }
        assert!(facts.purpose.chars().count() <= MAX_PURPOSE_CHARS);
        assert!(facts.symbols.len() <= MAX_LIST_ITEMS);
        assert!(facts.requires.len() <= MAX_LIST_ITEMS);
        assert!(facts.tags.len() <= MAX_LIST_ITEMS);
    }

    #[test]
    fn describe_document_extracts_headings_and_internal_links_safely() {
        let md = br#"---
title: Harbor Dispatch
tags: [ferry, architecture, secret_token]
---
# Harbor Dispatch

BodySecretCanary API_KEY=ghp_1234567890

## Boarding Rules

See [Ferry](../src/Port/Ferry.luau#L10), [[Ledger]], [Web](https://example.com), and [Escape](../../../outside.md).

```lua
local CodeCanary = "hidden"
```

## Secret API_KEY=xyz
"#;
        let facts = describe("docs/Harbor.md", "document", md);
        assert!(facts.purpose.contains("Harbor Dispatch"));
        assert!(facts.symbols.contains(&"Harbor Dispatch".to_owned()));
        assert!(facts.symbols.contains(&"Boarding Rules".to_owned()));
        assert!(facts.requires.contains(&"src/Port/Ferry.luau".to_owned()));
        assert!(facts.requires.contains(&"docs/Ledger".to_owned()));
        assert!(
            !facts
                .requires
                .iter()
                .any(|r| r.contains("example.com") || r.contains("outside"))
        );
        assert!(facts.tags.contains(&"ferry".to_owned()));
        assert!(facts.tags.contains(&"architecture".to_owned()));
        assert!(!facts.tags.iter().any(|t| t.contains("secret")));

        let combined = format!(
            "{} {:?} {:?} {:?}",
            facts.purpose, facts.symbols, facts.requires, facts.tags
        );
        for canary in ["BodySecretCanary", "CodeCanary", "ghp_", "API_KEY"] {
            assert!(!combined.contains(canary), "leaked {canary}: {combined}");
        }
    }

    #[test]
    fn describe_media_verifies_headers_and_extracts_safe_asset_dependencies() {
        let png = encode_png(16, 24);
        let f_png = describe("art/Moonstone.png", "image", &png);
        assert!(f_png.purpose.contains("png 16x24"), "{}", f_png.purpose);
        assert!(f_png.tags.contains(&"image".to_owned()));
        assert!(f_png.tags.contains(&"png".to_owned()));
        assert!(f_png.tags.contains(&"art".to_owned()));

        let jpg = encode_jpeg(32, 16);
        let f_jpg = describe("art/Sky.jpg", "image", &jpg);
        assert!(f_jpg.purpose.contains("jpeg 32x16"), "{}", f_jpg.purpose);

        let webp = encode_webp(20, 20);
        let f_webp = describe("art/Badge.webp", "image", &webp);
        assert!(f_webp.purpose.contains("webp 20x20"), "{}", f_webp.purpose);

        let fake = describe("art/Fake.png", "image", b"not a real png");
        assert!(fake.purpose.contains("unverified png"), "{}", fake.purpose);
        assert!(!fake.tags.contains(&"png".to_owned()));

        let gltf = br#"{"asset":{"version":"2.0"},"buffers":[{"uri":"mesh.bin"}],"images":[{"uri":"../tex/albedo.png"},{"uri":"../../../escape.png"},{"uri":"data:image/png;base64,AAA"}]}"#;
        let f_gltf = describe("models/ship/Hull.gltf", "model", gltf);
        assert!(f_gltf.requires.contains(&"models/ship/mesh.bin".to_owned()));
        assert!(
            f_gltf
                .requires
                .contains(&"models/tex/albedo.png".to_owned())
        );
        assert!(
            !f_gltf
                .requires
                .iter()
                .any(|r| r.contains("escape") || r.contains("data:"))
        );

        let obj = b"# CommentCanary\nmtllib hull.mtl\nmtllib ../../../bad.mtl\nv 0 0 0\n";
        let f_obj = describe("models/Hull.obj", "model", obj);
        assert!(f_obj.requires.contains(&"models/hull.mtl".to_owned()));
        assert!(!f_obj.requires.iter().any(|r| r.contains("bad.mtl")));
        assert!(!f_obj.purpose.contains("CommentCanary"));

        let rbxl = describe("places/Harbor.rbxl", "place", b"<roblox!\x89\xff\r\n\x1a\n");
        assert!(rbxl.purpose.contains("rbxl"));
        assert!(rbxl.tags.contains(&"place".to_owned()));
    }

    #[test]
    fn describe_enforces_strict_bounds_and_oversized_safety() {
        let mut many_fns = String::new();
        for i in 0..20 {
            many_fns.push_str(&format!(
                "function Api.Operation{i:02}_LongIdentifierName() end\n"
            ));
        }
        let facts = describe("src/Big.luau", "script", many_fns.as_bytes());
        assert!(facts.purpose.chars().count() <= MAX_PURPOSE_CHARS);
        assert!(facts.symbols.len() <= MAX_LIST_ITEMS);
        assert!(
            facts
                .symbols
                .iter()
                .all(|s| s.chars().count() <= MAX_ITEM_CHARS)
        );
        assert!(facts.tags.len() <= MAX_LIST_ITEMS);
        assert!(
            facts
                .tags
                .iter()
                .all(|t| t.chars().count() <= MAX_TAG_CHARS)
        );

        let huge = vec![b'a'; MAX_INPUT_BYTES + 1];
        let oversized = describe("src/Huge.luau", "script", &huge);
        assert!(oversized.symbols.is_empty());
        assert!(oversized.requires.is_empty());
        assert!(oversized.purpose.contains("oversized"));
    }
}
