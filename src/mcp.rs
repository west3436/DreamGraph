//! A Model Context Protocol server: one JSON-RPC message per line on stdin and stdout.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};

use crate::graph::{self, Graph};
use crate::render;

const PROTOCOL: &str = "2025-06-18";

const INSTRUCTIONS: &str = "The call graph of a BYOND DM (DreamMaker) codebase. Use it instead of text \
search to find what calls a proc, what a proc calls, and what a change could affect: it knows each \
variable's declared type, follows overrides and ..(), and expands macros. Procs are named like \
/mob/living/death, or /proc/foo for a global one. It doesn't see calls made by name in a string, such \
as call(x, \"name\")(), or which handler an event runs. It updates itself when the source changes, so \
the first answer after an edit takes a few seconds.";

pub fn serve(dme: &Path, db: &Path) -> Result<()> {
    let mut server = Server {
        dme: dme.to_owned(),
        db: db.to_owned(),
        graph: None,
    };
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
    dme: PathBuf,
    db: PathBuf,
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
            Some("tools/list") => json!({"tools": tools()}),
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

        let graph = self.graph()?;
        let mut out = match tool {
            "search" => render::search(graph, text("text")?, number("limit", 20)),
            "show" => render::show(graph, &graph.find(text("proc")?)?, flag("source")),
            "callers" => render::callers(
                graph,
                &graph.find(text("proc")?)?,
                args["within"].as_str(),
                flag("direct"),
                number("limit", 60),
            ),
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
            "status" => render::status(graph),
            _ => bail!("there is no tool named {tool}"),
        };
        if let Some(note) = render::errors(graph) {
            out += "\n";
            out += &note;
        }
        Ok(out)
    }

    fn graph(&mut self) -> Result<&Graph> {
        let graph = graph::fresh(&self.dme, &self.db, self.graph.take())?;
        Ok(self.graph.insert(graph))
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tools() -> Value {
    let proc = json!({
        "type": "string",
        "description": "Like /mob/living/death, or /proc/foo for a global proc. A bare name works if only one type declares it.",
    });
    let limit = json!({"type": "integer", "description": "How many rows to list."});
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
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
            "Find DM types and procs by part of their name or path.",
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
            "List every place that calls or names a proc, by file and line. Calls on a parent type, which reach it only for some objects, are marked with ~.",
            json!({
                "proc": proc,
                "within": {"type": "string", "description": "Only code under this type (/mob/living) or folder (code/modules/mob)."},
                "direct": {"type": "boolean", "description": "Leave out the calls marked with ~."},
                "limit": limit,
            }),
            &["proc"],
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
