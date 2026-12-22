//! Parses a DM project and writes its graph to SQLite.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};
use dm::ast::{ProcDeclKind, Term};
use dm::objtree::*;
use dm::{FileId, Location, Severity};
use rusqlite::{Connection, params};

use crate::walk;

/// Bump this when the tables change. Older databases then ask to be rebuilt.
pub const SCHEMA: &str = "3";

const TABLES: &str = "
    create table meta(key text primary key, value text not null) without rowid;
    create table file(
        id integer primary key,
        path text not null,         -- relative to the .dme's folder, with forward slashes
        mtime integer not null,     -- nanoseconds; with size, tells whether the file changed
        size integer not null
    );
    create table type(
        id integer primary key,
        path text not null,         -- '' for the root, which holds the global procs
        parent integer,
        lo integer not null,        -- a type's subtypes are the types with lo in (its lo, its hi]
        hi integer not null,
        file integer,               -- null for BYOND's built-in types
        line integer
    );
    create table proc(
        id integer primary key,     -- one row for each definition, so an override is its own row
        type integer not null,
        name text not null,
        def integer not null,       -- index among the definitions on this same type
        active integer not null,    -- 1 for the last one, which is the one that runs
        declares text,              -- 'proc' or 'verb' if this type declares it
        params text not null,
        file integer,               -- null for BYOND's built-in procs
        line integer,
        end_line integer,
        super integer               -- the definition ..() runs
    );
    create table edge(
        src integer,                -- the calling proc; null in a var initializer
        src_type integer not null,
        kind text not null,         -- call, global, super, self, new, ref, dynamic
        name text not null,         -- for dynamic: 'call' or 'new', or the name in call(x, 'name')()
        dst integer,                -- null when the target isn't known before it runs
        recv integer,               -- the declared type it was looked up on
        file integer,
        line integer
    );
    create table var(
        id integer primary key,     -- one row for each type that declares it or gives it a value
        type integer not null,
        name text not null,
        declares integer not null,  -- 0 if this type only gives it another starting value
        of text,                    -- its declared type, like list/obj/item
        value text,                 -- the starting value, if it is known before anything runs
        file integer,               -- null for BYOND's built-in variables
        line integer
    );
    create table var_use(
        src integer,                -- the proc; null in a var initializer
        src_type integer not null,
        kind text not null,         -- read, set (=) or change (+=, ++, or an entry of a list)
        var integer,                -- the declaration; null when the source doesn't tell
        name text,                  -- only when var is null
        recv integer,               -- the declared type it was looked up on
        file integer,
        line integer
    );
";

const INDEXES: &str = "
    create index type_path on type(path);
    create index proc_name on proc(name);
    create index proc_type on proc(type);
    create index edge_src on edge(src);
    create index edge_dst on edge(dst);
    create index edge_name on edge(name);
    create index var_name on var(name);
    create index var_use_var on var_use(var);
    create index var_use_name on var_use(name) where name is not null;
";

/// Finds the project file from a .dme, a folder that holds one, or a folder inside the project.
pub fn find_dme(from: &Path) -> Result<PathBuf> {
    let from = std::path::absolute(from)?;
    if from.is_file() {
        if from.extension().is_some_and(|e| e.eq_ignore_ascii_case("dme")) {
            return Ok(from);
        }
        bail!("{} is not a .dme file", from.display());
    }
    if !from.is_dir() {
        bail!("{} does not exist", from.display());
    }
    for dir in from.ancestors() {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .with_context(|| format!("reading {}", dir.display()))?
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dme")))
            .collect();
        match found.len() {
            0 => continue,
            1 => return Ok(found.remove(0)),
            _ => {
                found.sort();
                let names: Vec<_> = found
                    .iter()
                    .filter_map(|p| p.file_name())
                    .map(|n| n.to_string_lossy())
                    .collect();
                bail!(
                    "{} has more than one .dme ({}): name the one to use",
                    dir.display(),
                    names.join(", ")
                );
            },
        }
    }
    bail!("no .dme in {} or the folders above it", from.display())
}

/// Where the graph goes unless told otherwise: a folder beside the .dme that git ignores by itself.
pub fn default_db(dme: &Path) -> PathBuf {
    let stem = dme.file_stem().unwrap_or_default().to_string_lossy();
    dme.with_file_name(".dreamgraph").join(format!("{stem}.db"))
}

pub fn build(dme: &Path, db: &Path, defines: &[String]) -> Result<()> {
    let (dme, db, defines) = (dme.to_owned(), db.to_owned(), defines.to_owned());
    // The parser and the walk recurse, and deeply nested code overflows the main thread's stack.
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || build_here(&dme, &db, &defines))?
        .join()
        .map_err(|_| anyhow!("the parser crashed"))?
}

