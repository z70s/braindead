mod asset;
mod guides;
mod hook;
mod inspect;
mod intel;
mod library;
mod mcp;
mod obsidian;
mod onboard;
mod playtest;
mod plugin;
mod recall;
mod regression;
mod review;
mod runner;
mod runtime;
mod setup;
mod store;
mod style;
mod vault;
mod visual;
mod workflow;

use anyhow::{Context, Result, bail, ensure};
use clap::{Arg, ArgAction, Command};
use guides::{GuideChange, guide_plan, init_changes, install_guides};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::ExitCode,
};
use store::Store;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    title: Option<String>,
    text: Option<String>,
    kind: Option<String>,
    tags: Option<String>,
    scope: Option<String>,
    path: Option<String>,
    id: Option<String>,
    query: Option<String>,
    known: Option<String>,
    detail: Option<String>,
    style: Option<String>,
    area: Option<String>,
    component: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    line: Option<usize>,
    changed: Option<String>,
    depth: Option<usize>,
    budget: Option<usize>,
    rebuild: Option<bool>,
    vote: Option<String>,
    other: Option<String>,
    report: Option<Value>,
    status: Option<String>,
    #[serde(rename = "revision")]
    expected_updated: Option<String>,
}
impl Args {
    fn id(&self) -> Result<&str> {
        self.id.as_deref().context("Specify --id")
    }
}

