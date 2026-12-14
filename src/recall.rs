use crate::{
    Args,
    store::{Entry, Store},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

// One concept per line. An API can contribute both a broad category and a
// specific signal, such as persistence plus a request budget.
const VOCABULARY: &str = "
persistence persist persistenz datastore datastores datastoreservice getdatastore updateasync setasync getasync profilestore profileservice save saving saved progress saves spielstand spielstände fortschritt spielerfortschritt spielerdaten speichern gespeichert speicherung datenverlust
throttle throttled throttling budget budgets requestbudget getrequestbudgetforrequesttype datastorerequesttype ratelimit queued queue quota drosseln drosselung gedrosselt anfragelimit kontingent warteschlange
retry retries retrying backoff transient wiederholen wiederholung versuch erneut
sessionlock lock locking ownership profileservice profilestore loadprofileasync sitzung sperren sperre
leaderboard leaderboards ranking ranks highscore ordereddatastore getordereddatastore getsortedasync rangliste bestenliste punktestand platzierung
respawn respawning respawns characteradded characterremoving loadcharacter loadcharacterasync spawnlocation died dies death sterben stirbt tod wiederbeleben wiedereinstieg wiedererscheinen
joining joined joins join playeradded beitreten beitritt spielbeitritt
leaving left leave disconnect disconnects disconnected disconnecting playerremoving bindtoclose verlassen verlässt getrennt trennen verbindungsabbruch
purchase purchases buying buy bought payment checkout receipt receipts processreceipt purchasegranted developerproduct devproduct promptproductpurchase marketplace marketplaceservice robux kauf kaufen gekauft käufe bezahlung kaufbeleg transaktion
receipt receipts processreceipt purchaseid purchasegranted notprocessedyet developerproduct devproduct beleg kaufbeleg quittung
shop storefront merchant laden geschäft handelsplatz
duplicates duplicate duplication dupe dupes duplicating double twice doppelt doppelte zweimal duplikate idempotent idempotency mehrfach
gamepass gamepasses userownsgamepassasync promptgamepasspurchase spielpass
currency economy coins coin cash money gold gems geld münzen münze währung wirtschaft leaderstats
reward rewards grant granting payout prize bonus belohnung gewinn auszahlen gutschrift
loot treasure chest chests drops rarity lootbox schatz truhe beute seltenheit
inventory items backpack tool tools inventar rucksack gegenstände werkzeuge
trade trades trading exchange handeln handel tauschen tausch
remotes rpc networking remote remoteevent remotefunction fireserver fireclient fireallclients onserverevent onclientevent invokeserver invokeclient onserverinvoke onclientinvoke netzwerk fernaufruf
requestreply invoker invokeserver invokeclient onserverinvoke onclientinvoke remotefunction response reply antwort rückruf
validation validate sanitize sanitization forged malicious spoof spoofed untrusted authoritative autorisierung validieren validierung prüfen überprüfen gefälscht fälschen
security exploit exploits exploiter exploiters cheating cheats cheat cheater anticheat abuse manipulation manipulate manipulating hacking hacker tamper betrug betrügen manipulieren schummeln missbrauch
cooldown cooldowns debounce debouncing ratelimit spam spamming abklingzeit wartezeit
performance fps framerate framedrop lag laggy stutter stuttering framezeit bildrate einbruch ruckeln ruckelt langsam leistung optimierung optimize optimization profiler microprofiler
lighting lightingservice light lights beleuchtung licht brightness atmosphere helligkeit
shadows shadow castshadow globalshadows shadowmap schatten schattenwurf
rendering render renderstepped bindtorenderstep prerender quality graphics grafik darstellen zeichnen
preload preloading preloaded preloadasync contentprovider loading assets asset vorladen vorgeladen ladebildschirm
camera currentcamera cameratype camerasubject fieldofview viewport kamera sichtfeld
memory leaks leak connections cleanup disconnecting rbxscriptconnection destroy janitor maid speicherleck speicherverbrauch aufräumen
ui gui hud interface screengui playergui startergui billboardgui textlabel uilistlayout uiscale benutzeroberfläche oberfläche anzeige
layout position anchorpoint uilistlayout uigridlayout alignment automaticsize scrollingframe padding ausrichtung anordnung abstand
scaling scale sizes resizing resolution uiscale udim2 aspectratio uiaspectratioconstraint uisizeconstraint auflösung skalieren skalierung größe seitenverhältnis
buttons button textbutton imagebutton mousebutton1click activated click clicks clicking geklickt klicken schaltfläche knopf
input controls touch userinputservice contextactionservice keyboard keycode gamepad tastatur steuerung eingabe
mobile phone phones tablet smartphone touch touchenabled handy mobil berührung
pathfinding pathfindingservice computepathasync createpath computeasync waypoint waypoints getwaypoints pathwaypointaction movetofinished moveto navigation navigate routing route routefinding obstacles obstacle blocked stuck wege weg wegfindung laufen hindernis feststecken steckenbleiben
stairs stair steps step stairway climbing climb jump jumping agentcanjump agentcanclimb waypointspacing pathwaypointaction treppe stufe klettern springen sprung
movement move moving walking walks walk running humanoid humanoidrootpart walkspeed movedirection bewegung bewegen bewegen laufen gehen
speed walkspeed speedhack speeds velocity assemblylinearvelocity geschwindigkeit tempo schnell
collision collisions collisiongroup cancollide physicsservice collisiongroupsetcollidable registercollisiongroup collide colliding clipping noclip overlap wall walls wand wände kollision kollisionen kollidieren zusammenstoß
physics physicsservice mass assemblymass vectorforce linearvelocity constraints anchored constraint physik kraft masse verankern
ownership networkownership setnetworkowner getnetworkowner setnetworkownershipauto vehicle vehicles vehicleseat netzwerkbesitz besitzer fahrzeug
tags tag tagged tagging gettagged addtag removetag hastag collectionservice getinstanceaddedsignal getinstanceremovedsignal markierung markieren markiert kennzeichnen
interaction interact interacting trigger triggered proximityprompt proximitypromptservice clickdetector interaktion interagieren auslösen annäherung
door doors gate gates unlock opening open schalter tür türen tor öffnen entriegeln
events event signals signal connect connected disconnect fire bindableevent rbxscriptconnection onserverevent onclientevent fired touched ereignis verbinden verbindung
clock clocks serverclock servertime getservertimenow countdown countdowns timer timers roundtimer roundtime uhr uhren rundenzeit rundentimer restzeit zeitgeber serverzeit uhrzeit zeitsynchronisation
timing delay timeout waits wait waiting infiniteyield waitforchild findfirstchild hängt warten zeitüberschreitung
teleport teleportation teleports teleportservice teleportasync teleportieren serverwechsel
matchmaking matchmaker lobby lobbies queue teleportasync teleportoptions teleporttoprivateserver reserveserver reserveserverasync reservedserveraccesscode privateserver matchmakingservice spielersuche reservieren
messaging messagingservice publishasync subscribeasync crossserver broadcast benachrichtigung nachricht veröffentlichen
textfilter moderation censor filterstringasync textservice getnonchatstringforbroadcastasync filtered filtering inappropriate zensur filtern moderieren
animation animations animator animationtrack loadanimation animationen animieren
sound sounds soundservice audio music musik ton geräusch
streaming streamingenabled requeststreamaroundasync nachladen
replication replicate replicatedstorage replicated replizieren replikation
types typing typechecking strict typed typecheck typ typprüfung streng datentyp
modules module modulescript require dependency dependencies import modul bibliothek abhängigkeit
playtest playtests multiplayer mehrspieler testen testlauf
";

type Concepts = BTreeSet<&'static str>;

static ALIASES: LazyLock<HashMap<String, Concepts>> = LazyLock::new(|| {
    let mut aliases: HashMap<String, Concepts> = HashMap::new();
    for line in VOCABULARY.trim().lines() {
        let name = line.split_whitespace().next().unwrap();
        for alias in line.split_whitespace() {
            aliases.entry(fold(alias)).or_default().insert(name);
        }
    }
    aliases
});

fn fold(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for ch in word.chars() {
        match ch {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            _ => out.push(ch),
        }
    }
    out
}

// Only derive stems for dictionary terms. Arbitrary substrings such as the
// "shop" in "workshop" would hurt precision and break project-specific names.
fn lookup(word: &str) -> Option<&'static Concepts> {
    if let Some(concepts) = ALIASES.get(word) {
        return Some(concepts);
    }
    for ending in ["ern", "en", "em", "es", "er", "e", "n", "s", "ed", "ing"] {
        if let Some(base) = word.strip_suffix(ending)
            && base.len() >= 4
            && let Some(concepts) = ALIASES.get(base)
        {
            return Some(concepts);
        }
    }
    None
}

