mod config;
mod mcp;
mod report;
mod tokens;

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, ValueEnum};

use crate::config::{load_from_path, load_from_reader, ServerSpec};
use crate::report::{print_json, print_table, SortBy};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SortArg {
    Tokens,
    Tools,
    Name,
}

impl From<SortArg> for SortBy {
    fn from(s: SortArg) -> Self {
        match s {
            SortArg::Tokens => SortBy::Tokens,
            SortArg::Tools => SortBy::Tools,
            SortArg::Name => SortBy::Name,
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "mcp-token-diff",
    version,
    about = "Measure how many context tokens your MCP servers add before your agent reasons",
    long_about = "Reads an MCP config with a 'mcpServers' object (Claude Code, Cursor, Codex, Hermes JSON),\n\
connects to each stdio or Streamable HTTP server, runs initialize -> initialized -> tools/list\n\
(plus resources/list and prompts/list when the server advertises those capabilities) and estimates\n\
how many context tokens the definitions consume.\n\n\
Token estimation: by default uses a documented heuristic of ~4 characters per token over the compact\n\
JSON of each definition (UTF-8 characters, rounded up). Pass --exact to count with the cl100k_base\n\
tiktoken tokenizer instead."
)]
struct Cli {
    /// Path to MCP config JSON (or '-' for stdin; also defaults to stdin when omitted).
    #[arg(value_name = "CONFIG")]
    config: Option<PathBuf>,

    /// Context budget used to compute % of budget consumed.
    #[arg(long, default_value_t = 200_000)]
    budget: u64,

    /// Use real tokenizer (cl100k_base) instead of the ~4 chars/token heuristic.
    #[arg(long)]
    exact: bool,

    /// Output machine-readable JSON instead of a table.
    #[arg(long)]
    json: bool,

    /// Only measure the named server (can be repeated).
    #[arg(long = "only", value_name = "SERVER")]
    only: Vec<String>,

    /// Sort rows by tokens, tools, or server name.
    #[arg(long, value_enum, default_value_t = SortArg::Tokens)]
    sort: SortArg,

    /// Per-server request timeout in seconds.
    #[arg(long, default_value_t = 30)]
    timeout: u64,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let config_res = match cli.config {
        Some(ref p) if p.as_os_str() != "-" => load_from_path(p),
        _ => {
            let mut buf = Vec::new();
            match io::stdin().read_to_end(&mut buf) {
                Ok(_) => load_from_reader(&buf[..]),
                Err(e) => Err(format!("failed reading config from stdin: {e}")),
            }
        }
    };

    let mut specs = match config_res {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    if !cli.only.is_empty() {
        specs.retain(|s| cli.only.contains(&s.name));
        if specs.is_empty() {
            eprintln!("error: no servers matched --only {:?}", cli.only);
            return ExitCode::from(2);
        }
    }

    let timeout = Duration::from_secs(cli.timeout);
    let reports: Vec<_> = specs
        .iter()
        .map(|s: &ServerSpec| mcp::probe_server(s, cli.exact, timeout, cli.budget))
        .collect();

    let failed = reports.iter().any(|r| !r.ok);
    if cli.json {
        print_json(&reports, cli.budget, cli.exact);
    } else {
        print_table(&reports, cli.budget, cli.exact, cli.sort.into());
    }

    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