fn display_root(root: &Path) -> String {
    let path = root.to_string_lossy();
    #[cfg(windows)]
    if let Some(short) = path.strip_prefix(r"\\?\")
        && short.as_bytes().get(1) == Some(&b':')
    {
        return short.to_owned();
    }
    path.into_owned()
}

// CLI and Renium pass complex metadata as one JSON flag. MCP callers can
// supply the same object directly. Never interpret a path as a metadata file.
fn library_request(root: &Path, command: &str, mut args: Value) -> Result<Value> {
    if let Some(data) = args.get_mut("data") {
        if let Some(raw) = data.as_str() {
            ensure!(raw.len() <= 65536, "Maximum metadata size is 64 KiB");
            *data = serde_json::from_str(raw).context("Expected a JSON object in data")?;
        }
        ensure!(
            data.is_object() && serde_json::to_vec(data)?.len() <= 65536,
            "Use a metadata object up to 64 KiB"
        );
    }
    let store = Store::open(root, false)?;
    match command {
        "asset" => asset::dispatch(&store, args),
        "style" => style::dispatch(&store, args),
        "obsidian" => obsidian::dispatch(&store, args),
        _ => bail!("Unknown library command"),
    }
}

// Only touch design storage when the caller provides a design selector. Charge
// the escaped JSON and key against the same hard ceiling as the ordinary brief.
fn design_brief(store: &Store, mut input: Args) -> Result<Value> {
    let budget = input.budget.unwrap_or(900);
    ensure!(
        (128..=16_000).contains(&budget),
        "Use a budget between 128 and 16000"
    );
    let mut request = json!({
        "action":"resolve", "style":input.style, "area":input.area,
        "component":input.component, "query":input.query, "scope":input.scope,
        "budget":(budget/3).clamp(128,400)
    });
    if let Some(known) = input.known.as_deref() {
        let (styles, notes): (Vec<_>, Vec<_>) = known
            .split(',')
            .map(str::trim)
            .partition(|id| id.starts_with("style-"));
        if !styles.is_empty() {
            request["known"] = json!(styles.join(","));
            input.known = (!notes.is_empty()).then(|| notes.join(","));
        }
    }
    request.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    let mut design = style::dispatch(store, request)?;
    let reserve = |value: &Value| -> Result<usize> {
        // Include the separator, field name and potential extra digits in both
        // top-level token counters after restoring the original budget.
        Ok((serde_json::to_vec(value)?.len() + 16).div_ceil(3))
    };
    if reserve(&design)? > budget - 128 {
        design = json!({"partial":true,"next":"style --action resolve"});
    }
    input.budget = Some(budget.saturating_sub(reserve(&design)?).max(128));
    let mut brief = intel::dispatch(store, "brief", &input)?;
    brief["budget"] = json!(budget);
    brief["estimated_tokens"] = json!(budget);
    brief["design"] = design;
    if brief["design"]["partial"] == true {
        brief["partial"] = json!(true);
    }
    if serde_json::to_vec(&brief)?.len() > budget * 3 {
        brief.as_object_mut().unwrap().remove("design");
        brief["partial"] = json!(true);
    }
    intel::estimate(brief)
}

fn dispatch(root: &Path, command: &str, args: Value) -> Result<Value> {
    if matches!(command, "begin" | "sync" | "finish") {
        return workflow::dispatch(&Store::open(root, false)?, command, args);
    }
    if command == "onboard" {
        return onboard::dispatch(&Store::open(root, false)?, args);
    }
    if matches!(command, "asset" | "style" | "obsidian") {
        return library_request(root, command, args);
    }
    let input: Args = serde_json::from_value(args)?;
    let store = Store::open(root, command == "init")?;
    match command {
        "init" => {
            Ok(json!({"root":display_root(&store.root),"ready":true,"next":"braindead brief"}))
        }
        "doctor" => {
            let (all, warnings) = store.all(None)?;
            let stale: Vec<_> = all
                .iter()
                .filter(|e| matches!(e.status(&store.root), "changed" | "unavailable"))
                .map(|e| &e.id)
                .collect();
            let count = |scope: &str| all.iter().filter(|e| e.scope == scope).count();
            Ok(json!({
                "root":display_root(&store.root),"version":env!("CARGO_PKG_VERSION"),
                "ready":store.ready(),
                "mode":if store.ready() {"project"} else {"global-only"},
                "next":if store.ready() {"braindead brief"} else {"Run braindead init to enable project and private memories"},
                "renium":store.root.join("renium.project.jsonc").is_file(),
                "entries":all.len(),"review":stale,"warnings":warnings,
                "scopes":{"global":count("global"), "project":count("project"), "private":count("private")}
            }))
        }
        "save" | "update" => store.write(&input, command == "update"),
        "feedback" => store.feedback(
            input.id()?,
            input.vote.as_deref().context("Specify --vote")?,
        ),
        "link" | "unlink" => store.link(
            input.id()?,
            input.other.as_deref().context("Specify --other")?,
            command == "unlink",
        ),
        "review" => review::analyze(&store, input.scope.as_deref()),
        "consolidate" => review::consolidate(&store),
        "brief" if input.style.is_some() || input.component.is_some() || input.area.is_some() => {
            design_brief(&store, input)
        }
        "index" | "code" | "graph" | "source" | "brief" | "audit" | "impact" => {
            intel::dispatch(&store, command, &input)
        }
        "context" if input.budget.is_some() => intel::dispatch(&store, "brief", &input),
        "architecture" => intel::architecture::agent_view(
            &store,
            input.query.as_deref(),
            input.path.as_deref(),
            input.limit.unwrap_or(8),
        ),
        "inspect" => inspect::inspect(&store, &input),
        "plan" => {
            let idx = intel::scan(&store, false)?;
            let edges = intel::mapping::resolve(&store.root, &idx.files);
            let plan = regression::plan(&store, &idx, &edges, input.changed.as_deref())?;
            regression::page(plan, input.limit, input.offset)
        }
        "results" => {
            let limit = input.limit.unwrap_or(8);
            ensure!((1..=100).contains(&limit), "Use limit 1..100");
            runner::results(
                &store,
                input.query.as_deref(),
                limit,
                input.offset.unwrap_or_default(),
            )
        }
        "trace" => runtime::ingest(
            &store.auxiliary("runtime")?,
            input.report.as_ref().context("Provide a trace report")?,
        ),
        "timeline" => {
            let limit = input.limit.unwrap_or(12);

            intel::observations::timeline(
                &store,
                input.query.as_deref(),
                limit,
                input.offset.unwrap_or_default(),
            )
        }
        "learn" => playtest::learn(
            &store,
            input.report.context("Provide a Renium test report")?,
        ),
        "get" => Ok(store.read(input.id()?)?.view(&store.root, 8000)),
        "delete" => store.delete(input.id()?),
        "list" | "context" | "search" => recall::recall(&store, command, &input),
        _ => bail!("Unknown command"),
    }
}

// Read the shared command definitions directly from the Renium manifest.
#[derive(Deserialize)]
struct Definition<'a> {
    description: &'a str,
    #[serde(default, borrow)]
    arguments: Vec<Parameter<'a>>,
}
#[derive(Deserialize)]
struct Parameter<'a> {
    name: &'a str,
    description: &'a str,
    #[serde(default)]
    required: bool,
    #[serde(rename = "type")]
    ty: &'a str,
}
#[derive(Deserialize)]
struct Manifest<'a> {
    #[serde(borrow)]
    commands: BTreeMap<&'a str, Definition<'a>>,
}
fn flag(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .help(help)
}
fn cli() -> Command {
    let manifest: Manifest<'static> =
        serde_json::from_str(include_str!("../renium-plugin.json")).unwrap();
    let mut cli = Command::new("braindead")
        .version(env!("CARGO_PKG_VERSION"))
        .about(env!("CARGO_PKG_DESCRIPTION"))
        .subcommand_required(true)
        .arg(
            Arg::new("root")
                .long("root")
                .global(true)
                .value_parser(clap::value_parser!(PathBuf))
                .help("Start in this game directory"),
        )
        .arg(
            flag(
                "json",
                "Wrap trace-module in JSON. Data commands already use JSON",
            )
            .global(true),
        )
        .subcommand(Command::new("plugin").hide(true))
        .subcommand(
            Command::new("setup")
                .about("Preview local agent hooks for an explicit absolute --root")
                .arg(
                    Arg::new("host")
                        .long("host")
                        .required(true)
                        .value_parser(["claude", "codex"]),
                )
                .arg(flag(
                    "apply",
                    "Initialize this game and install or update the selected hooks",
                ))
                .arg(flag(
                    "status",
                    "Check existing settings and local activity without writing",
                ))
                .arg(flag(
                    "remove",
                    "Remove only managed hooks for this host and game",
                ))
                .group(clap::ArgGroup::new("action").args(["apply", "status", "remove"]))
                .arg(
                    flag(
                        "agents",
                        "Also plan or install instructions in AGENTS.md and CLAUDE.md",
                    )
                    .conflicts_with_all(["status", "remove"]),
                ),
        )
        .subcommand(
            Command::new("hook")
                .about("Handle a local agent hook on stdin for an explicit absolute --root")
                .arg(
                    Arg::new("host")
                        .long("host")
                        .required(true)
                        .value_parser(["claude", "codex"]),
                )
                .arg(flag(
                    "setup",
                    "Print the hook configuration without installing it",
                )),
        )
        .subcommand(
            Command::new("consolidate")
                .about("Show duplicate entries grouped automatically in search and context"),
        )
        .subcommand(
            Command::new("trace")
                .about("Import a JSON trace or Renium report from stdin into private storage"),
        )
        .subcommand(
            Command::new("trace-module")
                .about("Write the optional Luau instrumentation module to stdout"),
        )
        .subcommand(Command::new("learn").about("Read a Renium test report as JSON from stdin"))
        .subcommand(
            Command::new("regress")
                .about("Preview tests or explicitly run the selected checks in Renium")
                .arg(flag("run", "Start Renium playtests in this trusted game"))
                .arg(Arg::new("changed").long("changed").value_name("PATH")),
        )
        .subcommand(
            Command::new("test")
                .about("Run rbx test and learn from its result")
                .arg(flag(
                    "trace",
                    "Collect optional Braindead trace exports from the server and first client",
                ))
                .arg(Arg::new("verify").long("verify").value_name("ID").help(
                    "Vote helpful for this memory only when the targeted Renium check passes",
                ))
                .arg(
                    Arg::new("flags")
                        .last(true)
                        .num_args(0..)
                        .value_parser(clap::value_parser!(std::ffi::OsString))
                        .help("Arguments after -- go to rbx test"),
                ),
        )
        .subcommand(Command::new("mcp").about("Serve memory tools over MCP stdio"))
        .subcommand(
            Command::new("delete")
                .about("Permanently remove a memory")
                .arg(Arg::new("id").long("id").required(true))
                .arg(flag("yes", "Confirm deletion").required(true)),
        );
    for (name, def) in manifest.commands {
        let mut sub = Command::new(name).about(def.description);
        for p in def.arguments {
            let mut arg = Arg::new(p.name)
                .long(p.name)
                .help(p.description)
                .required(p.required);
            if p.ty == "boolean" {
                arg = arg.action(ArgAction::SetTrue);
            } else if p.ty == "integer" {
                arg = arg.value_parser(clap::value_parser!(usize));
            }
            if p.name == "kind" {
                arg = arg.value_parser(store::KINDS);
            } else if p.name == "vote" && name == "inspect" {
                arg = arg.value_parser(["helpful", "unhelpful", "unrated", "mixed"]);
            } else if p.name == "status" {
                arg = arg.value_parser(["changed", "unchanged", "unavailable", "unlinked"]);
            } else if p.name == "vote" {
                arg = arg.value_parser(["helpful", "unhelpful", "reset"]);
            } else if p.name == "action" && name == "onboard" {
                arg = arg.value_parser(["preview", "apply", "refresh", "status"]);
            } else if p.name == "scope" && name == "obsidian" {
                arg = arg.value_parser(["private", "project"]);
            } else if p.name == "scope" {
                arg = arg.value_parser(["project", "private", "global"]);
            }
            sub = sub.arg(arg);
        }
        if name == "init" {
            sub = sub.arg(flag(
                "agents",
                "Install or refresh unmodified Braindead instructions in AGENTS.md and CLAUDE.md",
            ));
        }
        cli = cli.subcommand(sub);
    }
    cli
}

