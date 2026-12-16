//! Agent workflow for confirmed decisions.
//!
//! `review` lists notes of the current game whose linked source no longer
//! verifies, metadata only. `record` stores exactly one decision per call that
//! the agent confirmed with the user. New decisions stay private to this game.
//! A fingerprint is only refreshed when the agent explicitly passes the
//! reviewed path together with the current revision; a changed file alone
//! never counts as a confirmation.

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Component, Path};

use crate::Args;
use crate::store::{Entry, RevisionConflict, Store, scope_of};

/// Scopes that belong to this game. Global notes never link to files.
const LOCAL_SCOPES: [&str; 2] = ["project", "private"];
const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 200;
const SPEAKERS: [&str; 9] = [
    "user",
    "assistant",
    "human",
    "system",
    "claude",
    "ai",
    "agent",
    "bot",
    "nutzer",
];
const SECRET_NEEDLES: [&str; 16] = [
    "private key-----",
    "roblosecurity",
    "authorization: bearer",
    "github_pat_",
    "ghp_",
    "xoxb-",
    "aws_secret_access_key",
    "api_key=",
    "api_key:",
    "apikey=",
    "password=",
    "password:",
    "secret_key=",
    "access_token=",
    "client_secret",
    "auth_token=",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmed {
    confirmed: bool,
    title: Option<String>,
    text: Option<String>,
    path: Option<String>,
    id: Option<String>,
    revision: Option<String>,
}

/// List notes of this game whose linked source is stale, missing or cannot be
/// verified. With no paths this is an overview. Otherwise check only the
/// selected sources, before ranking or paging, so unrelated work cannot block.
pub(crate) fn review(store: &Store, paths: &[String], limit: usize) -> Result<Value> {
    ensure!(
        store.ready(),
        "Run braindead init before reviewing decisions"
    );
    let changed = paths
        .iter()
        .map(|p| {
            let p = p.strip_prefix("./").unwrap_or(p);
            ensure!(super::changes::relative(p), "Use a project-relative path");
            Ok(p)
        })
        .collect::<Result<HashSet<_>>>()?;
    let limit = if limit == 0 {
        DEFAULT_LIMIT
    } else {
        limit.min(MAX_LIMIT)
    };
    let mut skipped = false;
    let mut playtests = 0usize;
    let mut found = Vec::new();
    for scope in LOCAL_SCOPES {
        let (entries, warnings) = store.all(Some(scope))?;
        // Unreadable entries may hide stale sources. Dangling links do not.
        skipped |= warnings.iter().any(|w| w.starts_with("Skipped"));
        for e in entries {
            if scope == "private" && e.kind == "playtest" {
                playtests += 1;
            }
            if !changed.is_empty() && !e.path.as_deref().is_some_and(|p| changed.contains(p)) {
                continue;
            }
            let Some(status) = source_status(store, &e) else {
                continue;
            };
            let rank = e.kind != "decision";
            found.push((rank, e, status));
        }
    }
    found.sort_by_cached_key(|(rank, e, _)| {
        (*rank, std::cmp::Reverse(e.updated_at()), e.id.clone())
    });
    let total = found.len();
    let items = found
        .iter()
        .take(limit)
        .map(|(_, e, status)| {
            json!({
                "id": e.id,
                "kind": e.kind,
                "scope": e.scope,
                "path": e.path,
                "status": status,
                "revision": e.updated,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "total": total,
        "incomplete": skipped,
        "playtests": playtests,
        "partial": skipped || items.len() < total,
        "items": items,
    }))
}

/// Record one decision the user confirmed. Without `id` this creates a private
/// decision or returns an identical existing one. With `id` and `revision` it
/// updates or revalidates that decision in place.
pub(crate) fn record(store: &Store, input: &Value) -> Result<Value> {
    let input = Confirmed::deserialize(input)
        .context("Expected {confirmed, title?, text?, path?, id?, revision?} for one decision")?;
    ensure!(
        input.confirmed,
        "Record only a decision the user confirmed and pass confirmed: true"
    );
    ensure!(
        store.ready(),
        "Run braindead init before recording decisions"
    );
    let title = checked(input.title.as_deref(), "title")?;
    let text = checked(input.text.as_deref(), "text")?;
    let path = input.path.as_deref().map(normalize_path).transpose()?;
    let revision = input.revision.as_deref();
    match input.id.as_deref() {
        Some(id) => revise(store, id, title, text, path, revision),
        None => create(store, title, text, path, revision),
    }
}

fn create(
    store: &Store,
    title: Option<&str>,
    text: Option<&str>,
    path: Option<String>,
    revision: Option<&str>,
) -> Result<Value> {
    ensure!(
        revision.is_none(),
        "A revision needs the id of the decision it belongs to"
    );
    let (Some(title), Some(text)) = (title, text) else {
        bail!("A new decision needs a title and a text");
    };
    if let Some(existing) = find_title(store, title, None)? {
        if existing.text == text && existing.path == path {
            return Ok(summary(&existing, "existing"));
        }
        bail!(
            "Decision \"{}\" already exists as {} at revision {} with different content. \
             Review it with the user and pass its id and revision to change it.",
            existing.title,
            existing.id,
            existing.updated
        );
    }
    let saved = store.write(
        &Args {
            kind: Some("decision".into()),
            scope: Some("private".into()),
            title: Some(title.to_owned()),
            text: Some(text.to_owned()),
            path,
            ..Default::default()
        },
        false,
    )?;
    let status = if saved["duplicate"] == true {
        "existing"
    } else {
        "created"
    };
    Ok(summary_of(&saved, status))
}

fn revise(
    store: &Store,
    id: &str,
    title: Option<&str>,
    text: Option<&str>,
    path: Option<String>,
    revision: Option<&str>,
) -> Result<Value> {
    ensure!(
        scope_of(id)? != "global",
        "Only decisions of this game can be recorded here"
    );
    let revision = revision.context("Pass the revision you reviewed together with the id")?;
    ensure!(
        title.is_some() || text.is_some() || path.is_some(),
        "Pass the reviewed path, a title or a text"
    );
    let current = store.read(id)?;
    ensure!(current.kind == "decision", "Memory {id} is not a decision");
    let same_title = title.is_none_or(|t| t == current.title);
    let same_text = text.is_none_or(|t| t == current.text);
    let same_path = path
        .as_ref()
        .is_none_or(|p| current.path.as_ref() == Some(p));
    let verified = path.is_none() || current.status(&store.root) == "unchanged";
    // A repeated call after success changes nothing, even with an old revision.
    if same_title && same_text && same_path && verified {
        return Ok(summary(&current, "current"));
    }
    ensure!(revision == current.updated, RevisionConflict);
    if let Some(t) = title
        && !t.eq_ignore_ascii_case(&current.title)
        && let Some(other) = find_title(store, t, Some(id))?
    {
        bail!(
            "Decision \"{}\" already exists as {}. Reconcile both before renaming.",
            other.title,
            other.id
        );
    }
    let saved = store.write(
        &Args {
            id: Some(id.to_owned()),
            expected_updated: Some(revision.to_owned()),
            title: title.map(str::to_owned),
            text: text.map(str::to_owned),
            path,
            ..Default::default()
        },
        true,
    )?;
    let status = if same_title && same_text {
        "revalidated"
    } else {
        "updated"
    };
    Ok(summary_of(&saved, status))
}

/// Find a decision of this game with the same title, ignoring case.
fn find_title(store: &Store, title: &str, except: Option<&str>) -> Result<Option<Entry>> {
    let wanted = title.to_lowercase();
    for scope in LOCAL_SCOPES {
        let (entries, _) = store.all(Some(scope))?;
        if let Some(e) = entries.into_iter().find(|e| {
            e.kind == "decision"
                && except.is_none_or(|id| id != e.id)
                && e.title.to_lowercase() == wanted
        }) {
            return Ok(Some(e));
        }
    }
    Ok(None)
}

fn source_status(store: &Store, e: &Entry) -> Option<&'static str> {
    let path = e.path.as_deref()?;
    match e.status(&store.root) {
        "changed" => Some("stale"),
        "unavailable" => Some(match std::fs::symlink_metadata(store.root.join(path)) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => "missing",
            _ => "unverifiable",
        }),
        _ => None,
    }
}

