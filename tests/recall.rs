use serde_json::{Value, json};
use std::process::Command;

struct Workspace(tempfile::TempDir);

impl Workspace {
    fn new() -> Self {
        let ws = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir(ws.0.path().join("game")).unwrap();
        ws.run(&["init"]);
        ws
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(self.0.path().join("game"))
            .env("BRAINDEAD_HOME", self.0.path().join("home"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn add(&self, title: &str, text: &str, scope: &str) -> String {
        self.run(&[
            "save",
            "--kind",
            "knowledge",
            "--scope",
            scope,
            "--title",
            title,
            "--text",
            text,
        ])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn search(&self, query: &str) -> Vec<Value> {
        self.run(&["search", "--query", query])["results"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn assert_no_matches(&self, query: &str) {
        for (command, section) in [("search", "results"), ("brief", "memories")] {
            let reply = self.run(&[command, "--query", query]);
            assert_eq!(reply[section], json!([]), "{command} {query} {reply}");
        }
    }
}

#[test]
fn filler_only_question_does_not_match_generic_game_words() {
    let ws = Workspace::new();
    ws.add(
        "Game camera",
        "Zooms out when players enter the arena in the game.",
        "project",
    );
    ws.assert_no_matches("What happens when players are not in the game?");
}

#[test]
fn unrelated_queries_do_not_match_network_ownership_or_pathfinding() {
    let ws = Workspace::new();
    ws.add(
        "Transfer boat assembly network ownership to the seated driver",
        "Call SetNetworkOwner when entering VehicleSeat.",
        "project",
    );
    ws.add(
        "Recompute PathfindingService route on blocked door",
        "Discard stale waypoints on Blocked.",
        "project",
    );
    for query in [
        "Equip leather boots armor stats",
        "Configure profile autosave interval",
        "Laufzeitfehler in der Konsole analysieren",
    ] {
        ws.assert_no_matches(query);
    }
}

#[test]
fn project_brief_checks_matches_beyond_the_text_preview() {
    let ws = Workspace::new();
    let query = "aurora mountain horizon";
    let brief = || ws.run(&["brief", "--query", query, "--scope", "project"]);
    let text = "Visible on clear winter nights. ".repeat(24);
    ws.add("Aurora", &text, "project");
    ws.add("Aurora mountain horizon", "Personal view.", "private");
    assert_eq!(brief()["memories"], json!([]));

    let id = ws.add("Aurora", &format!("{text}Above the horizon."), "project");
    let reply = brief();
    assert_eq!(reply["memories"].as_array().unwrap().len(), 1, "{reply}");
    assert_eq!(reply["memories"][0]["id"], id);
    assert_eq!(reply["memories"][0]["truncated"], true);
}

#[test]
fn brief_filters_weak_candidates_before_the_limit() {
    let ws = Workspace::new();
    let id = ws.add("Set up a countdown", "Use GetServerTimeNow.", "project");
    // These body-only matches rank higher in search but fail the brief's
    // independent evidence check. They used to consume all 16 slots.
    for n in 0..17 {
        ws.add(
            &format!("Preset {n}"),
            &format!("Configure alpha and beta parameters for variant {n}."),
            "project",
        );
    }
    let query = "alpha beta gamma Rundenzeit";
    assert!(!ws.search(query).iter().any(|note| note["id"] == id));
    let brief = ws.run(&["brief", "--query", query]);
    assert_eq!(brief["memories"][0]["id"], id, "{brief}");
}

#[test]
fn paraphrases_find_roblox_apis_without_shared_words() {
    let ws = Workspace::new();
    let persistence = ws.add(
        "DataStoreService retries",
        "Use UpdateAsync with bounded retries.",
        "global",
    );
    let receipts = ws.add(
        "MarketplaceService.ProcessReceipt",
        "Grant only once per PurchaseId.",
        "project",
    );
    let respawn = ws.add("CharacterAdded", "Bind again on replacement.", "project");
    ws.add("Spieler UI", "Roblox game buttons.", "project");
    for (query, expected) in [
        ("Wie kann ich den Spielstand speichern?", &persistence),
        ("How do I keep player progress?", &persistence),
        ("Kauf überprüfen", &receipts),
        ("What happens when the player dies after respawn?", &respawn),
    ] {
        let results = ws.search(query);
        assert_eq!(results.len(), 1, "{query} {results:?}");
        assert_eq!(results[0]["id"], *expected);
        assert!(results[0]["match_reasons"].to_string().contains("concept"));
    }
}

#[test]
fn exact_phrases_and_identifier_parts_beat_partial_noise() {
    let ws = Workspace::new();
    let phrase = ws.add("Round timer", "Restart between stages.", "project");
    ws.add("Timer for each round", "Use a deadline.", "project");
    let api = ws.add("HUD", "Reset ShopReceiptHandler on close.", "global");
    ws.add("Workshop build", "Rebuild GUID tables.", "project");
    let matches = ws.search("round timer");
    assert_eq!(matches[0]["id"], phrase);
    assert!(matches[0]["match_reasons"].to_string().contains("phrase"));
    for q in ["shop", "ShopReceiptHandler", "receipt handler", "UI"] {
        let matches = ws.search(q);
        assert_eq!(matches.len(), 1, "{q} {matches:?}");
        assert_eq!(matches[0]["id"], api);
    }
}

#[test]
fn compounds_inflections_and_phrases_reach_the_same_api() {
    let ws = Workspace::new();
    let tagged = ws.add(
        "CollectionService",
        "Organize interactive folders.",
        "project",
    );
    let shadow = ws.add("CastShadow", "Disable on tiny decorations.", "project");
    let budget = ws.add(
        "GetRequestBudgetForRequestType",
        "Use before a batch.",
        "project",
    );
    let collision = ws.add(
        "PhysicsService",
        "Assign CollisionGroup when a part spawns.",
        "project",
    );
    let treasure = ws.add("Loot", "Select rewards server-side.", "project");
    for (q, id) in [
        ("Markierungen", &tagged),
        ("collection service", &tagged),
        ("Schattenwurf", &shadow),
        ("Gedrosselte Anfragen", &budget),
        ("Kollisionsgruppen", &collision),
        ("Schatztruhe", &treasure),
    ] {
        let hits = ws.search(q);
        assert_eq!(
            hits.first().map(|hit| &hit["id"]),
            Some(&json!(id)),
            "{q} {hits:?}"
        );
    }
}

#[test]
fn api_name_matches_a_spaced_phrase_but_not_its_generic_suffix() {
    let ws = Workspace::new();
    let valid = ws.add("Collection service", "Connect tagged parts.", "global");
    ws.add("Server service", "Manage rounds.", "global");
    let hits = ws.search("CollectionService");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["id"], valid);
}

#[test]
fn rare_words_beat_frequent_words_and_counts_stay_in_scope() {
    let ws = Workspace::new();
    let rare = ws.add("Citrine", "A mineral.", "project");
    for label in ["East", "West", "North", "South"] {
        ws.add("Town", label, "project");
    }
    let first = ws.search("town citrine");
    assert_eq!(first[0]["id"], rare);
    ws.add("Citrine", "Unique personal clue.", "private");
    let after = ws.run(&["search", "--query", "town citrine", "--scope", "project"]);
    assert_eq!(after["results"][0]["score"], first[0]["score"]);
}

#[test]
fn cooccurrences_require_repeated_evidence_within_one_scope() {
    let ws = Workspace::new();
    ws.add("Aether Sunstone", "First altar", "project");
    let nearby = ws.add("Sunstone shrine", "Second altar", "project");
    ws.add("Fishing derby", "Lake", "project");
    ws.add("Aether Sunstone", "Personal note", "private");
    assert_eq!(ws.search("aether").len(), 2);
    ws.add("Sunstone Aether quest", "Unlock a spell", "project");
    let results = ws.run(&["search", "--query", "aether", "--scope", "project"]);
    assert_eq!(results["total"], 3, "{results}");
    let related = &results["results"][2];
    assert_eq!(related["id"], nearby);
    assert!(
        related["match_reasons"]
            .to_string()
            .contains("often paired: sunstone")
    );
    assert_eq!(
        ws.run(&["search", "--query", "aether", "--scope", "global"])["total"],
        0
    );
}

#[test]
fn feedback_breaks_ties_but_cannot_create_a_match_or_outweigh_a_phrase() {
    let ws = Workspace::new();
    let id = ws.add("Compass", "Route one.", "project");
    let other = ws.add("Compass", "Route two.", "project");
    let exact = ws.add("Compass heading", "Route three.", "project");
    let vote = |value| ws.run(&["feedback", "--id", &id, "--vote", value]);
    vote("helpful");
    assert_eq!(ws.search("compass")[0]["id"], id);
    for _ in 0..3 {
        vote("helpful");
    }
    assert!(
        ws.search("compass")[0]["match_reasons"]
            .to_string()
            .contains("feedback: +12")
    );
    assert_eq!(ws.search("compass heading")[0]["id"], exact);
    assert!(ws.search("octopus").is_empty());
    vote("reset");
    vote("unhelpful");
    let ranked = ws.search("compass");
    assert_eq!(ranked.last().unwrap()["id"], id);
    assert!(ranked.iter().any(|entry| entry["id"] == other));
}

#[test]
fn context_follows_one_outgoing_link_without_expanding_search() {
    let ws = Workspace::new();
    let source = ws.add("Orchard", "Check apple growth.", "project");
    let target = ws.add("Seasons", "Spring unlocks trees.", "project");
    let next = ws.add("Calendar", "Measure a day by server time.", "project");
    ws.add("Doors", "Open after midnight.", "project");
    ws.run(&["link", "--id", &source, "--other", &target]);
    ws.run(&["link", "--id", &target, "--other", &next]);
    assert_eq!(ws.search("orchard").len(), 1);
    let context = ws.run(&["context", "--query", "orchard", "--limit", "2"]);
    assert_eq!(context["results"][0]["id"], source);
    assert_eq!(context["results"][1]["id"], target);
    assert_eq!(
        context["results"][1]["match_reasons"][0],
        format!("linked from {source}")
    );
    let context = ws.run(&["context", "--query", "orchard", "--scope", "private"]);
    assert_eq!(context["total"], 0);
}

#[test]
fn german_verb_forms_and_nested_compounds_reach_the_same_api() {
    let ws = Workspace::new();
    let persistence = ws.add("DataStoreService", "Wrap UpdateAsync in pcall.", "project");
    let teleport = ws.add("TeleportService", "Handle TeleportInitFailed.", "project");
    let collision = ws.add("PhysicsService", "Register a CollisionGroup.", "project");
    let respawn = ws.add("CharacterAdded", "Rebind after LoadCharacter.", "project");
    ws.add("Spieler Menü", "Roblox Knöpfe.", "project");
    for (query, expected) in [
        ("Wann speichert der Server?", &persistence),
        ("Speicherfehler", &persistence),
        ("Warum teleportiert mich das Spiel nicht?", &teleport),
        ("Spielerkollisionsgruppen", &collision),
        ("Wiederbelebungen", &respawn),
    ] {
        let hits = ws.search(query);
        assert_eq!(hits.len(), 1, "{query} {hits:?}");
        assert_eq!(hits[0]["id"], *expected, "{query}");
        assert!(hits[0]["match_reasons"].to_string().contains("concept"));
    }
}

#[test]
fn english_inflections_find_paraphrased_apis() {
    let ws = Workspace::new();
    let receipts = ws.add(
        "MarketplaceService.ProcessReceipt",
        "Return PurchaseGranted once.",
        "project",
    );
    let profiler = ws.add("MicroProfiler", "Find frame spikes.", "project");
    let retries = ws.add("Backoff", "Bounded retries.", "project");
    let close = ws.add("BindToClose", "Flush sessions.", "project");
    ws.add("PlayerAdded", "Load data on join.", "project");
    for (query, expected) in [
        ("Why is purchasing broken?", &receipts),
        ("The game keeps lagging", &profiler),
        ("retried", &retries),
        ("players quitting", &close),
    ] {
        let hits = ws.search(query);
        assert_eq!(hits.len(), 1, "{query} {hits:?}");
        assert_eq!(hits[0]["id"], *expected, "{query}");
    }
    // A word that merely ends like a verb form must not borrow its concept.
    assert!(ws.search("weld joint").is_empty());
}

#[test]
fn ambiguous_german_forms_do_not_widen_matches() {
    let ws = Workspace::new();
    let shop = ws.add("Shop", "Sell swords in the storefront.", "project");
    let preload = ws.add("ContentProvider", "Call PreloadAsync early.", "project");
    let receipts = ws.add("ProcessReceipt", "Grant once per PurchaseId.", "project");
    let hits = ws.search("Die Ladezeit ist zu lang");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["id"], preload);
    // "geladen" means loaded, not the shop noun "Laden".
    assert!(
        !ws.search("Daten werden geladen")
            .iter()
            .any(|h| h["id"] == shop)
    );
    for query in ["Doppelkäufe", "Kaufvorgang"] {
        let hits = ws.search(query);
        assert_eq!(
            hits.first().map(|h| &h["id"]),
            Some(&json!(receipts)),
            "{query}"
        );
        assert!(!hits.iter().any(|h| h["id"] == shop), "{query} {hits:?}");
    }
}

#[test]
fn ambiguous_words_count_less_than_a_precise_one() {
    let ws = Workspace::new();
    // "ownership" may mean a session lock or a network owner, "lock" only the first.
    let session = ws.add("Session locking", "Claim the profile first.", "project");
    let network = ws.add("SetNetworkOwner", "Give the cart to the driver.", "project");
    let hits = ws.search("lock ownership");
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0]["id"], session);
    assert_eq!(hits[1]["id"], network);
    assert!(hits[0]["score"].as_i64() > hits[1]["score"].as_i64());
}

#[test]
fn notes_covering_distinct_parts_of_a_question_rank_first() {
    let ws = Workspace::new();
    let both = ws.add(
        "CharacterAdded",
        "Grant the prize once per spawn.",
        "project",
    );
    let single = ws.add("Rewards", "Daily bonus table.", "project");
    ws.add("Spieler UI", "Roblox Knöpfe.", "project");
    let hits = ws.search("Doppelte Belohnung nach dem Wiedereinstieg");
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0]["id"], both);
    assert_eq!(hits[1]["id"], single);
    let reasons = hits[0]["match_reasons"].to_string();
    assert!(reasons.contains("covers 2 of 3 query parts"), "{reasons}");
    assert!(!hits[1]["match_reasons"].to_string().contains("covers"));
    // Two words with one meaning are one part, not two.
    let hits = ws.search("dies respawn");
    assert_eq!(hits[0]["id"], both);
    assert!(!hits[0]["match_reasons"].to_string().contains("covers"));
}
