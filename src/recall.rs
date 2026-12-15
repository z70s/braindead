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
persistence persist persistenz datastore datastores datastoreservice getdatastore updateasync setasync getasync profilestore profileservice save saving saved autosave progress saves spielstand spielstände fortschritt spielerfortschritt spielerdaten speichern gespeichert speicherung datenverlust dataloss savegame savegames speicherstand datenspeicher sichern gesichert
throttle throttled throttling budget budgets requestbudget getrequestbudgetforrequesttype datastorerequesttype ratelimit queued queue quota drosseln drosselung gedrosselt anfragelimit kontingent warteschlange
retry retries retrying backoff transient wiederholen wiederholung versuch erneut
sessionlock lock locking ownership profileservice profilestore loadprofileasync sitzung sperren sperre
leaderboard leaderboards ranking ranks highscore ordereddatastore getordereddatastore getsortedasync rangliste bestenliste punktestand platzierung
respawn respawning respawns gestorben characteradded characterremoving loadcharacter loadcharacterasync spawnlocation died dies death sterben stirbt tod wiederbeleben wiedereinstieg wiedererscheinen
joining joined joins join rejoin playeradded beitreten betreten beitritt spielbeitritt
leaving left leave disconnect disconnects disconnected disconnecting playerremoving bindtoclose quit quits quitting shutdown herunterfahren verlassen verlässt getrennt trennen verbindungsabbruch
purchase purchases buying buy bought payment checkout receipt receipts processreceipt purchasegranted developerproduct devproduct promptproductpurchase marketplace marketplaceservice robux kauf kaufen gekauft käufe einkauf bezahlung bezahlen zahlung kaufbeleg transaktion
receipt receipts processreceipt purchaseid purchasegranted notprocessedyet developerproduct devproduct beleg kaufbeleg quittung
shop storefront merchant geschäft handelsplatz händler verkaufen verkauf
duplicates duplicate duplication dupe dupes duplicating double twice doppel doppelt doppelte zweimal duplikate idempotent idempotency mehrfach
gamepass gamepasses userownsgamepassasync promptgamepasspurchase spielpass
currency economy coins coin cash money gold gems geld münzen münze währung wirtschaft leaderstats
reward rewards grant granting payout prize bonus belohnung gewinn auszahlen gutschrift
loot treasure chest chests drops rarity lootbox schatz truhe beute seltenheit
inventory items backpack tool tools inventar rucksack gegenstand gegenstände werkzeuge
trade trades trading exchange handeln handel tauschen tausch
remotes rpc networking remote remoteevent remotefunction fireserver fireclient fireallclients onserverevent onclientevent invokeserver invokeclient onserverinvoke onclientinvoke netzwerk fernaufruf
requestreply invoker invokeserver invokeclient onserverinvoke onclientinvoke remotefunction response reply antwort rückruf
validation validate sanitize sanitization forged malicious spoof spoofed untrusted authoritative autorisierung validieren validierung prüfen überprüfen gefälscht fälschen
security exploit exploits exploiter exploiters cheating cheats cheat cheater anticheat abuse manipulation manipulate manipulating hack hacking hacker tamper betrug betrüger betrügen manipulieren schummeln missbrauch
cooldown cooldowns debounce debouncing ratelimit spam spamming abklingzeit wartezeit
performance fps framerate framedrop lag lags laggy slow ruckler stutter stuttering framezeit bildrate einbruch ruckeln ruckelt langsam leistung optimierung optimize optimization profiler microprofiler
lighting lightingservice light lights beleuchtung licht brightness atmosphere helligkeit
shadows shadow castshadow globalshadows shadowmap schatten schattenwurf
daynight daynightcycle daytime nighttime night sunrise sunset daylight clocktime timeofday setminutesaftermidnight tageszeit tagwechsel tagundnacht tagnachtzyklus sonnenaufgang sonnenuntergang tageslicht nacht nachts
fog foggy mist haze atmosphere fogstart fogend fogcolor nebel neblig dunst nebeldichte sichtweite
weather rain raining snow snowfall storm thunderstorm clouds wetter regen regnen regnet schnee schneefall schneit sturm gewitter wolken
postprocessing posteffect blureffect bloom bloomeffect colorcorrectioneffect depthoffieldeffect sunrayseffect blur depthoffield unschärfe weichzeichnen tiefenschärfe farbkorrektur sonnenstrahlen
particles particle particleemitter emit vfx sparkles partikel partikeleffekt partikeleffekte funken
rendering render renderstepped bindtorenderstep prerender quality qualität graphics grafik darstellen zeichnen
preload preloading preloaded preloadasync contentprovider loading assets asset ladezeit vorladen vorgeladen ladebildschirm
camera currentcamera cameratype camerasubject fieldofview viewport zoom cutscene kamera sichtfeld
firstperson lockfirstperson egosicht egoperspektive egokamera ichperspektive
thirdperson overtheshoulder shouldercamera verfolgerkamera schulterkamera schulterperspektive außenansicht
camerazoom zoom zooming zoomin zoomout cameraminzoomdistance cameramaxzoomdistance zoomdistance zoomabstand kameradistanz zoomen heranzoomen herauszoomen
cutscene cutscenes cinematic cinematics scene scenes scriptable interpolateto camerapath zwischensequenz zwischensequenzen filmsequenz szene szenen kamerafahrt kamerafahrten
spectate spectating spectator spectators spectatormode camerasubject zuschauen zuschauer zuschauermodus beobachten beobachtermodus
camerashake screenshake shaking wackeln wackelt zittern zittert kamerawackeln kamerazittern bildschirmwackeln
memory leaks leak connections cleanup disconnecting rbxscriptconnection destroy janitor maid speicherleck speicherverbrauch aufräumen
ui gui hud interface screengui playergui startergui billboardgui textlabel uilistlayout uiscale menu menus menü menüs benutzeroberfläche oberfläche anzeige
layout position anchorpoint uilistlayout uigridlayout alignment automaticsize scrollingframe padding ausrichtung anordnung abstand
scaling scale sizes resizing resolution uiscale udim2 aspectratio uiaspectratioconstraint uisizeconstraint auflösung skalieren skalierung größe seitenverhältnis
buttons button textbutton imagebutton mousebutton1click activated click clicks clicking geklickt klicken drücken schaltfläche knopf
scrolling scroll scrollingframe canvassize automaticcanvassize canvasposition scrollbar scrollbarthickness scrollen bildlauf bildlaufleiste scrollleiste
textbox textinput placeholdertext focuslost capturefocus releasefocus cleartextonfocus textfeld eingabefeld texteingabe platzhaltertext
dragging drag draggable dragdrop draganddrop dragdetector uidragdetector dragstart dragend ziehen verschieben verschiebbar
input controls touch userinputservice contextactionservice keyboard keycode keybind keybinds hotkey mouse gamepad tastatur taste tasten maus steuerung eingabe
mobile phone phones tablet smartphone touch touchenabled handy mobil berührung
pathfinding pathfindingservice computepathasync createpath computeasync waypoint waypoints getwaypoints pathwaypointaction movetofinished moveto navigation navigate navigieren pfad pfadfindung routing route routefinding obstacles obstacle blocked stuck wege weg wegfindung laufen hindernis feststecken steckenbleiben
stairs stair steps step stairway climbing climb jump jumping agentcanjump agentcanclimb waypointspacing pathwaypointaction treppe stufe klettern springen sprung
movement move moving walking walks walk running humanoid humanoidrootpart walkspeed movedirection bewegung bewegen bewegen laufen gehen
sprint sprinting sprints walkspeed stamina sprinten sprintet rennen rennt ausdauer
jumping jump jumps jumped jumppower jumpheight usejumppower jumprequest doublejump springen springt sprung sprunghöhe sprungkraft doppelsprung
swimming swim swims underwater submerged water watercolor watertransparency waterwavesize schwimmen schwimmt tauchen unterwasser wasser
speed walkspeed speedhack speeds velocity assemblylinearvelocity geschwindigkeit tempo schnell
collision collisions collisiongroup cancollide physicsservice collisiongroupsetcollidable registercollisiongroup collide colliding clipping noclip hitbox hitboxes overlap wall walls wand wände kollision kollisionen kollidieren zusammenstoß
physics physicsservice mass assemblymass vectorforce linearvelocity constraints anchored constraint physik kraft masse verankern
gravity falling freefall freefalling schwerkraft gravitation fallgeschwindigkeit fallen fällt freierfall
weld welds welding welded weldconstraint rigidconstraint schweißen verschweißen verschweißt schweißverbindung
raycast raycasting raycasts raycastparams raycastresult findpartonray lineofsight sichtlinie sichtkontakt strahl strahlen
ownership networkownership setnetworkowner getnetworkowner setnetworkownershipauto vehicle vehicles vehicleseat netzwerkbesitz besitzer fahrzeug
driving drive driver vehicleseat steer steering throttlefloat steerfloat vehicle car boat fahren fahrer lenken lenkung fahrzeug automobil
tags tag tagged tagging gettagged addtag removetag hastag collectionservice getinstanceaddedsignal getinstanceremovedsignal markierung markieren markiert kennzeichnen
attributes attribute setattribute getattribute getattributes attributechanged getattributechangedsignal attribut attributänderung attributwert
interaction interact interacting trigger triggered proximityprompt proximitypromptservice clickdetector interaktion interagieren auslösen annäherung
contact touched touchended cantouch gettouchingparts touching berühren berührt berührung berührungserkennung
pickup pickups collecting collect collectible collectibles pickupitem einsammeln sammeln gesammelt aufsammeln aufheben aufgehoben sammelobjekte
door doors gate gates unlock opening open schalter tür türen tor öffnen entriegeln
events event signals signal connect connected disconnect fire bindableevent rbxscriptconnection onserverevent onclientevent fired touched ereignis verbinden verbindung
clock clocks serverclock servertime getservertimenow countdown countdowns timer timers roundtimer roundtime uhr uhren rundenzeit rundentimer restzeit zeitgeber serverzeit uhrzeit zeitsynchronisation
timing delay timeout waits wait waiting infiniteyield waitforchild findfirstchild hängt warten verzögerung verzögern zeitüberschreitung
teleport teleportation teleports teleportservice teleportasync teleportieren serverwechsel
matchmaking matchmaker lobby lobbies queue teleportasync teleportoptions teleporttoprivateserver reserveserver reserveserverasync reservedserveraccesscode privateserver matchmakingservice spielersuche reservieren
messaging messagingservice publishasync subscribeasync crossserver broadcast benachrichtigung nachricht veröffentlichen
chat textchat textchatservice textchannel textchatmessage chatted bubblechat bubblechatconfiguration chatten chatnachricht chatnachrichten sprechblase sprechblasen
teams team teammates teamcolor autoassignable mannschaft mannschaften teamwechsel teamzuweisung teammitglieder
npc npcs nonplayercharacter bots bot nichtspielercharakter nichtspielercharaktere computergesteuert
health hitpoints maxhealth healthchanged takedamage damage healing heal regeneration healthbar gesundheit lebenspunkte lebensanzeige lebensbalken schaden heilen heilung
quests quest missions mission objectives questlog auftrag aufträge missionen missionsziel questgeber
checkpoint checkpoints spawnlocation respawnlocation obby kontrollpunkt kontrollpunkte speicherpunkt zwischenziel wiederbelebungspunkt
textfilter moderation censor filterstringasync chatfilter textservice getnonchatstringforbroadcastasync filtered filtering inappropriate zensur filtern moderieren
animation animations animator animationtrack loadanimation animationen animieren
tween tweening tweens tweenservice tweeninfo easingstyle easingdirection lerp interpolation interpolieren überblenden einblenden ausblenden übergang übergänge
sound sounds soundservice audio music musik ton geräusch
streaming streamingenabled requeststreamaroundasync nachladen
replication replicate replicatedstorage replicated replizieren replikation
types typing typechecking strict typed typecheck typ typprüfung streng datentyp
modules module modulescript require dependency dependencies import modul bibliothek abhängigkeit
playtest playtests multiplayer mehrspieler testen testlauf
";