fn normalize_path(raw: &str) -> Result<String> {
    let path = raw.trim().replace('\\', "/");
    let path = path.strip_prefix("./").map(str::to_owned).unwrap_or(path);
    ensure!(
        !path.is_empty()
            && path.chars().count() <= 512
            && !path.contains(':')
            && !path.chars().any(char::is_control)
            && path.split('/').all(|c| !matches!(c, "" | "." | "..")
                && !c.eq_ignore_ascii_case(".git")
                && !c.eq_ignore_ascii_case(".braindead"))
            && Path::new(&path)
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "Use a project-relative file path without '..'"
    );
    Ok(path)
}

fn checked<'a>(value: Option<&'a str>, name: &str) -> Result<Option<&'a str>> {
    let Some(value) = value.map(str::trim) else {
        return Ok(None);
    };
    ensure!(!value.is_empty(), "The {name} must not be empty");
    ensure!(
        !looks_like_transcript(value),
        "Summarize the decision in your own words. Do not store a chat transcript."
    );
    ensure!(
        !looks_secret(value),
        "Remove secrets or credentials from the {name}"
    );
    Ok(Some(value))
}

fn looks_like_transcript(text: &str) -> bool {
    text.lines()
        .filter(|line| {
            let line = line.trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '>' | '*' | '#' | '-' | '[')
            });
            line.split_once(':').is_some_and(|(who, _)| {
                let who = who.trim_end_matches(['*', ']']).trim().to_lowercase();
                SPEAKERS.contains(&who.as_str())
            })
        })
        .count()
        >= 2
}