fn expand(word: &str, out: &mut Concepts) {
    if word.len() > 56 {
        return;
    }
    let word = fold(word);
    if let Some(found) = lookup(&word) {
        out.extend(found);
        return;
    }
    if word.len() < 7 || !word.is_ascii() {
        return;
    }
    // Both halves of a compound must be known, including linking s.
    let filler = |w: &str| {
        matches!(
            w,
            "spieler"
                | "spiel"
                | "daten"
                | "datenbank"
                | "system"
                | "fehler"
                | "problem"
                | "anfrage"
                | "anfragen"
                | "skript"
                | "objekt"
                | "server"
                | "client"
                | "ablauf"
                | "zeit"
                | "menue"
                | "objekte"
                | "figur"
                | "wert"
                | "werte"
                | "dienst"
                | "fenster"
                | "bildschirm"
                | "gruppe"
                | "gruppen"
                | "punkt"
                | "punkte"
        )
    };
    for i in (3..=word.len() - 3).rev() {
        let (left, right) = word.split_at(i);
        let a = lookup(left);
        if a.is_none() && !filler(left) {
            continue;
        }
        let b = lookup(right).or_else(|| right.strip_prefix('s').and_then(lookup));
        if b.is_none() && !filler(right) {
            continue;
        }
        if let Some(set) = a {
            out.extend(set);
        }
        if let Some(set) = b {
            out.extend(set);
        }
        break;
    }
}

