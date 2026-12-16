//! Renium plugin protocol 1. Each process receives a single JSON line.
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

const PROTOCOL: u32 = 1;
const MAX_BYTES: u64 = 1024 * 1024;
const MANIFEST: &str = include_str!("../renium-plugin.json");

#[derive(Deserialize)]
struct Invocation {
    protocol: u32,
    command: String,
    arguments: Value,
    context: ProjectContext,
}

#[derive(Deserialize)]
struct ProjectContext {
    workspace: PathBuf,
    project: Option<PathBuf>,
}

impl ProjectContext {
    fn root(self) -> Result<PathBuf> {
        let Some(config) = self.project else {
            return Ok(self.workspace);
        };
        let mut path = self.workspace.join(config);
        ensure!(path.pop(), "Expected a Renium project configuration path");
        Ok(path)
    }
}

fn receive(reader: impl BufRead) -> Result<Invocation> {
    let mut line = Vec::new();
    let size = reader.take(MAX_BYTES + 1).read_until(b'\n', &mut line)?;
    ensure!(size as u64 <= MAX_BYTES, "Renium request exceeds 1 MiB");
    let request: Invocation = serde_json::from_slice(&line).context("Invalid Renium request")?;
    ensure!(
        request.protocol == PROTOCOL,
        "Unsupported Renium protocol {}",
        request.protocol
    );
    let manifest: crate::Manifest<'_> = serde_json::from_str(MANIFEST)?;
    let command = manifest
        .commands
        .get(request.command.as_str())
        .context("Unknown Braindead plugin command")?;
    let arguments = request
        .arguments
        .as_object()
        .context("Expected an argument object")?;
    // Dispatch uses a shared argument type. Never silently drop a filter
    // such as scope on a command that does not support it.
    for key in arguments.keys() {
        ensure!(
            command.arguments.iter().any(|arg| arg.name == key),
            "Unsupported argument for {}: {key}",
            request.command
        );
    }
    Ok(request)
}

pub fn run() -> ExitCode {
    let result = receive(io::stdin().lock()).and_then(|request| {
        crate::dispatch(
            &request.context.root()?,
            &request.command,
            request.arguments,
        )
    });
    let mut reply = json!({"protocol": PROTOCOL, "ok": result.is_ok()});
    let status = match result {
        Ok(data) => {
            reply["result"] = data;
            ExitCode::SUCCESS
        }
        Err(err) => {
            reply["code"] = json!(crate::error_code(&err));
            reply["error"] = Value::String(format!("{err:#}"));
            ExitCode::FAILURE
        }
    };
    if writeln!(io::stdout().lock(), "{reply}").is_err() {
        return ExitCode::FAILURE;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(protocol: u32, command: &str) -> String {
        json!({
            "protocol": protocol, "command": command, "arguments": {},
            "context": {"workspace": "games", "project": "demo/renium.project.jsonc"},
            "timeoutSeconds": 20
        })
        .to_string()
    }

    #[test]
    fn uses_selected_project_and_reads_only_one_line() {
        let input = format!("{}\nignored", request(1, "context"));
        let selected = receive(input.as_bytes()).unwrap().context.root().unwrap();
        assert_eq!(selected, PathBuf::from("games").join("demo"));
    }

    #[test]
    fn uses_workspace_when_renium_has_no_explicit_project() {
        let context = ProjectContext {
            workspace: PathBuf::from("games/demo/src"),
            project: None,
        };
        assert_eq!(context.root().unwrap(), PathBuf::from("games/demo/src"));
    }

    #[test]
    fn workflow_commands_reject_unexpected_arguments_before_dispatch() {
        for (command, field) in [("begin", "data"), ("sync", "query"), ("finish", "root")] {
            let mut input: Value = serde_json::from_str(&request(1, command)).unwrap();
            input["arguments"][field] = json!("unexpected");
            let result = receive(input.to_string().as_bytes());
            assert!(result.err().unwrap().to_string().contains(field));
        }
        assert!(receive(request(1, "hook").as_bytes()).is_err());
    }

    #[test]
    fn rejects_unsupported_protocol_and_commands_outside_manifest() {
        assert!(receive(request(2, "context").as_bytes()).is_err());
        assert!(receive(request(1, "delete").as_bytes()).is_err());
        let mut oversized = request(1, "context").into_bytes();
        oversized.resize(MAX_BYTES as usize + 1, b' ');
        assert!(receive(oversized.as_slice()).is_err());
    }
}