fn looks_secret(text: &str) -> bool {
    let lower = text.to_lowercase();
    SECRET_NEEDLES.iter().any(|needle| lower.contains(needle))
}

fn summary(e: &Entry, status: &str) -> Value {
    json!({"id": e.id, "status": status, "scope": e.scope, "revision": e.updated})
}

fn summary_of(view: &Value, status: &str) -> Value {
    json!({
        "id": view["id"],
        "status": status,
        "scope": view["scope"],
        "revision": view["updated"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    struct Game {
        store: Store,
        _dir: TempDir,
        _home: TempDir,
    }

    fn game() -> Game {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path(), true, Some(home.path().to_owned())).unwrap();
        Game {
            store,
            _dir: dir,
            _home: home,
        }
    }

    fn put(g: &Game, rel: &str, body: &str) {
        let path = g.store.root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    fn decide(g: &Game, title: &str, path: &str) -> Value {
        record(
            &g.store,
            &json!({"confirmed": true, "title": title, "text": format!("{title}."), "path": path}),
        )
        .unwrap()
    }

    fn note(g: &Game, kind: &str, scope: &str, title: &str, path: Option<&str>) -> String {
        let v = g
            .store
            .write(
                &Args {
                    kind: Some(kind.into()),
                    scope: Some(scope.into()),
                    title: Some(title.into()),
                    text: Some(format!("{title}.")),
                    path: path.map(str::to_owned),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        v["id"].as_str().unwrap().to_owned()
    }

    fn revision(g: &Game, id: &str) -> String {
        g.store.read(id).unwrap().updated
    }

    #[test]
    fn record_creates_one_private_decision() {
        let g = game();
        put(&g, "src/door.luau", "return 1\n");
        let input = json!({
            "confirmed": true,
            "title": "Doors open on the server",
            "text": "The server owns door state.",
            "path": "src\\door.luau",
        });
        let first = record(&g.store, &input).unwrap();
        assert_eq!(first["status"], "created");
        assert_eq!(first["scope"], "private");
        assert!(first["id"].as_str().unwrap().starts_with("l-"));
        assert_eq!(first.as_object().unwrap().len(), 4);

        let again = record(&g.store, &input).unwrap();
        assert_eq!(again["status"], "existing");
        assert_eq!(again["id"], first["id"]);
        assert_eq!(again["revision"], first["revision"]);
        assert_eq!(g.store.all(Some("private")).unwrap().0.len(), 1);
        assert!(g.store.all(Some("project")).unwrap().0.is_empty());
        assert!(g.store.all(Some("global")).unwrap().0.is_empty());
    }

    #[test]
    fn record_refuses_unconfirmed_widened_or_conflicting_input() {
        let g = game();
        let base = json!({"title": "Use one shop", "text": "One shop service."});
        assert!(record(&g.store, &base).is_err());
        let mut unconfirmed = base.clone();
        unconfirmed["confirmed"] = json!(false);
        assert!(record(&g.store, &unconfirmed).is_err());
        for (field, value) in [("scope", "global"), ("kind", "rule"), ("tags", "x")] {
            let mut widened = base.clone();
            widened["confirmed"] = json!(true);
            widened[field] = json!(value);
            assert!(record(&g.store, &widened).is_err(), "{field} accepted");
        }

        let created = record(
            &g.store,
            &json!({"confirmed": true, "title": "Use one shop", "text": "One shop service."}),
        )
        .unwrap();
        let err = record(
            &g.store,
            &json!({"confirmed": true, "title": "use ONE shop", "text": "Two shops."}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        assert!(err.to_string().contains(created["id"].as_str().unwrap()));
        assert!(
            record(
                &g.store,
                &json!({"confirmed": true, "title": "Other", "text": "x", "revision": "r"}),
            )
            .is_err()
        );
        assert!(record(&g.store, &json!({"confirmed": true, "title": "Only"})).is_err());
        let (entries, _) = g.store.all(Some("private")).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, "One shop service.");
    }

    #[test]
    fn record_rejects_transcripts_secrets_and_unsafe_paths() {
        let g = game();
        put(&g, "src/a.luau", "return 1\n");
        let try_text = |text: &str| {
            record(
                &g.store,
                &json!({"confirmed": true, "title": "T", "text": text}),
            )
        };
        assert!(try_text("User: should we?\nAssistant: yes, we should.").is_err());
        assert!(try_text("**User:** pool it\n**Claude:** done").is_err());
        assert!(try_text("Store api_key=abc in config").is_err());
        assert!(try_text("Note: pooling wins.\nReason: fewer allocations.").is_ok());
        for path in [
            "../a.luau",
            "C:/a.luau",
            ".git/config",
            "",
            "src/missing.luau",
        ] {
            let input = json!({"confirmed": true, "title": path, "text": "x", "path": path});
            assert!(record(&g.store, &input).is_err(), "{path} accepted");
        }
    }

    #[test]
    fn review_prioritizes_changed_decisions_and_limits_output() {
        let g = game();
        for name in ["a", "b", "c", "d", "e"] {
            put(&g, &format!("src/{name}.luau"), "return 1\n");
        }
        let a = decide(&g, "A rule", "src/a.luau")["id"].clone();
        let b = decide(&g, "B rule", "src/b.luau")["id"].clone();
        let gone = decide(&g, "D rule", "src/d.luau")["id"].clone();
        decide(&g, "E rule", "src/e.luau");
        let fix = note(&g, "fix", "project", "C fix", Some("src/c.luau"));
        note(&g, "knowledge", "global", "Global idea", None);
        for name in ["a", "b", "c"] {
            put(&g, &format!("src/{name}.luau"), "return 2\n");
        }
        std::fs::remove_file(g.store.root.join("src/d.luau")).unwrap();

        let focused = review(&g.store, &["./src/b.luau".into()], 0).unwrap();
        assert_eq!(focused["total"], 1);
        assert_eq!(focused["items"][0]["id"], b);
        let mut paths = (0..300)
            .map(|i| format!("src/unused{i}.luau"))
            .collect::<Vec<_>>();
        paths.push("src/e.luau".into());
        assert_eq!(review(&g.store, &paths, 0).unwrap()["total"], 0);
        let out = review(&g.store, &[], 0).unwrap();
        assert_eq!(out["total"], 4);
        assert_eq!(out["partial"], false);
        let items = out["items"].as_array().unwrap();
        assert_eq!(focused["items"][0]["status"], "stale");
        assert_eq!(items[3]["id"], fix.as_str());
        assert_eq!(items[3]["scope"], "project");
        let rest: Vec<_> = items[..3].iter().map(|i| i["id"].clone()).collect();
        assert!(rest.contains(&a) && rest.contains(&gone));
        let missing = items.iter().find(|i| i["id"] == gone).unwrap();
        assert_eq!(missing["status"], "missing");
        for item in items {
            let keys: Vec<_> = item.as_object().unwrap().keys().cloned().collect();
            assert_eq!(keys.len(), 6, "{keys:?}");
            assert!(item.get("text").is_none() && item.get("title").is_none());
            assert_ne!(item["scope"], "global");
        }

        let short = review(&g.store, &[], 2).unwrap();
        assert_eq!(short["total"], 4);
        assert_eq!(short["items"].as_array().unwrap().len(), 2);
        assert_eq!(short["partial"], true);
        assert!(review(&g.store, &["../x.luau".into()], 5).is_err());
    }

    #[test]
    fn revalidation_needs_explicit_path_and_current_revision() {
        let g = game();
        put(&g, "src/a.luau", "return 1\n");
        let id = decide(&g, "Pool bullets", "src/a.luau")["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let old = revision(&g, &id);
        put(&g, "src/a.luau", "return 2\n");

        // A text update leaves the fingerprint alone.
        let updated = record(
            &g.store,
            &json!({"confirmed": true, "id": id, "revision": old, "text": "Pool all bullets."}),
        )
        .unwrap();
        assert_eq!(updated["status"], "updated");
        assert_eq!(review(&g.store, &[], 0).unwrap()["total"], 1);

        let stale = record(
            &g.store,
            &json!({"confirmed": true, "id": id, "revision": old, "path": "src/a.luau"}),
        )
        .unwrap_err();
        assert!(
            stale.downcast_ref::<RevisionConflict>().is_some(),
            "{stale}"
        );
        assert!(
            record(
                &g.store,
                &json!({"confirmed": true, "id": id, "revision": old})
            )
            .is_err()
        );
        assert!(
            record(
                &g.store,
                &json!({"confirmed": true, "id": id, "path": "src/a.luau"})
            )
            .is_err()
        );

        let current = revision(&g, &id);
        let input = json!({"confirmed": true, "id": id, "revision": current, "path": "src/a.luau"});
        let done = record(&g.store, &input).unwrap();
        assert_eq!(done["status"], "revalidated");
        assert_eq!(done["scope"], "private");
        assert_eq!(review(&g.store, &[], 0).unwrap()["total"], 0);

        let repeated = record(&g.store, &input).unwrap();
        assert_eq!(repeated["status"], "current");
        assert_eq!(repeated["revision"], done["revision"]);
        assert_eq!(g.store.all(Some("private")).unwrap().0.len(), 1);
    }

    #[test]
    fn revalidation_keeps_scope_and_links_and_refuses_other_notes() {
        let g = game();
        put(&g, "src/a.luau", "return 1\n");
        let shared = note(&g, "decision", "project", "Shared rule", Some("src/a.luau"));
        let other = note(&g, "task", "project", "Follow up", None);
        g.store.link(&shared, &other, false).unwrap();
        put(&g, "src/a.luau", "return 2\n");

        let out = record(
            &g.store,
            &json!({
                "confirmed": true,
                "id": shared,
                "revision": revision(&g, &shared),
                "path": "src/a.luau",
            }),
        )
        .unwrap();
        assert_eq!(out["scope"], "project");
        assert_eq!(out["id"], shared.as_str());
        let entry = g.store.read(&shared).unwrap();
        assert_eq!(entry.links, vec![other.clone()]);
        assert_eq!(entry.text, "Shared rule.");

        let global = note(&g, "knowledge", "global", "Global idea", None);
        let task = note(&g, "task", "private", "Local task", None);
        for id in [&global, &task, &other] {
            let input =
                json!({"confirmed": true, "id": id, "revision": revision(&g, id), "text": "x"});
            assert!(record(&g.store, &input).is_err(), "{id} accepted");
        }

        let mine = record(
            &g.store,
            &json!({"confirmed": true, "title": "Private rule", "text": "Mine."}),
        )
        .unwrap();
        let id = mine["id"].as_str().unwrap();
        let rename = json!({
            "confirmed": true,
            "id": id,
            "revision": revision(&g, id),
            "title": "shared RULE",
        });
        let err = record(&g.store, &rename).unwrap_err();
        assert!(err.to_string().contains(&shared), "{err}");
        assert_eq!(g.store.read(id).unwrap().title, "Private rule");
    }
}