fn concepts(terms: &HashSet<String>, sequence: &[String]) -> Concepts {
    let mut out = Concepts::new();
    for term in terms {
        if !stop(term) {
            expand(term, &mut out);
        }
    }
    // A natural phrase such as "collection service" and an API identifier
    // such as CollectionService can appear on either side of the search.
    for width in 2..=3 {
        for slice in sequence.windows(width) {
            if slice.iter().map(String::len).sum::<usize>() <= 48
                && let Some(found) = ALIASES.get(&slice.concat())
            {
                out.extend(found);
            }
        }
    }
    out
}

fn stop(word: &str) -> bool {
    const WORDS: &str = "
        a about an and are as at be by can do does for from get how i in is it my of on or our should
        that the their this to when where why with without you your was what which
        am an auf aus bei das dem den der des die ein eine einen einem einer es für habe ich im in
        ist kann man meinen mit nach oder sich sind so um und von vor wann warum was wenn welche wie
        wir wird zu zum zur roblox game games spiel spiele player players spieler service async
        after before into while because who they them again every an only still
        werden wurde würde dass ihre seiner auf einem als bei weil auch immer können statt";
    static SKIP: LazyLock<HashSet<&str>> = LazyLock::new(|| WORDS.split_whitespace().collect());
    SKIP.contains(word)
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
}

fn tokens(text: &str) -> HashSet<String> {
    let mut terms = HashSet::new();
    for word in words(text) {
        terms.insert(word.to_lowercase());
        let mut start = 0;
        let mut previous = None;
        let mut chars = word.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            // End an acronym before the next word, as in UIScale.
            if c.is_uppercase()
                && previous.is_some_and(|p: char| {
                    p.is_lowercase()
                        || p.is_uppercase()
                            && chars.peek().is_some_and(|(_, next)| next.is_lowercase())
                })
            {
                terms.insert(word[start..i].to_lowercase());
                start = i;
            }
            previous = Some(c);
        }
        if start > 0 {
            terms.insert(word[start..].to_lowercase());
        }
    }
    terms
}