type Concepts = BTreeSet<&'static str>;

// Each concept found in a text, with the ambiguity of the most precise word
// that produced it. A word listed under several specific concepts, such as
// "queue" (request budget or matchmaking) or "ownership" (session lock or
// network owner), names only one of them, so each reading counts less. A broad
// category next to one specific signal is a deliberate pairing, not ambiguity.
type Found = BTreeMap<&'static str, usize>;

fn add(out: &mut Found, set: &Concepts) {
    let readings = set.iter().filter(|c| !broad_concept(c)).count().max(1);
    for &concept in set {
        let slot = out.entry(concept).or_insert(readings);
        *slot = (*slot).min(readings);
    }
}

fn merge(out: &mut Found, other: Found) {
    for (concept, readings) in other {
        let slot = out.entry(concept).or_insert(readings);
        *slot = (*slot).min(readings);
    }
}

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
    // English spelling changes: replies, retried, purchasing, scaled, lagging.
    for ending in ["ies", "ied"] {
        if let Some(base) = word.strip_suffix(ending)
            && base.len() >= 3
            && let Some(concepts) = ALIASES.get(&format!("{base}y"))
        {
            return Some(concepts);
        }
    }
    for ending in ["ing", "ed", "er"] {
        let Some(base) = word.strip_suffix(ending) else {
            continue;
        };
        if base.len() >= 3
            && let Some(concepts) = ALIASES.get(&format!("{base}e"))
        {
            return Some(concepts);
        }
        let bytes = base.as_bytes();
        if bytes.len() >= 4
            && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
            && bytes[bytes.len() - 1].is_ascii_alphabetic()
            && let Some(concepts) = ALIASES.get(&base[..base.len() - 1])
        {
            return Some(concepts);
        }
    }
    infinitive(word)
}

