//! Answers as text. The command line and the MCP server both print these.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

use anyhow::Result;

use crate::graph::{Edge, Found, Graph, ProcId, TypeId};
use crate::vars::{self, Vars};
use crate::walk::{Access, Kind, UNKNOWN_NEW};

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

pub fn search(graph: &Graph, text: &str, limit: usize) -> Result<String> {
    let (types, procs) = graph.search(text, limit);
    let lookup = Vars::open(graph)?;
    let vars = lookup.search(text, limit)?;
    let mut out = String::new();
    if types.is_empty() && procs.is_empty() && vars.is_empty() {
        let _ = writeln!(out, "No type, proc or variable has {text:?} in its name.");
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
    if !vars.is_empty() {
        let _ = writeln!(out, "Variables:");
        for var in vars {
            let _ = writeln!(out, "  {}  {}", lookup.label(&var), lookup.place(&var));
        }
    }
    Ok(out)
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
    let unresolved = graph.unresolved(id).len();
    if unresolved > 0 {
        let _ = writeln!(out, "{}; callers lists them", unresolved_note(unresolved));
    }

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

fn caller(graph: &Graph, src: Option<ProcId>, src_type: TypeId) -> String {
    match src {
        Some(src) => graph.label(src),
        None => format!("{} var initializer", graph.type_label(src_type)),
    }
}

/// Places in the code, with one row for each caller under its file.
#[derive(Default)]
struct Places {
    order: Vec<(Option<usize>, String)>,
    index: HashMap<(Option<usize>, String), usize>,
    lines: Vec<Vec<usize>>,
}

impl Places {
    fn add(&mut self, file: Option<usize>, text: String, line: usize) {
        let row = (file, text);
        let at = *self.index.entry(row.clone()).or_insert_with(|| {
            self.order.push(row);
            self.lines.push(Vec::new());
            self.order.len() - 1
        });
        self.lines[at].push(line);
    }

    fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn print(&self, out: &mut String, graph: &Graph, limit: usize) {
        let mut last = None;
        for (at, (file, text)) in self.order.iter().enumerate().take(limit) {
            if at == 0 || last != *file {
                last = *file;
                let _ = writeln!(out, "{}", file.map_or("(unknown file)", |f| graph.file(f)));
            }
            let _ = writeln!(out, "  {}  {text}", lines(&self.lines[at]));
        }
        more(out, self.order.len(), limit);
    }
}

fn unresolved_note(n: usize) -> String {
    match n {
        1 => "1 more call may or may not be to this one".to_owned(),
        n => format!("{n} more calls may or may not be to this one"),
    }
}

/// Why a call has no known target.
fn unknown(graph: &Graph, edge: &Edge) -> String {
    match (edge.kind, edge.recv) {
        (Kind::Dynamic, _) if edge.name == UNKNOWN_NEW => {
            "new on a type only known when it runs".to_owned()
        },
        (Kind::Dynamic, _) if edge.is_nameless() => {
            "call()() on a proc only known when it runs".to_owned()
        },
        (Kind::Dynamic, _) => format!("{}, named in a string for call()()", edge.name),
        (Kind::Super, _) => "..() with no parent definition".to_owned(),
        (_, Some(recv)) => format!("{}, which {} doesn't have", edge.name, graph.type_label(recv)),
        (_, None) => format!("{} on something with no declared type", edge.name),
    }
}

/// What the graph can't rule out when it finds no use of a proc.
fn doubts(graph: &Graph, id: ProcId) -> String {
    let mut out = String::new();
    let top = &graph.procs[graph.top(id)];
    if top.file.is_none() {
        out += "It overrides one of BYOND's own procs, so BYOND may run it.\n";
    } else if top.declares.as_deref() == Some("verb") {
        out += "It is a verb, so players may run it.\n";
    }
    let nameless = graph.edges.iter().filter(|e| e.is_nameless()).count();
    let _ = writeln!(
        out,
        "That doesn't prove it is unused. The graph can't see calls that pick the proc while they run \
         ({nameless} in this project), code behind an #ifdef that is off, or anything outside the DM \
         code. Search for the name as text too."
    );
    out
}

pub fn callers(
    graph: &Graph,
    found: &Found,
    within: Option<&str>,
    direct: bool,
    limit: usize,
) -> String {
    let mut out = header(graph, found);

    let mut places = Places::default();
    let (mut sure, mut possible) = (0, 0);
    for used in graph.uses(found.id) {
        let edge = &graph.edges[used.edge];
        if used.possible && direct || within.is_some_and(|w| !graph.is_within(edge.src_type, edge.file, w)) {
            continue;
        }
        match used.possible {
            true => possible += 1,
            false => sure += 1,
        }
        let through = match (used.possible, edge.recv) {
            (true, Some(recv)) => format!("  ~ on {}", graph.type_label(recv)),
            _ => String::new(),
        };
        let caller = caller(graph, edge.src, edge.src_type);
        places.add(edge.file, format!("{caller}{}{through}", mark(edge.kind)), edge.line);
    }

    let mut unresolved = graph.unresolved(found.id);
    unresolved.retain(|edge| within.is_none_or(|w| graph.is_within(edge.src_type, edge.file, w)));

    let place = within.map(|w| format!(" within {w}")).unwrap_or_default();
    if places.is_empty() {
        let _ = writeln!(out, "Nothing uses it{place}.");
        if within.is_none() {
            out += &doubts(graph, found.id);
        }
    } else {
        let _ = write!(out, "Used in {}{place}", count(sure, "place"));
        if possible > 0 {
            let _ = write!(
                out,
                ", and possibly {possible} more that call it on a parent type (marked ~)"
            );
        }
        out.push('\n');
    }

    places.print(&mut out, graph, limit);

    if !unresolved.is_empty() {
        let _ = writeln!(out, "{}:", unresolved_note(unresolved.len()));
        for edge in unresolved.iter().take(limit) {
            let file = edge.file.map_or("(unknown file)", |f| graph.file(f));
            let (caller, why) = (caller(graph, edge.src, edge.src_type), unknown(graph, edge));
            let _ = writeln!(out, "  {file}:{}  {caller}  {why}", edge.line);
        }
        more(&mut out, unresolved.len(), limit);
    }
    out
}

pub fn uses(
    graph: &Graph,
    name: &str,
    within: Option<&str>,
    changes: bool,
    limit: usize,
) -> Result<String> {
    let lookup = Vars::open(graph)?;
    let found = lookup.find(name)?;
    let var = &found.var;
    let mut out = String::new();
    if found.on != var.ty {
        let _ = writeln!(out, "{} inherits it from:", graph.type_label(found.on));
    }
    let _ = writeln!(out, "{}  {}", lookup.label(var), lookup.place(var));
    let of = match var.of.as_str() {
        "" => String::new(),
        of => format!("Declared as /{of}. "),
    };
    let value = |var: &vars::Var| match &var.value {
        Some(value) => value.clone(),
        None => "something only known when it runs".to_owned(),
    };
    let (own, others) = lookup.other_values(&found)?;
    let _ = match &own {
        None => writeln!(out, "{of}Starts as {}", value(var)),
        Some(own) => {
            let (ty, place) = (graph.type_label(own.ty), lookup.place(own));
            writeln!(out, "{of}Starts as {}, set on {ty}  {place}", value(own))
        },
    };
    if !others.is_empty() {
        let _ = writeln!(out, "Also given a starting value on {}:", count(others.len(), "type"));
        for other in others.iter().take(10) {
            let (ty, value, place) = (graph.type_label(other.ty), value(other), lookup.place(other));
            let _ = writeln!(out, "  {ty}  {value}  {place}");
        }
        more(&mut out, others.len(), 10);
    }

    let wanted = |used: &vars::Use| {
        (!changes || used.access != Access::Read)
            && within.is_none_or(|w| graph.is_within(used.src_type, used.file, w))
    };
    let verb = |access: Access| match access {
        Access::Read => "",
        Access::Set => "  sets it",
        Access::Change => "  changes it",
    };
    let mut places = Places::default();
    let (mut reads, mut sets, mut possible) = (0, 0, 0);
    for used in lookup.uses_of(&found)?.iter().filter(|u| wanted(u)) {
        let through = match used.recv {
            Some(recv) if !graph.is_subtype(recv, found.on) => {
                possible += 1;
                format!("  ~ on {}", graph.type_label(recv))
            },
            _ => {
                match used.access {
                    Access::Read => reads += 1,
                    _ => sets += 1,
                }
                String::new()
            },
        };
        let caller = caller(graph, used.src, used.src_type);
        places.add(used.file, format!("{caller}{}{through}", verb(used.access)), used.line);
    }

    let place = within.map(|w| format!(" within {w}")).unwrap_or_default();
    match (places.is_empty(), changes) {
        (true, true) => {
            let _ = writeln!(out, "No code sets or changes it{place}.");
        },
        (true, false) => {
            let _ = writeln!(out, "No code uses it{place}.");
        },
        (false, _) => {
            let _ = write!(out, "Set or changed in {}", count(sets, "place"));
            if !changes {
                let _ = write!(out, ", read in {reads}");
            }
            out += &place;
            if possible > 0 {
                let _ = write!(out, ", and possibly {possible} more on a parent type (marked ~)");
            }
            out.push('\n');
        },
    }
    if places.is_empty() && within.is_none() {
        out += "That isn't proof: maps can set it, and the graph can't see code behind an #ifdef that is off, \
                or a name put together while it runs. Search for the name as text too.\n";
    }
    places.print(&mut out, graph, limit);

    let mut unresolved = lookup.unresolved(&found)?;
    unresolved.retain(wanted);
    if !unresolved.is_empty() {
        let _ = match unresolved.len() {
            1 => writeln!(out, "1 more use of this name may or may not be of this one:"),
            n => writeln!(out, "{n} more uses of this name may or may not be of this one:"),
        };
        for used in unresolved.iter().take(limit) {
            let file = used.file.map_or("(unknown file)", |f| graph.file(f));
            let caller = caller(graph, used.src, used.src_type);
            let on = match used.recv {
                Some(recv) => format!("on {}, which doesn't have it", graph.type_label(recv)),
                None => "on something with no declared type".to_owned(),
            };
            let _ = writeln!(out, "  {file}:{}  {caller}{}  {on}", used.line, verb(used.access));
        }
        more(&mut out, unresolved.len(), limit);
    }
    Ok(out)
}

pub fn callees(graph: &Graph, found: &Found, builtins: bool, limit: usize) -> String {
    let mut out = header(graph, found);
    let mut order: Vec<String> = Vec::new();
    let mut at_lines: HashMap<String, Vec<usize>> = Default::default();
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
            None => unknown(graph, edge),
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
        out += &doubts(graph, found.id);
    }
    let unresolved = graph.unresolved(found.id).len();
    if unresolved > 0 {
        let _ = writeln!(out, "{}; callers lists them", unresolved_note(unresolved));
    }
    if total == 0 {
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

pub fn status(graph: &Graph) -> Result<String> {
    let (vars, uses) = Vars::open(graph)?.counts()?;
    let unresolved = graph.edges.iter().filter(|e| e.is_unresolved()).count();
    let defines = match graph.defines.is_empty() {
        true => "none".to_owned(),
        false => graph.defines.join(", "),
    };
    Ok(format!(
        "{}\n{} files, {} types, {} proc definitions, {} calls and references\n\
         {vars} variables, used in {uses} places\n\
         Calls to something the source doesn't tell: {unresolved}\n\
         Extra defines: {defines}\n",
        graph.dme.display(),
        graph.file_count(),
        graph.types.len(),
        graph.procs.len(),
        graph.edges.len(),
    ))
}

/// Says what may be missing, if the parser didn't understand all of the source.
pub fn errors(graph: &Graph) -> Option<String> {
    if graph.errors.is_empty() {
        return None;
    }
    let mut out = format!(
        "Note: the parser reported {}, so calls and uses near them may be missing:\n",
        count(graph.errors.len(), "error")
    );
    for error in graph.errors.iter().take(5) {
        let _ = writeln!(out, "  {error}");
    }
    more(&mut out, graph.errors.len(), 5);
    Some(out)
}
