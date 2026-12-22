//! Answers as text. The command line and the MCP server both print these.

use std::collections::BTreeMap;
use std::fmt::Write;

use crate::graph::{Edge, Found, Graph, ProcId};
use crate::walk::Kind;

fn count(n: usize, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

fn header(graph: &Graph, found: &Found) -> String {
    let mut out = String::new();
    if let Some(note) = &found.note {
        let _ = writeln!(out, "{note}");
    }
    let _ = writeln!(out, "{}  {}", graph.label(found.id), graph.place(found.id));
    out
}

fn more(out: &mut String, total: usize, shown: usize) {
    if total > shown {
        let _ = writeln!(out, "... and {} more", total - shown);
    }
}

pub fn search(graph: &Graph, text: &str, limit: usize) -> String {
    let (types, procs) = graph.search(text, limit);
    let mut out = String::new();
    if types.is_empty() && procs.is_empty() {
        let _ = writeln!(out, "No type or proc has {text:?} in its name.");
    }
    if !procs.is_empty() {
        let _ = writeln!(out, "Procs:");
        for id in procs {
            let _ = write!(out, "  {}  {}", graph.label(id), graph.place(id));
            match graph.overrides(id).len() {
                0 => out.push('\n'),
                n => {
                    let _ = writeln!(out, "  {}", count(n, "override"));
                },
            }
        }
    }
    if !types.is_empty() {
        let _ = writeln!(out, "Types:");
        for id in types {
            let _ = writeln!(out, "  {}", graph.type_label(id));
        }
    }
    out
}

pub fn show(graph: &Graph, found: &Found, source: bool) -> String {
    let id = found.id;
    let proc = &graph.procs[id];
    let mut out = header(graph, found);

    let _ = writeln!(out, "Arguments: ({})", proc.params);
    match (&proc.declares, proc.parent) {
        (_, Some(parent)) => {
            let _ = writeln!(
                out,
                "Overrides: {}  {}",
                graph.label(parent),
                graph.place(parent)
            );
        },
        (Some(kind), None) => {
            let _ = writeln!(out, "Declared here as a {kind}");
        },
        (None, None) => {},
    }
    if !proc.active {
        let _ = writeln!(
            out,
            "Replaced by a later definition on the same type, so it only runs through ..()"
        );
    }

    let overrides = graph.overrides(id);
    if !overrides.is_empty() {
        let _ = writeln!(out, "Overridden by {}:", count(overrides.len(), "definition"));
        for &id in overrides.iter().take(20) {
            let _ = writeln!(out, "  {}  {}", graph.label(id), graph.place(id));
        }
        more(&mut out, overrides.len(), 20);
    }

    let uses = graph.uses(id);
    let possible = uses.iter().filter(|u| u.possible).count();
    let _ = writeln!(
        out,
        "Used in {}{}",
        count(uses.len() - possible, "place"),
        match possible {
            0 => String::new(),
            n => format!(", and possibly {n} more through a parent type"),
        }
    );

    if source && let Some(file) = proc.file {
        let path = graph.root().join(graph.file(file));
        match std::fs::read(&path) {
            Ok(text) => {
                let text = String::from_utf8_lossy(&text);
                let lines: Vec<&str> = text
                    .lines()
                    .skip(proc.line - 1)
                    .take(proc.end_line - proc.line + 1)
                    .collect();
                let end = lines
                    .iter()
                    .rposition(|l| !l.trim().is_empty())
                    .map_or(0, |i| i + 1);
                out.push('\n');
                for (i, line) in lines[..end].iter().enumerate() {
                    let _ = writeln!(out, "{}\t{line}", proc.line + i);
                }
            },
            Err(e) => {
                let _ = writeln!(out, "\nCouldn't read {}: {e}", path.display());
            },
        }
    }
    out
}

fn lines(lines: &[usize]) -> String {
    let mut lines = lines.to_vec();
    lines.sort_unstable();
    lines.dedup();
    let lines: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    lines.join(", ")
}

/// What isn't a plain call is marked.
fn mark(kind: Kind) -> &'static str {
    match kind {
        Kind::Call | Kind::Global | Kind::Dynamic => "",
        Kind::Super => "  ..()",
        Kind::Itself => "  .()",
        Kind::New => "  new",
        Kind::Ref => "  by name, not called here",
    }
}

fn caller(graph: &Graph, edge: &Edge) -> String {
    match edge.src {
        Some(src) => graph.label(src),
        None => format!("{} var initializer", graph.type_label(edge.src_type)),
    }
}

pub fn callers(
    graph: &Graph,
    found: &Found,
    within: Option<&str>,
    direct: bool,
    limit: usize,
) -> String {
    let mut out = header(graph, found);

    // One row for each caller, under its file.
    type Row<'a> = (Option<usize>, String, &'static str, Option<&'a str>);
    let mut order: Vec<Row> = Vec::new();
    let mut rows: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut index = std::collections::HashMap::new();
    let (mut sure, mut possible) = (0, 0);
    for used in graph.uses(found.id) {
        let edge = &graph.edges[used.edge];
        if used.possible && direct || within.is_some_and(|w| !graph.is_within(edge, w)) {
            continue;
        }
        match used.possible {
            true => possible += 1,
            false => sure += 1,
        }
        let through = used
            .possible
            .then(|| edge.recv.map(|t| graph.type_label(t)))
            .flatten();
        let row = (edge.file, caller(graph, edge), mark(edge.kind), through);
        let at = *index.entry(row.clone()).or_insert_with(|| {
            order.push(row);
            order.len() - 1
        });
        rows.entry(at).or_default().push(edge.line);
    }

    let place = within.map(|w| format!(" within {w}")).unwrap_or_default();
    if order.is_empty() {
        let _ = writeln!(out, "Nothing uses it{place}.");
        return out;
    }
    let _ = write!(out, "Used in {}{place}", count(sure, "place"));
    if possible > 0 {
        let _ = write!(
            out,
            ", and possibly {possible} more that call it on a parent type (marked ~)"
        );
    }
    out.push('\n');

    let mut file = None;
    for (at, (in_file, name, mark, through)) in order.iter().enumerate().take(limit) {
        if at == 0 || file != *in_file {
            file = *in_file;
            let _ = writeln!(out, "{}", file.map_or("(unknown file)", |f| graph.file(f)));
        }
        let through = through.map(|t| format!("  ~ on {t}")).unwrap_or_default();
        let _ = writeln!(out, "  {}  {name}{mark}{through}", lines(&rows[&at]));
    }
    more(&mut out, order.len(), limit);
    out
}