// German verb forms (speichert, teleportiert, speicherte) and -ung nouns
// (Sperrung) only count when they lead back to a known infinitive. The bare
// stem is never tried, so English words such as "joint" do not become "join".
fn infinitive(word: &str) -> Option<&'static Concepts> {
    for ending in ["ungen", "ung", "test", "tet", "ten", "te", "st", "t"] {
        if let Some(base) = word.strip_suffix(ending)
            && base.len() >= 4
        {
            for suffix in ["en", "n"] {
                if let Some(concepts) = ALIASES.get(&format!("{base}{suffix}")) {
                    return Some(concepts);
                }
            }
        }
    }
    None
}

// Generic heads and modifiers that may complete a compound without adding a
// concept of their own, as in Kaufvorgang or Spielerdaten.
fn filler(word: &str) -> bool {
    const WORDS: &str = "
        spieler spiel daten datenbank system fehler problem anfrage skript objekt server client
        ablauf zeit menue figur wert dienst fenster bildschirm gruppe punkt logik verwaltung
        handler manager controller einstellung vorgang vorgaenge bereich zustand status funktion
        modus regel berechnung";
    static FILLER: LazyLock<HashSet<&str>> = LazyLock::new(|| WORDS.split_whitespace().collect());
    FILLER.contains(word)
        || ["e", "n", "s", "en", "es"].iter().any(|ending| {
            word.strip_suffix(ending)
                .is_some_and(|base| base.len() >= 4 && FILLER.contains(base))
        })
}