struct Query {
    terms: BTreeSet<String>,
    concepts: Concepts,
    phrase: Vec<String>,
}

impl Query {
    fn new(raw: &str) -> Self {
        let phrase: Vec<_> = words(raw).map(str::to_lowercase).collect();
        let mut tokens = tokens(raw);
        // Avoid searching for unrelated Server or Service fragments when the
        // caller provided a single recognized API name.
        if phrase.len() == 1 && ALIASES.contains_key(&phrase[0]) {
            tokens.retain(|t| t == &phrase[0]);
        }
        let concepts = concepts(&tokens, &phrase);
        let mut terms: BTreeSet<_> = tokens.into_iter().collect();
        if terms.iter().any(|t| !stop(t)) {
            terms.retain(|t| !stop(t));
        }
        Self {
            terms,
            concepts,
            phrase,
        }
    }
}

pub(crate) fn signals(raw: &str) -> BTreeSet<String> {
    let q = Query::new(raw);
    let mut keys = q.terms;
    keys.extend(q.concepts.into_iter().map(|name| format!("@{name}")));
    keys
}

// Learn one-hop associations from repeated title/tag co-occurrences. Counts are
// per document and per scope, so a private note cannot train a project-only query.
#[derive(Default)]
struct Corpus {
    documents: usize,
    hits: usize,
    counts: HashMap<String, (usize, usize)>,
}

fn associations(entries: &[Entry], query: &Query) -> HashMap<String, Vec<String>> {
    let mut groups = HashMap::<String, Corpus>::new();
    if entries.len() < 4 || query.terms.is_empty() {
        return HashMap::new();
    }
    for entry in entries {
        let stats = groups.entry(entry.scope.clone()).or_default();
        let mut headings = tokens(&entry.title);
        for tag in &entry.tags {
            headings.extend(tokens(tag));
        }
        let hit = headings.iter().any(|word| query.terms.contains(word));
        stats.documents += 1;
        stats.hits += usize::from(hit);
        for word in headings {
            if word.chars().count() < 4 || stop(&word) || query.terms.contains(&word) {
                continue;
            }
            let (total, together) = stats.counts.entry(word).or_default();
            *total += 1;
            *together += usize::from(hit);
        }
    }
    groups
        .into_iter()
        .map(|(scope, stats)| {
            let mut related = vec![];
            for (word, (total, together)) in stats.counts {
                // Require repeated evidence in both directions. Reject ubiquitous vocabulary.
                if together >= 2
                    && together * 2 >= total
                    && together * 2 >= stats.hits
                    && total * 4 <= stats.documents * 3
                {
                    related.push((std::cmp::Reverse(together), total, word));
                }
            }
            related.sort_unstable();
            (
                scope,
                related
                    .into_iter()
                    .take(4)
                    .map(|(_, _, word)| word)
                    .collect(),
            )
        })
        .collect()
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Signal<'q> {
    Literal(&'q str),
    Concept(&'static str),
}

#[derive(Default)]
struct Match<'q> {
    score: i32,
    reasons: Vec<String>,
    evidence: Vec<(Signal<'q>, i32)>,
}

#[derive(Default)]
struct Frequency<'q> {
    documents: usize,
    counts: HashMap<Signal<'q>, usize>,
}

impl Frequency<'_> {
    fn weight(&self, signal: Signal<'_>, value: i32) -> i32 {
        // Smoothed inverse document frequency. Keep a useful base score even
        // when all notes match, and cap the bonus on very large collections.
        let hits = self.counts.get(&signal).copied().unwrap_or_default();
        let rarity = ((self.documents + 1) as f64 / (hits + 1) as f64)
            .ln()
            .min(3.0);
        (f64::from(value) * (1.0 + 0.45 * rarity)).round() as i32
    }
}

