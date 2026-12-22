//! A Model Context Protocol server: one JSON-RPC message per line on stdin and stdout.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};

use crate::graph::{self, Graph};
use crate::{index, render};

const PROTOCOL: &str = "2025-06-18";

const INSTRUCTIONS: &str = "What calls what, and what uses which variable, in a BYOND DM (DreamMaker) \
codebase. Use it instead of text search to find what calls a proc, what a proc calls, what reads or sets \
a variable, and what a change could affect: it knows each variable's declared type, follows overrides \
and ..(), and expands macros. Procs are named like /mob/living/death, or /proc/foo for a global one, and \
variables like /mob/living/health, or /var/foo for a global one. Each answer starts with the folder it is about; when \
you work in another checkout, such as a git worktree, pass it as project. It doesn't cover \
defines, maps, TGUI, or which handler an event runs, so use text search for those, and before calling \
anything unused. It updates itself when the source changes, so the first answer after an edit takes a few \
seconds.";

/// `start` is the .dme and database to use when a call doesn't name a project, or why there is none.
pub fn serve(start: Result<(PathBuf, PathBuf)>) -> Result<()> {
    let mut server = Server { start, graph: None };
    let mut stdout = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.message(&line) {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

struct Server {
    start: Result<(PathBuf, PathBuf)>,
    /// The graph of the last answer. Another project's is loaded again when it's asked for.
    graph: Option<Graph>,
}

impl Server {
    fn message(&mut self, line: &str) -> Option<Value> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return Some(error(Value::Null, -32700, "not valid JSON"));
        };
        // A message without an id is a notification, and gets no answer.
        let id = message.get("id")?.clone();
        let params = &message["params"];
        let result = match message["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or(PROTOCOL),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "dreamgraph", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            }),
            Some("ping") => json!({}),
            Some("tools/list") => json!({"tools": tools(self.start.as_ref().ok())}),
            Some("tools/call") => {
                let name = params["name"].as_str().unwrap_or_default();
                let (text, failed) = match self.call(name, &params["arguments"]) {
                    Ok(text) => (text, false),
                    Err(e) => (format!("{e:#}"), true),
                };
                json!({"content": [{"type": "text", "text": text}], "isError": failed})
            },
            _ => return Some(error(id, -32601, "unknown method")),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn call(&mut self, tool: &str, args: &Value) -> Result<String> {
        let text = |key: &str| {
            args[key]
                .as_str()
                .with_context(|| format!("{key} is missing"))
        };
        let number = |key: &str, default| args[key].as_u64().map_or(default, |n| n as usize);
        let flag = |key: &str| args[key].as_bool().unwrap_or(false);

        let graph = self.graph(args["project"].as_str())?;
        let answer = match tool {
            "search" => render::search(graph, text("text")?, number("limit", 20))?,
            "show" => render::show(graph, &graph.find(text("proc")?)?, flag("source")),
            "callers" => render::callers(
                graph,
                &graph.find(text("proc")?)?,
                args["within"].as_str(),
                flag("direct"),
                number("limit", 60),
            ),
            "uses" => render::uses(
                graph,
                text("var")?,
                args["within"].as_str(),
                flag("changes"),
                number("limit", 60),
            )?,
            "callees" => render::callees(
                graph,
                &graph.find(text("proc")?)?,
                flag("builtins"),
                number("limit", 60),
            ),
            "impact" => render::impact(
                graph,
                &graph.find(text("proc")?)?,
                number("depth", 2).clamp(1, 10),
                number("limit", 15),
            ),
            "status" => render::status(graph)?,
            _ => bail!("there is no tool named {tool}"),
        };
        let mut out = format!("In {}:\n{answer}", graph.root().display());
        if let Some(note) = render::errors(graph) {
            out += "\n";
            out += &note;
        }
        Ok(out)
    }

    fn graph(&mut self, project: Option<&str>) -> Result<&Graph> {
        let (dme, db) = match (project, &self.start) {
            (Some(project), start) => {
                let dme = index::find_dme(Path::new(project))?;
                match start {
                    // The database may have been set with --db.
                    Ok((same, db)) if *same == dme => (dme, db.clone()),
                    _ => (dme.clone(), index::default_db(&dme)),
                }
            },
            (None, Ok((dme, db))) => (dme.clone(), db.clone()),
            (None, Err(e)) => bail!("{e:#}. Pass the folder of the codebase as project"),
        };
        let loaded = self.graph.take().filter(|graph| graph.dme == dme);
        let graph = graph::fresh(&dme, &db, loaded)?;
        Ok(self.graph.insert(graph))
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tools(start: Option<&(PathBuf, PathBuf)>) -> Value {
    let project = json!({
        "type": "string",
        "description": match start.and_then(|(dme, _)| dme.parent()) {
            Some(folder) => format!("The folder of the codebase to look in, such as a git worktree. Default: {}", folder.display()),
            None => "The folder of the codebase to look in.".to_owned(),
        },
    });
    let proc = json!({
        "type": "string",
        "description": "Like /mob/living/death, or /proc/foo for a global proc. A bare name works if only one type declares it.",
    });
    let limit = json!({"type": "integer", "description": "How many rows to list."});
    let tool = |name: &str, description: &str, mut properties: Value, required: &[&str]| {
        properties["project"] = project.clone();
        let mut required = required.to_vec();
        if start.is_none() {
            required.push("project");
        }
        json!({
            "name": name,
            "description": description,
            "inputSchema": {"type": "object", "properties": properties, "required": required},
            "annotations": {"readOnlyHint": true},
        })
    };
    json!([
        tool(
            "search",
            "Find DM types, procs and variables by part of their name or path.",
            json!({"text": {"type": "string"}, "limit": limit}),
            &["text"],
        ),
        tool(
            "show",
            "Show a proc: where it is, its arguments, what it overrides and what overrides it. With source, also its code with line numbers.",
            json!({"proc": proc, "source": {"type": "boolean"}}),
            &["proc"],
        ),
        tool(
            "callers",
            "List every place that calls or names a proc, by file and line. Calls on a parent type, which reach it only for some objects, are marked with ~. Calls it can't place are listed last.",
            json!({
                "proc": proc,
                "within": {"type": "string", "description": "Only code under this type (/mob/living) or folder (code/modules/mob)."},
                "direct": {"type": "boolean", "description": "Leave out the calls marked with ~."},
                "limit": limit,
            }),
            &["proc"],
        ),
        tool(
            "uses",
            "List every place that reads or sets a variable, by file and line, and the types that start with another value. Uses it can't place are listed last.",
            json!({
                "var": {"type": "string", "description": "Like /mob/living/health, or /var/foo for a global one. A bare name works if only one type declares it. On a subtype, it leaves out code for other subtypes."},
                "within": {"type": "string", "description": "Only code under this type (/mob/living) or folder (code/modules/mob)."},
                "changes": {"type": "boolean", "description": "Leave out the places that only read it."},
                "limit": limit,
            }),
            &["var"],
        ),
        tool(
            "callees",
            "List what a proc calls, and how many overrides each call may run instead.",
            json!({
                "proc": proc,
                "builtins": {"type": "boolean", "description": "Include BYOND's own procs."},
                "limit": limit,
            }),
            &["proc"],
        ),
        tool(
            "impact",
            "Show what a change to a proc could affect: the procs that can end up calling it, by distance and folder.",
            json!({
                "proc": proc,
                "depth": {"type": "integer", "description": "How many calls away to look. Default 2."},
                "limit": limit,
            }),
            &["proc"],
        ),
        tool(
            "status",
            "Show the size of the graph and the extra defines it was built with.",
            json!({}),
            &[],
        ),
    ])
}