fn part(word: &str, out: &mut Found) -> bool {
    if let Some(found) = lookup(word) {
        add(out, found);
        return true;
    }
    filler(word)
}

// A German modifier is often a bare verb stem: Speicher-fehler, Lade-zeit.
fn modifier(word: &str, out: &mut Found) -> bool {
    if part(word, out) {
        return true;
    }
    if word.len() < 4 {
        return false;
    }
    for suffix in ["en", "n"] {
        if let Some(found) = ALIASES.get(&format!("{word}{suffix}")) {
            add(out, found);
            return true;
        }
    }
    false
}

// Every part of a compound must be known, so an unknown modifier such as the
// "work" in "workshop" never lends its head's concept to the whole word. One
// level of nesting covers three-part words such as Spielerkollisionsgruppen.
fn split(word: &str, depth: u8, out: &mut Found) -> bool {
    for i in (3..=word.len().saturating_sub(3)).rev() {
        let (left, right) = word.split_at(i);
        let mut found = Found::new();
        // Only recurse after recognizing a prefix. Retrying every unknown
        // prefix recursively would make unrelated identifiers expensive.
        if !modifier(left, &mut found) {
            continue;
        }
        let mut tail = |r: &str| {
            part(r, &mut found) || (depth > 0 && r.len() >= 7 && split(r, depth - 1, &mut found))
        };
        if tail(right) || right.strip_prefix('s').is_some_and(tail) {
            merge(out, found);
            return true;
        }
    }
    false
}