fn score<'q>(entry: &Entry, query: &'q Query, related: &[String]) -> Match<'q> {
    let mut result = Match::default();
    if query.terms.is_empty() {
        return result;
    }
    let mut remaining: Vec<_> = query.terms.iter().map(String::as_str).collect();
    let mut matched = BTreeMap::new();
    let mut phrase = false;
    let mut pair = None;
    let fields = entry
        .tags
        .iter()
        .map(|tag| ("tag", 160, tag.as_str()))
        .chain([
            ("title", 145, entry.title.as_str()),
            ("path", 125, entry.path.as_deref().unwrap_or("")),
            ("text", 105, entry.text.as_str()),
            ("kind", 95, entry.kind.as_str()),
        ]);
    for (field, weight, text) in fields {
        if text.is_empty() {
            continue;
        }
        let terms = tokens(text);
        let sequence: Vec<_> = words(text).map(str::to_lowercase).collect();
        if !phrase
            && query.phrase.len() > 1
            && sequence
                .windows(query.phrase.len())
                .any(|slice| slice == query.phrase)
        {
            result.score += 200;
            phrase = true;
            result.reasons.push(format!("phrase in {field}"));
        }
        remaining.retain(|&term| {
            if !terms.contains(term) {
                return true;
            }
            let points = if matches!(
                term,
                "server"
                    | "client"
                    | "clients"
                    | "character"
                    | "object"
                    | "script"
                    | "scripts"
                    | "skript"
                    | "skripte"
                    | "use"
                    | "using"
                    | "new"
                    | "make"
                    | "create"
                    | "add"
                    | "set"
                    | "run"
                    | "check"
                    | "data"
                    | "daten"
                    | "shared"
                    | "local"
                    | "code"
            ) {
                weight / 3
            } else {
                weight
            };
            result.evidence.push((Signal::Literal(term), points));
            if result.reasons.len() < 4 {
                result.reasons.push(format!("{field}: {term}"));
            }
            false
        });
        if !query.concepts.is_empty() {
            for concept in concepts(&terms, &sequence) {
                if query.concepts.contains(concept) {
                    matched.entry(concept).or_insert(weight);
                }
            }
        }
        if pair.is_none() {
            pair = related.iter().find(|word| terms.contains(*word));
        }
    }
    for (concept, weight) in matched {
        let broad = matches!(
            concept,
            "persistence"
                | "remotes"
                | "performance"
                | "events"
                | "input"
                | "movement"
                | "physics"
                | "ui"
                | "timing"
                | "modules"
                | "purchase"
                | "replication"
        );
        result.evidence.push((
            Signal::Concept(concept),
            if broad {
                weight * 2 / 5
            } else {
                weight * 4 / 5
            },
        ));
        if result.reasons.len() < 4 {
            result.reasons.push(format!("concept: {concept}"));
        }
    }
    if result.score == 0
        && result.evidence.is_empty()
        && let Some(word) = pair
    {
        result.score = 30;
        result.reasons.push(format!("often paired: {word}"));
    }
    if result.score > 0 || !result.evidence.is_empty() {
        let votes = (i64::from(entry.helpful) - i64::from(entry.unhelpful)).clamp(-3, 3) as i32;
        result.score += votes * 4;
        if votes != 0 {
            result.reasons.push(format!("feedback: {:+}", votes * 4));
        }
    }
    result
}

pub fn recall(store: &Store, command: &str, args: &Args) -> Result<Value> {
    recall_with_focus(store, command, args, None)
}

