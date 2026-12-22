//! DreamGraph: what calls what, and what uses which variable, in a BYOND DM codebase.

mod graph;
mod index;
mod mcp;
mod render;
mod vars;
mod walk;

use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use anyhow::Result;
use clap::{Parser, Subcommand};

use graph::Graph;

/// Shows who calls what, and what uses which variable, in a BYOND DM codebase.
///
/// Name a proc as /mob/living/death, /proc/foo for a global one, or just death if only one
/// type declares it. Variables work the same way: /mob/living/health, /var/foo or health.
/// In Git Bash leave off the first slash, or it turns into a Windows path.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// The .dme, or a folder in its project [default: the current folder]
    #[arg(long, global = true, value_name = "PATH")]
    project: Option<PathBuf>,
    /// Where the graph is kept [default: .dreamgraph beside the .dme]
    #[arg(long, global = true, value_name = "FILE")]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build the graph again. The other commands do this by themselves when the source
    /// changed, so this is only needed to set or clear the extra defines
    Index {
        /// Define a macro, as in -D OPENDREAM. Repeatable
        #[arg(short = 'D', long = "define", value_name = "NAME[=VALUE]")]
        defines: Vec<String>,
    },
    /// Find types, procs and variables by part of their name
    Search {
        text: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show a proc's arguments, what it overrides and what overrides it
    Show {
        proc: String,
        /// Print its source too
        #[arg(long)]
        source: bool,
    },
    /// List what calls a proc
    Callers {
        proc: String,
        /// Only code under this type (/mob/living) or folder (code/modules/mob)
        #[arg(long, value_name = "TYPE|FOLDER")]
        within: Option<String>,
        /// Leave out calls on a parent type, which only reach it for some objects
        #[arg(long)]
        direct: bool,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    /// List what reads and sets a variable
    Uses {
        var: String,
        /// Only code under this type (/mob/living) or folder (code/modules/mob)
        #[arg(long, value_name = "TYPE|FOLDER")]
        within: Option<String>,
        /// Leave out the places that only read it
        #[arg(long)]
        changes: bool,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    /// List what a proc calls
    Callees {
        proc: String,
        /// Include BYOND's own procs
        #[arg(long)]
        builtins: bool,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    /// Show what a change to a proc could affect
    Impact {
        proc: String,
        /// How many calls away to look
        #[arg(long, default_value_t = 2)]
        depth: usize,
        /// How many procs to list for each step
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },
    /// Show the size of the graph and the extra defines it was built with
    Status,
    /// Serve these lookups to a coding agent over MCP, on stdin and stdout
    Mcp,
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dreamgraph: {e:#}");
            ExitCode::FAILURE
        },
    }
}

fn run(args: Args) -> Result<()> {
    let named = args.project.is_some();
    let project = args.project.unwrap_or_else(|| PathBuf::from("."));
    let dme = index::find_dme(&project);
    if let (Command::Mcp, false, Err(_)) = (&args.command, named, &dme) {
        // Each call can still name a project.
        return mcp::serve(dme.map(|dme| (dme, PathBuf::new())));
    }
    let dme = dme?;
    let db = args.db.unwrap_or_else(|| index::default_db(&dme));

    let graph = match &args.command {
        Command::Mcp => return mcp::serve(Ok((dme, db))),
        Command::Index { defines } => {
            let start = Instant::now();
            index::build(&dme, &db, defines)?;
            eprintln!("Built in {:.1} s", start.elapsed().as_secs_f32());
            Graph::load(&db)?
        },
        _ => graph::fresh(&dme, &db, None)?,
    };
    let answer = match &args.command {
        Command::Search { text, limit } => render::search(&graph, text, *limit)?,
        Command::Show { proc, source } => render::show(&graph, &graph.find(proc)?, *source),
        Command::Callers {
            proc,
            within,
            direct,
            limit,
        } => {
            let found = graph.find(proc)?;
            render::callers(&graph, &found, within.as_deref(), *direct, *limit)
        },
        Command::Uses {
            var,
            within,
            changes,
            limit,
        } => render::uses(&graph, var, within.as_deref(), *changes, *limit)?,
        Command::Callees {
            proc,
            builtins,
            limit,
        } => render::callees(&graph, &graph.find(proc)?, *builtins, *limit),
        Command::Impact { proc, depth, limit } => {
            render::impact(&graph, &graph.find(proc)?, *depth, *limit)
        },
        Command::Index { .. } | Command::Status | Command::Mcp => render::status(&graph)?,
    };
    // The reader may stop early, as in `dreamgraph callers foo | head`.
    match std::io::stdout().write_all(answer.as_bytes()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => return Err(e.into()),
        _ => {},
    }
    if let Some(note) = render::errors(&graph) {
        eprint!("\n{note}");
    }
    Ok(())
}