fn build_here(dme: &Path, db: &Path, defines: &[String]) -> Result<()> {
    let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos() as i64;
    let root = dme.parent().unwrap_or(Path::new(""));

    let context = dm::Context::default();
    let mut pp = dm::Preprocessor::new(&context, dme.to_owned())
        .map_err(|e| anyhow!("{}: {}", dme.display(), e.description()))?;
    if !defines.is_empty() {
        let mut text = String::new();
        for define in defines {
            let (name, value) = define.split_once('=').unwrap_or((define, "1"));
            text.push_str(&format!("#define {name} {value}\n"));
        }
        pp.push_file(PathBuf::from("(command line)"), Cursor::new(text.into_bytes()))
            .map_err(|e| anyhow!("--define: {}", e.description()))?;
    }
    let mut parser = dm::Parser::new(&context, pp);
    parser.enable_procs();
    let tree = parser.parse_object_tree();

    let errors: Vec<String> = context
        .errors()
        .iter()
        .filter(|e| e.severity() == Severity::Error)
        .map(|e| {
            let at = e.location();
            let file = relative(root, &context.file_path(at.file));
            format!("{file}:{}: {}", at.line, e.description())
        })
        .collect();

    let found = walk::walk(&tree);

    if let Some(dir) = db.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        if dir.file_name().is_some_and(|n| n == ".dreamgraph") {
            std::fs::write(dir.join(".gitignore"), "*\n")?;
        }
    }
    let mut conn = Connection::open(db).with_context(|| format!("opening {}", db.display()))?;
    conn.busy_timeout(Duration::from_secs(30))?;
    // With a write-ahead log, a running MCP server keeps reading the old graph until the commit.
    conn.pragma_update(None, "journal_mode", "wal")?;
    let tx = conn.transaction()?;
    for table in ["meta", "file", "type", "proc", "edge", "var", "var_use"] {
        tx.execute_batch(&format!("drop table if exists {table}"))?;
    }
    tx.execute_batch(TABLES)?;

    let mut files = Files {
        context: &context,
        root,
        started,
        ids: HashMap::new(),
        rows: Vec::new(),
    };
    // Every file the parser read, so that an edit to any of them is noticed.
    let mut read = Vec::new();
    context.files().for_each(|path| read.push(path.to_owned()));
    for path in &read {
        if let Some(id) = context.files().get_id(path) {
            files.id(id);
        }
    }

    let spans = spans(&tree);
    let mut proc_ids = HashMap::new();
    {
        let mut add_type = tx.prepare("insert into type values(?,?,?,?,?,?,?)")?;
        for ty in tree.iter_types() {
            let (lo, hi) = spans[ty.index().index()];
            let (file, line) = files.at(ty.location);
            add_type.execute(params![
                ty.index().index() as i64,
                ty.path,
                ty.parent_type().map(|p| p.index().index() as i64),
                lo,
                hi,
                file,
                line,
            ])?;
            for proc in ty.iter_self_procs() {
                proc_ids.insert(key(proc), proc_ids.len() as i64 + 1);
            }
        }

        let mut add_proc = tx.prepare("insert into proc values(?,?,?,?,?,?,?,?,?,?,?)")?;
        for ty in tree.iter_types() {
            for proc in ty.iter_self_procs() {
                let value = proc.get();
                let list = &ty.get().procs[proc.name()];
                let (file, line) = files.at(value.location);
                let args: Vec<String> = value.parameters.iter().map(|p| p.to_string()).collect();
                add_proc.execute(params![
                    proc_ids[&key(proc)],
                    ty.index().index() as i64,
                    proc.name(),
                    proc.index() as i64,
                    proc.index() + 1 == list.value.len(),
                    list.declaration
                        .as_ref()
                        .filter(|_| proc.index() == 0)
                        .map(|d| match d.kind {
                            ProcDeclKind::Proc => "proc",
                            ProcDeclKind::Verb => "verb",
                        }),
                    args.join(", "),
                    file,
                    line,
                    value.body_range.as_ref().map(|r| r.end.line),
                    proc.parent_proc().map(|p| proc_ids[&key(p)]),
                ])?;
            }
        }

        let mut add_edge = tx.prepare("insert into edge values(?,?,?,?,?,?,?,?)")?;
        for edge in &found.edges {
            let (file, line) = files.at(edge.location);
            add_edge.execute(params![
                edge.src.map(|p| proc_ids[&key(p)]),
                edge.src_type.index().index() as i64,
                edge.kind.name(),
                edge.name,
                edge.dst.map(|p| proc_ids[&key(p)]),
                edge.recv.map(|t| t.index().index() as i64),
                file,
                line,
            ])?;
        }

        let mut var_ids = HashMap::new();
        let mut add_var = tx.prepare("insert into var values(?,?,?,?,?,?,?,?)")?;
        for ty in tree.iter_types() {
            let type_id = ty.index().index();
            for (name, var) in &ty.get().vars {
                let id = var_ids.len() as i64 + 1;
                var_ids.insert((type_id, name.as_str()), id);
                let (file, line) = files.at(match &var.declaration {
                    Some(decl) => decl.location,
                    None => var.value.location,
                });
                add_var.execute(params![
                    id,
                    type_id as i64,
                    name.as_str(),
                    var.declaration.is_some(),
                    var.declaration.as_ref().map(|decl| {
                        let path = decl.var_type.type_path.as_slice();
                        path.iter().map(|part| &**part).collect::<Vec<&str>>().join("/")
                    }),
                    start_value(&var.value),
                    file,
                    line,
                ])?;
            }
        }

        let mut add_use = tx.prepare("insert into var_use values(?,?,?,?,?,?,?,?)")?;
        for used in &found.uses {
            let (file, line) = files.at(used.location);
            let var = used.on.map(|on| var_ids[&(on.index().index(), used.name)]);
            add_use.execute(params![
                used.src.map(|p| proc_ids[&key(p)]),
                used.src_type.index().index() as i64,
                used.access.name(),
                var,
                var.is_none().then_some(used.name),
                used.recv.map(|t| t.index().index() as i64),
                file,
                line,
            ])?;
        }

        let mut add_file = tx.prepare("insert into file values(?,?,?,?)")?;
        for (id, path, mtime, size) in &files.rows {
            add_file.execute(params![id, path, mtime, size])?;
        }

        let mut add_meta = tx.prepare("insert into meta values(?,?)")?;
        let built = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        for (k, v) in [
            ("schema", SCHEMA.to_owned()),
            ("dme", dme.to_string_lossy().into_owned()),
            ("defines", serde_json::to_string(defines)?),
            ("errors", serde_json::to_string(&errors)?),
            ("built", built.to_string()),
        ] {
            add_meta.execute(params![k, v])?;
        }
    }
    tx.execute_batch(INDEXES)?;
    tx.commit()?;

    Ok(())
}