pub fn callees(graph: &Graph, found: &Found, builtins: bool, limit: usize) -> String {
    let mut out = header(graph, found);
    let mut order: Vec<String> = Vec::new();
    let mut at_lines: std::collections::HashMap<String, Vec<usize>> = Default::default();
    let mut hidden = 0;
    for edge in graph.edges_from(found.id) {
        let text = match edge.dst {
            Some(dst) => {
                if graph.procs[dst].file.is_none() && !builtins {
                    hidden += 1;
                    continue;
                }
                let others = match graph.alternatives(edge).len() {
                    0 => String::new(),
                    n => format!("  or {}", count(n, "override")),
                };
                let mark = mark(edge.kind);
                format!("{}  {}{mark}{others}", graph.label(dst), graph.place(dst))
            },
            None => match (edge.kind, edge.recv) {
                (Kind::Dynamic, _) if edge.name == "new" => {
                    "new on a type only known when it runs".to_owned()
                },
                (Kind::Dynamic, _) => "call()() on a proc only known when it runs".to_owned(),
                (Kind::Super, _) => "..() with no parent definition".to_owned(),
                (_, Some(recv)) => format!(
                    "{}, which {} doesn't have",
                    edge.name,
                    graph.type_label(recv)
                ),
                (_, None) => format!("{} on something with no declared type", edge.name),
            },
        };
        at_lines.entry(text.clone()).or_default().push(edge.line);
        if !order.contains(&text) {
            order.push(text);
        }
    }

    if order.is_empty() {
        let _ = writeln!(out, "Calls nothing in the project.");
    } else {
        let _ = writeln!(out, "Calls:");
    }
    for text in order.iter().take(limit) {
        let _ = writeln!(out, "  {}  {text}", lines(&at_lines[text]));
    }
    more(&mut out, order.len(), limit);
    if hidden > 0 {
        let _ = writeln!(out, "({} to BYOND's own procs left out)", count(hidden, "call"));
    }
    out
}

pub fn impact(graph: &Graph, found: &Found, depth: usize, limit: usize) -> String {
    let mut out = header(graph, found);
    let levels = graph.impact(found.id, depth);
    let total: usize = levels.iter().map(|l| l.procs.len()).sum();
    let sure: usize = levels.iter().map(|l| l.sure).sum();
    if total == 0 {
        let _ = writeln!(out, "No proc calls it.");
        return out;
    }
    let _ = writeln!(
        out,
        "{} can end up here within {}; {sure} of them without relying on an object being of a subtype.",
        count(total, "proc"),
        count(depth, "call"),
    );

    let mut folders: BTreeMap<String, usize> = BTreeMap::new();
    for level in &levels {
        for &id in &level.procs {
            *folders.entry(folder(graph, id)).or_default() += 1;
        }
    }
    let mut folders: Vec<_> = folders.into_iter().collect();
    folders.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let _ = writeln!(out, "By folder:");
    for (folder, n) in folders.iter().take(15) {
        let _ = writeln!(out, "  {n:>5}  {folder}");
    }
    more(&mut out, folders.len(), 15);

    for (i, level) in levels.iter().enumerate() {
        let _ = writeln!(
            out,
            "{} away: {}",
            count(i + 1, "call"),
            count(level.procs.len(), "proc")
        );
        for &id in level.procs.iter().take(limit) {
            let _ = writeln!(out, "  {}  {}", graph.label(id), graph.place(id));
        }
        more(&mut out, level.procs.len(), limit);
    }
    out
}

fn folder(graph: &Graph, id: ProcId) -> String {
    let Some(file) = graph.procs[id].file else {
        return "(built into BYOND)".to_owned();
    };
    let path = graph.file(file);
    let folders: Vec<&str> = path.split('/').collect();
    match folders.len() {
        1 => ".".to_owned(),
        n => folders[..(n - 1).min(3)].join("/"),
    }
}

pub fn status(graph: &Graph) -> String {
    let unresolved = graph.edges.iter().filter(|e| e.is_unresolved()).count();
    let defines = match graph.defines.is_empty() {
        true => "none".to_owned(),
        false => graph.defines.join(", "),
    };
    format!(
        "{}\n{} files, {} types, {} proc definitions, {} calls and references\n\
         Calls to something the source doesn't tell: {unresolved}\n\
         Extra defines: {defines}\n",
        graph.dme.display(),
        graph.file_count(),
        graph.types.len(),
        graph.procs.len(),
        graph.edges.len(),
    )
}

/// Says what may be missing, if the parser didn't understand all of the source.
pub fn errors(graph: &Graph) -> Option<String> {
    if graph.errors.is_empty() {
        return None;
    }
    let mut out = format!(
        "Note: the parser reported {}, so calls near them may be missing:\n",
        count(graph.errors.len(), "error")
    );
    for error in graph.errors.iter().take(5) {
        let _ = writeln!(out, "  {error}");
    }
    more(&mut out, graph.errors.len(), 5);
    Some(out)
}