fn expand(word: &str, out: &mut Found) {
    if word.len() > 56 {
        return;
    }
    let word = fold(word);
    // Laufzeit denotes runtime, not the movement verb laufen.
    if word.starts_with("laufzeit") {
        return;
    }
    if let Some(found) = lookup(&word) {
        add(out, found);
        return;
    }
    // Weak German participles: gesperrt, getestet. Strong ones such as
    // "geladen" stay unknown instead of guessing a noun.
    if word.ends_with('t')
        && let Some(inner) = word.strip_prefix("ge")
        && inner.len() >= 4
        && let Some(found) = lookup(inner)
    {
        add(out, found);
        return;
    }
    if word.len() >= 7 && word.is_ascii() {
        split(&word, 1, out);
    }
}

fn concepts(terms: &HashSet<String>, sequence: &[String]) -> Found {
    let mut out = Found::new();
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
                add(&mut out, found);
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
        werden wurde würde dass ihre seiner auf einem als bei weil auch immer können statt
        nicht kein keine keinen mehr nur noch dann aber hier dort beim vom ins am denn mal da
        eigentlich jemand mein meine meiner meines mir mich dir dich du er sie uns unser unsere
        dein deine sein seine seinem seinen ihr ihm ihn wo woran wieso weshalb wodurch wofür
        wozu womit worauf ob bis seit über unter durch gegen ohne zwischen wegen jeder jede jedes alle
        alles etwas nichts viele sehr hat haben hatte war waren bin bist seid will willst möchte
        muss müssen darf soll sollte sollten passiert funktioniert klappt schon gerade jetzt
        not no did doesn don isn didn wasn aren won cannot t s its there then than have has had
        will would could need want happen happens some any all more also just same me we us he
        she him her if else were been being here";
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
    concepts: Found,
    phrase: Vec<String>,
    // One entry per distinct content word: its literal terms and concepts.
    parts: Vec<(BTreeSet<String>, Found)>,
}

impl Query {
    fn new(raw: &str) -> Self {
        let mut query = Self::parse(raw);
        if query.phrase.len() > 1 {
            query.parts = query.query_parts(raw);
        }
        query
    }

    fn parse(raw: &str) -> Self {
        let phrase: Vec<_> = words(raw).map(str::to_lowercase).collect();
        let mut tokens = tokens(raw);
        // Avoid searching for unrelated Server or Service fragments when the
        // caller provided a single recognized API name.
        if phrase.len() == 1 && ALIASES.contains_key(&phrase[0]) {
            tokens.retain(|t| t == &phrase[0]);
        }
        let meanings = concepts(&tokens, &phrase);
        let mut terms: BTreeSet<_> = tokens.into_iter().collect();
        // Keep single names searchable, but never turn an entire question
        // made of filler words back into literal matches.
        if phrase.len() > 1 || terms.iter().any(|t| !stop(t)) {
            terms.retain(|t| !stop(t));
        }
        Self {
            terms,
            concepts: meanings,
            phrase,
            parts: Vec::new(),
        }
    }

    fn query_parts(&self, raw: &str) -> Vec<(BTreeSet<String>, Found)> {
        let mut parts = Vec::new();
        let mut seen = HashSet::new();
        for word in words(raw) {
            let lower = word.to_lowercase();
            if stop(&lower) || !seen.insert(lower) {
                continue;
            }
            let pieces = tokens(word);
            let literals: BTreeSet<_> = pieces
                .iter()
                .filter(|t| self.terms.contains(*t))
                .cloned()
                .collect();
            let found = concepts(&pieces, &[]);
            if !literals.is_empty() || !found.is_empty() {
                parts.push((literals, found));
            }
        }
        parts
    }
}