/// The value a variable starts with, or None if it takes running code to know.
fn start_value(value: &VarValue) -> Option<String> {
    if let Some(constant) = &value.constant {
        return Some(short(&constant.to_string()));
    }
    // The parser doesn't work out the values of global and static variables.
    let Some(expression) = &value.expression else {
        return Some("null".to_owned());
    };
    match expression.as_term()? {
        Term::Null => Some("null".to_owned()),
        Term::Int(n) => Some(n.to_string()),
        Term::Float(n) => Some(n.to_string()),
        Term::String(text) => Some(short(&format!("{text:?}"))),
        Term::Resource(path) => Some(short(&format!("'{path}'"))),
        _ => None,
    }
}

/// Cuts a value to what is useful to show.
fn short(value: &str) -> String {
    let line = value.lines().next().unwrap_or_default();
    match line.char_indices().nth(80) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None if line.len() < value.trim_end().len() => format!("{line}..."),
        None => line.to_owned(),
    }
}

type ProcKey<'o> = (usize, &'o str, usize);

fn key(proc: ProcRef<'_>) -> ProcKey<'_> {
    // The name is borrowed from the tree, and ProcRef::name() would tie it to this ProcRef.
    let ty = proc.ty().get();
    let (name, _) = ty.procs.get_key_value(proc.name()).expect("proc is on its type");
    (proc.ty().index().index(), name, proc.index())
}

/// Numbers the types depth first, so that "is a subtype of" is a range check.
fn spans(tree: &ObjectTree) -> Vec<(i64, i64)> {
    let root = tree.root().index().index();
    let count = tree.iter_types().count();
    let mut children = vec![Vec::new(); count];
    for ty in tree.iter_types() {
        let id = ty.index().index();
        if id != root {
            children[ty.parent_type().map_or(root, |p| p.index().index())].push(id);
        }
    }

    let mut spans = vec![(0, 0); count];
    let mut next = 0;
    let mut stack = vec![(root, false)];
    while let Some((id, done)) = stack.pop() {
        if done {
            spans[id].1 = next;
            continue;
        }
        next += 1;
        spans[id].0 = next;
        stack.push((id, true));
        stack.extend(children[id].iter().rev().map(|&child| (child, false)));
    }
    spans
}

struct Files<'a> {
    context: &'a dm::Context,
    root: &'a Path,
    /// When the parser started, in nanoseconds since 1970.
    started: i64,
    ids: HashMap<FileId, Option<i64>>,
    rows: Vec<(i64, String, i64, i64)>,
}

impl Files<'_> {
    /// None for built-ins and for defines from the command line, which have no file on disk.
    fn id(&mut self, file: FileId) -> Option<i64> {
        if let Some(&id) = self.ids.get(&file) {
            return id;
        }
        let id = if file == FileId::BUILTINS || file == FileId::UNKNOWN {
            None
        } else {
            // The parser gives most paths relative to the .dme's folder.
            let path = self.root.join(&*self.context.file_path(file));
            stamp(&path).map(|(mtime, size)| {
                let id = self.rows.len() as i64 + 1;
                // A file saved while the parser ran may have been read before that. Storing a
                // time that can't match makes it count as changed.
                let mtime = if mtime < self.started { mtime } else { 0 };
                self.rows.push((id, relative(self.root, &path), mtime, size));
                id
            })
        };
        self.ids.insert(file, id);
        id
    }

    fn at(&mut self, location: Location) -> (Option<i64>, Option<u32>) {
        let file = self.id(location.file);
        (file, file.map(|_| location.line))
    }
}

/// The modification time in nanoseconds and the size, or None if the file is gone.
pub fn stamp(path: &Path) -> Option<(i64, i64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((mtime.as_nanos() as i64, meta.len() as i64))
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}