fn execute(args: &clap::ArgMatches) -> Result<ExitCode> {
    let (name, sub) = args.subcommand().unwrap();
    if name == "plugin" {
        return Ok(plugin::run());
    }
    if matches!(name, "hook" | "setup") {
        let root = args
            .get_one::<PathBuf>("root")
            .filter(|root| root.is_absolute())
            .with_context(|| format!("Specify an absolute --root for {name}"))?;
        let host = sub.get_one::<String>("host").unwrap();
        let output = if name == "setup" {
            let action = ["apply", "status", "remove"]
                .into_iter()
                .find(|key| sub.get_flag(key))
                .unwrap_or("preview");
            setup::run(root, host, action, sub.get_flag("agents"))?
        } else {
            hook::run(root, host, sub.get_flag("setup"))?
        };
        println!("{output}");
        return Ok(ExitCode::SUCCESS);
    }
    let root = args
        .get_one::<PathBuf>("root")
        .cloned()
        .unwrap_or(std::env::current_dir()?);
    if name == "regress" {
        let changed = sub.get_one::<String>("changed");
        if !sub.get_flag("run") {
            println!("{}", dispatch(&root, "plan", json!({"changed":changed}))?);
            return Ok(ExitCode::SUCCESS);
        }
        let result = runner::run(&Store::open(&root, false)?, changed.map(String::as_str))?;
        println!("{result}");
        return Ok(
            if result["passed"] == true || result["accept"] == "no_tests" {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            },
        );
    }
    if name == "trace-module" {
        let module = include_str!("../instrumentation/Trace.luau");
        if args.get_flag("json") {
            println!("{}", json!({"module":module}));
        } else {
            print!("{module}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if name == "test" {
        let flags: Vec<_> = sub
            .get_many::<std::ffi::OsString>("flags")
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        return playtest::run(
            &Store::open(&root, false)?,
            &flags,
            sub.get_flag("trace"),
            sub.get_one::<String>("verify").map(String::as_str),
        );
    }
    if name == "mcp" {
        let project = Store::open(&root, false)?;
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?
            .block_on(mcp::serve(project.root))?;
        return Ok(ExitCode::SUCCESS);
    }
    let mut input = json!({});
    if matches!(name, "learn" | "trace") {
        use std::io::Read;
        const MAX_REPORT: u64 = 8 * 1024 * 1024;
        let mut bytes = Vec::new();
        std::io::stdin()
            .lock()
            .take(MAX_REPORT + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_REPORT,
            "Test report exceeds 8 MiB"
        );
        input["report"] =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .context("Expected a JSON test report on stdin")?;
    }
    for arg in sub.ids() {
        let key = arg.as_str();
        match key {
            "root" | "json" | "yes" | "agents" => continue,
            "limit" | "offset" | "line" | "depth" | "budget" => {
                input[key] = json!(sub.get_one::<usize>(key))
            }
            "rebuild" => input[key] = json!(sub.get_flag(key)),
            _ => input[key] = json!(sub.get_one::<String>(key)),
        }
    }
    let mut output = dispatch(&root, name, input)?;
    if name == "init" && sub.get_flag("agents") {
        install_guides(&Store::open(&root, false)?.root)?;
        output["guides"] = json!(["AGENTS.md", "CLAUDE.md"]);
    }
    println!("{output}");
    Ok(ExitCode::SUCCESS)
}
fn error_code(err: &anyhow::Error) -> &'static str {
    if err.is::<store::MissingMemory>() {
        "not_found"
    } else if err.is::<store::RevisionConflict>() {
        "revision_conflict"
    } else {
        "request_failed"
    }
}

// A hook host can treat exit 2 as an instruction to block the prompt.
// On parse failure there are no ArgMatches, so skip only the global flags
// that can precede a command. A root or query called "hook" is just data.
fn usage_exit_code() -> i32 {
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--root" {
            args.next();
        } else if arg != "--json" && !arg.as_encoded_bytes().starts_with(b"--root=") {
            return if arg == "hook" { 1 } else { 2 };
        }
    }
    2
}

fn main() -> ExitCode {
    let args = cli().try_get_matches().unwrap_or_else(|err| {
        if !err.use_stderr() {
            // --help and --version stay human-readable on stdout.
            err.exit()
        }
        let message = if err.kind() == clap::error::ErrorKind::MissingSubcommand {
            "Specify a command. Run braindead --help to list them.".to_owned()
        } else {
            // Keep the argument names but omit clap's usage and help sections.
            let text = err.to_string();
            let first = text.split("\n\n").next().unwrap_or_default();
            let first = first.strip_prefix("error: ").unwrap_or(first);
            first.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        eprintln!("{}", json!({"code":"invalid_arguments","message":message}));
        std::process::exit(usage_exit_code())
    });
    execute(&args).unwrap_or_else(|e| {
        eprintln!(
            "{}",
            json!({"code":error_code(&e),"message":format!("{e:#}")})
        );
        ExitCode::FAILURE
    })
}