/// A brief's indexed path is an independent match, even if its query never
/// mentions the file. Keep direct notes ahead of the candidate cutoff.
pub(crate) fn recall_with_focus(
    store: &Store,
    command: &str,
    args: &Args,
    focus: Option<&str>,
) -> Result<Value> {
    let direct = |e: &Entry| focus.is_some() && e.path.as_deref() == focus;
    let context = command == "context";
    let limit = args.limit.unwrap_or(if context { 8 } else { 15 });
    ensure!((1..=50).contains(&limit), "Use a limit between 1 and 50");
    let raw = args.query.as_deref().unwrap_or("");
    ensure!(raw.len() <= 1024, "Query too long");
    let query = Query::new(raw);
    ensure!(
        command != "search" || !query.terms.is_empty(),
        "Supply a search term"
    );
    let (mut entries, warnings) = store.all(args.scope.as_deref())?;
    entries.retain(|e| args.kind.as_ref().is_none_or(|k| k == &e.kind));
    if command != "list" {
        crate::review::unique(&mut entries);
    }
    let related = associations(&entries, &query);
    // The store returns newest first. A global handoff must not hide this game's.
    let handoff = entries
        .iter()
        .find(|e| e.kind == "handoff" && e.scope != "global");
    let mut seen = std::collections::HashSet::new();
    let mut frequencies = HashMap::<&str, Frequency<'_>>::new();
    let mut matches = Vec::with_capacity(entries.len());
    for e in &entries {
        let matched = score(
            e,
            &query,
            related.get(&e.scope).map(Vec::as_slice).unwrap_or_default(),
        );
        let freq = frequencies.entry(&e.scope).or_default();
        freq.documents += 1;
        for &(signal, _) in &matched.evidence {
            *freq.counts.entry(signal).or_default() += 1;
        }
        matches.push(matched);
    }
    let mut ranked = Vec::new();
    for (e, matched) in entries.iter().zip(matches) {
        let freq = &frequencies[e.scope.as_str()];
        let relevance = matched.score
            + matched
                .evidence
                .iter()
                .map(|&(s, v)| freq.weight(s, v))
                .sum::<i32>();
        if command == "search" && relevance == 0 && !direct(e) {
            continue;
        }
        let mut priority = 0;
        if context {
            let first = seen.insert((e.scope == "global", e.kind.as_str()));
            priority = match (e.kind.as_str(), first) {
                ("handoff", true) if e.scope != "global" => 12,
                ("task", true) => 10,
                ("rule", true) => 8,
                ("handoff", false) if relevance == 0 && !direct(e) => continue,
                (_, true) => 1,
                _ => 0,
            };
        }
        ranked.push(((relevance, priority), e, matched.reasons));
    }
    ranked.sort_by_key(|(score, _, _)| std::cmp::Reverse(*score));
    if context && !ranked.is_empty() {
        // Keep the best hit first, then make room for the current handoff and
        // the best reusable and project-specific notes. Search stays purely ranked.
        let ((best_score, _), best, _) = ranked[0];
        let mut candidates = ranked
            .iter()
            .filter(|((points, _), _, _)| best_score == 0 || *points > 0)
            .map(|(_, e, _)| *e);
        let lesson = candidates.clone().find(|e| {
            e.scope == "global" && matches!(e.kind.as_str(), "knowledge" | "rule" | "fix")
        });
        let project = candidates.find(|e| e.scope == "project" && e.kind != "handoff");
        // Only follow one outgoing link from the best result. Resolve it inside
        // this filtered view so a link cannot bypass kind or scope restrictions.
        let linked = ranked
            .iter()
            .find(|(_, e, _)| e.scope == best.scope && best.links.contains(&e.id))
            .map(|(_, e, _)| *e);
        let pinned =
            [Some(best), handoff, lesson, project, linked].map(|entry| entry.map(|e| &e.id));
        ranked.sort_by_key(|(_, e, _)| {
            pinned
                .iter()
                .position(|id| *id == Some(&e.id))
                .unwrap_or(pinned.len())
        });
        if let Some(linked) = linked
            && let Some((_, _, reasons)) = ranked.iter_mut().find(|(_, e, _)| e.id == linked.id)
        {
            reasons.push(format!("linked from {}", best.id));
        }
    }
    if focus.is_some() {
        ranked.sort_by_key(|(_, e, _)| !direct(e));
    }
    let results: Vec<_> = ranked
        .iter()
        .skip(args.offset.unwrap_or_default())
        .take(limit)
        .map(|((points, _), e, reasons)| {
            let mut view = e.view(&store.root, if context { 400 } else { 600 });
            if !query.terms.is_empty() {
                view["score"] = json!(points);
                view["match_reasons"] = json!(reasons);
            }
            view
        })
        .collect();
    Ok(json!({"results":results,"total":ranked.len(),"warnings":warnings}))
}
