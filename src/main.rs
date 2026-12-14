mod dashboard;
mod inspect;
mod intel;
mod mcp;
mod playtest;
mod plugin;
mod recall;
mod regression;
mod review;
mod runner;
mod runtime;
mod store;

use anyhow::{Context, Result, bail, ensure};
use clap::{Arg, ArgAction, Command};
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

fn dispatch(root: &Path, command: &str, args: Value) -> Result<Value> {
    let input: Args = serde_json::from_value(args)?;
    let store = Store::open(root, command == "init")?;
    match command {
        "init" => {
            Ok(json!({"root":display_root(&store.root),"ready":true,"next":"braindead context"}))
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
                "next":if store.ready() {"braindead context"} else {"Run braindead init to enable project and private memories"},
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
        .arg_required_else_help(true)
        .arg(
            Arg::new("root")
                .long("root")
                .global(true)
                .value_parser(clap::value_parser!(PathBuf))
                .help("Start in this game directory"),
        )
        .arg(flag("json", "Print machine-readable JSON").global(true))
        .subcommand(Command::new("plugin").hide(true))
        .subcommand(
            Command::new("consolidate")
                .about("Show duplicate entries grouped automatically in search and context"),
        )
        .subcommand(
            Command::new("dashboard")
                .hide(true)
                .about("Legacy local viewer retained for compatibility")
                .arg(
                    Arg::new("scope")
                        .long("scope")
                        .value_parser(["project", "private", "global"]),
                ),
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

fn install_guides(root: &Path) -> Result<()> {
    use std::{fs, io::Write};
    const GUIDE: &str = include_str!("../docs/agent-instructions.md");
    const PREVIOUS: &[&str] = &[
        include_str!("../tests/fixtures/agent-v010.md"),
        include_str!("../tests/fixtures/agent-v020.md"),
        include_str!("../tests/fixtures/agent-v030.md"),
        include_str!("../tests/fixtures/agent-v040.md"),
        include_str!("../tests/fixtures/agent-v050.md"),
    ];
    let mut pending = Vec::new();
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let file = root.join(name);
        ensure!(
            !file.is_symlink() && (!file.exists() || file.is_file()),
            "Refusing to edit linked or special file {name}"
        );
        let contents = if file.try_exists()? {
            fs::read_to_string(&file)?
        } else {
            String::new()
        };
        let next = if let Some(start) = contents.find("<!-- braindead:memory -->") {
            // Replace only the original generated block. Preserve local customization.
            let marker = "<!-- /braindead:memory -->";
            let Some(end) = contents[start..].find(marker) else {
                continue;
            };
            let end = start + end + marker.len();
            let existing = contents[start..end].replace("\r\n", "\n");
            if !PREVIOUS.iter().any(|guide| guide.trim() == existing) {
                continue;
            }
            format!("{}{}{}", &contents[..start], GUIDE.trim(), &contents[end..])
        } else {
            format!("{contents}\n\n{}\n", GUIDE.trim())
        };
        if next != contents {
            pending.push((file, next));
        }
    }
    for (file, next) in pending {
        let mut tmp = tempfile::NamedTempFile::new_in(root)?;
        tmp.write_all(next.as_bytes())?;
        if file.try_exists()? {
            tmp.as_file()
                .set_permissions(fs::metadata(&file)?.permissions())?;
        }
        tmp.persist(file)?;
    }
    Ok(())
}

fn execute(args: &clap::ArgMatches) -> Result<ExitCode> {
    let (name, sub) = args.subcommand().unwrap();
    if name == "plugin" {
        return Ok(plugin::run());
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
    if name == "dashboard" {
        dashboard::run(
            &Store::open(&root, false)?,
            sub.get_one::<String>("scope").map(String::as_str),
        )?;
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
    if args.get_flag("json")
        || output.get("estimated_tokens").is_some()
        || matches!(name, "results" | "inspect" | "architecture" | "plan")
    {
        println!("{output}");
    } else if let Some(results) = output["results"].as_array() {
        println!(
            "Braindead  ·  {} of {} memories",
            results.len(),
            output["total"]
        );
        for v in results {
            println!(
                "\n{}  [{}/{}]  {}",
                v["title"].as_str().unwrap(),
                v["scope"].as_str().unwrap(),
                v["kind"].as_str().unwrap(),
                v["id"].as_str().unwrap()
            );
            if let Some(path) = v["path"].as_str() {
                println!("  {path}  ({})", v["source_status"].as_str().unwrap());
            }
            if v["helpful"].as_u64().unwrap_or(0) > 0 || v["unhelpful"].as_u64().unwrap_or(0) > 0 {
                println!("  {} helpful, {} unhelpful", v["helpful"], v["unhelpful"]);
            }
            if let Some(links) = v["links"].as_array().filter(|l| !l.is_empty()) {
                println!(
                    "  Related: {}",
                    links
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            println!("  {}", v["text"].as_str().unwrap());
        }
        for msg in output["warnings"].as_array().unwrap() {
            eprintln!("{}", msg.as_str().unwrap());
        }
    } else {
        println!("{}", serde_json::to_string_pretty(&output)?);
    }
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

fn main() -> ExitCode {
    let args = cli().try_get_matches().unwrap_or_else(|err| {
        if err.use_stderr() && std::env::args_os().skip(1).take_while(|x| x!="--").any(|x| x=="--json") {
            eprintln!("{}",json!({"code":"invalid_arguments","message":err.to_string().lines().next().unwrap_or("Invalid arguments")}));
            std::process::exit(2)
        }
        err.exit()
    });
    execute(&args).unwrap_or_else(|e| {
        if args.get_flag("json") {
            eprintln!(
                "{}",
                json!({"code":error_code(&e),"message":format!("{e:#}")})
            );
        } else {
            eprintln!("braindead: {e:#}");
        }
        ExitCode::FAILURE
    })
}