pub(crate) fn signals(raw: &str) -> BTreeSet<String> {
    // File and symbol matching only needs signals, not ranking evidence.
    let q = Query::parse(raw);
    let mut keys = q.terms;
    keys.extend(q.concepts.into_keys().map(|name| format!("@{name}")));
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

pub(crate) fn broad_concept(concept: &str) -> bool {
    matches!(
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
    )
}

// Words that appear in almost every Roblox note. They still match, but count
// little and never cover a part of the question by themselves.
pub(crate) fn generic(term: &str) -> bool {
    matches!(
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
    )
}

// An individual query part can only contribute once. Build its candidate
// signals once per request rather than allocating them for every note.
fn coverage_signals(query: &Query) -> Vec<Vec<Signal<'_>>> {
    query
        .parts
        .iter()
        .map(|(literals, found)| {
            let meanings: Vec<_> = found
                .keys()
                .filter(|c| !broad_concept(c))
                .map(|&c| Signal::Concept(c))
                .collect();
            if meanings.is_empty() {
                literals
                    .iter()
                    .filter(|term| !generic(term))
                    .map(|term| Signal::Literal(term.as_str()))
                    .collect()
            } else {
                meanings
            }
        })
        .collect()
}

fn score<'q>(
    entry: &Entry,
    query: &'q Query,
    related: &[String],
    parts: &[Vec<Signal<'q>>],
) -> Match<'q> {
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
        if remaining.is_empty() && query.concepts.is_empty() && (phrase || query.phrase.len() < 2) {
            break;
        }
        let terms = tokens(text);
        let sequence: Vec<_> = if !query.concepts.is_empty() || (!phrase && query.phrase.len() > 1)
        {
            words(text).map(str::to_lowercase).collect()
        } else {
            Vec::new()
        };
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
            let points = if generic(term) { weight / 3 } else { weight };
            result.evidence.push((Signal::Literal(term), points));
            if result.reasons.len() < 4 {
                result.reasons.push(format!("{field}: {term}"));
            }
            false
        });
        if !query.concepts.is_empty() {
            for (concept, readings) in concepts(&terms, &sequence) {
                if let Some(&asked) = query.concepts.get(concept) {
                    // The less certain side decides how much the match counts.
                    let readings = readings.max(asked);
                    let slot = matched.entry(concept).or_insert((weight, readings));
                    slot.1 = slot.1.min(readings);
                }
            }
        }
        if pair.is_none() {
            pair = related.iter().find(|word| terms.contains(*word));
        }
    }
    for (&concept, &(weight, readings)) in &matched {
        let base = if broad_concept(concept) {
            weight * 2 / 5
        } else {
            weight * 4 / 5
        };
        // One reading keeps everything, two keep two thirds, three keep half.
        let points = base * 2 / (1 + readings.min(5) as i32);
        result.evidence.push((Signal::Concept(concept), points));
        if result.reasons.len() < 4 {
            result.reasons.push(format!("concept: {concept}"));
        }
    }
    // Prefer a note that answers several distinct parts of the question over
    // one that repeats a single part. Only distinct specific signals count:
    // broad categories and generic words do not, and two words with the same
    // meaning, such as "dies" and "respawn", cover one part, not two. A part
    // with a specific concept is identified by that meaning alone, so its
    // literal spelling cannot cover it a second time.
    if parts.len() > 1 && result.evidence.len() > 1 {
        let mut used = HashSet::new();
        let mut covered = 0usize;
        let evidence: HashSet<_> = result.evidence.iter().map(|(s, _)| *s).collect();
        for candidates in parts {
            if let Some(&signal) = candidates
                .iter()
                .find(|&s| evidence.contains(s) && !used.contains(s))
            {
                used.insert(signal);
                covered += 1;
            }
        }
        if covered > 1 {
            result.score += 40 * (covered - 1).min(3) as i32;
            if result.reasons.len() < 4 {
                result.reasons.push(format!(
                    "covers {covered} of {} query parts",
                    query.parts.len()
                ));
            }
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
    if command == "search" {
        let detail = args.detail.as_deref().unwrap_or("full");
        ensure!(
            matches!(detail, "ids" | "compact" | "full"),
            "Choose detail ids, compact or full"
        );
        if detail != "full" {
            let supported =
                crate::intel::brief::task_matcher(args.query.as_deref().unwrap_or_default())?;
            return recall_with_focus(store, command, args, None, supported);
        }
    }
    recall_with_focus(store, command, args, None, |_| true)
}

pub(crate) fn known_ids(args: &Args) -> Result<HashSet<&str>> {
    let raw = args.known.as_deref().unwrap_or_default();
    ensure!(raw.len() <= 16_384, "Too many known IDs");
    let known: HashSet<_> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    ensure!(known.len() <= 200, "Use at most 200 known IDs");
    Ok(known)
}

fn compact_hit(entry: &Entry, store: &Store, ids: bool) -> Value {
    let mut hit = json!({"id":entry.id});
    let status = entry.status(&store.root);
    if matches!(status, "changed" | "unavailable") {
        hit["source_status"] = json!(status);
    }
    if !ids {
        hit["title"] = json!(entry.title);
        hit["scope"] = json!(entry.scope);
        hit["kind"] = json!(entry.kind);
        if let Some(path) = &entry.path {
            hit["path"] = json!(path);
        }
        let mut text = entry.text.chars();
        let excerpt: String = text.by_ref().take(160).collect();
        if text.next().is_some() {
            hit["truncated"] = json!(true);
        }
        hit["text"] = json!(excerpt);
    }
    hit
}

/// A brief's indexed path is an independent match, even if its query never
/// mentions the file. Keep direct notes ahead of the candidate cutoff.
pub(crate) fn recall_with_focus(
    store: &Store,
    command: &str,
    args: &Args,
    focus: Option<&str>,
    mut accept: impl FnMut(&Entry) -> bool,
) -> Result<Value> {
    let direct = |e: &Entry| focus.is_some() && e.path.as_deref() == focus;
    let context = command == "context";
    let detail = args.detail.as_deref().unwrap_or("full");
    let compact = command == "search" && detail != "full";
    let known = known_ids(args)?;
    let limit = args.limit.unwrap_or(if context { 8 } else { 15 });
    ensure!((1..=50).contains(&limit), "Use a limit between 1 and 50");
    let raw = args.query.as_deref().unwrap_or("");
    ensure!(raw.len() <= 1024, "Query too long");
    let query = Query::new(raw);
    ensure!(
        command != "search" || !query.phrase.is_empty(),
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
    let parts = coverage_signals(&query);
    for e in &entries {
        let matched = score(
            e,
            &query,
            related.get(&e.scope).map(Vec::as_slice).unwrap_or_default(),
            &parts,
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
        if known.contains(e.id.as_str()) {
            continue;
        }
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
        if compact && !direct(e) {
            let specific = matched.evidence.iter().any(|(signal, _)| match signal {
                Signal::Literal(word) => !generic(word),
                Signal::Concept(name) => !broad_concept(name),
            });
            if relevance < 50 || !specific || !accept(e) {
                continue;
            }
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
        // The brief checks complete entries before the candidate cutoff.
        // Only accepted notes need a file status or a serialized view.
        .filter(|(_, e, _)| compact || direct(e) || accept(e))
        .skip(args.offset.unwrap_or_default())
        .take(limit)
        .map(|((points, _), e, reasons)| {
            if compact {
                return compact_hit(e, store, detail == "ids");
            }
            let mut view = e.view(&store.root, if context { 400 } else { 600 });
            if !known.is_empty()
                && let Some(links) = view["links"].as_array_mut()
            {
                links.retain(|v| v.as_str().is_none_or(|id| !known.contains(id)));
            }
            if !query.terms.is_empty() {
                view["score"] = json!(points);
                view["match_reasons"] = json!(reasons);
            }
            view
        })
        .collect();
    let output = json!({"results":results,"total":ranked.len(),"warnings":warnings});
    if command == "search"
        && let Some(budget) = args.budget
    {
        return crate::intel::fit_page(output, "results", budget, args.offset.unwrap_or_default());
    }
    Ok(output)
}
