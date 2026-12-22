//! The graph in memory, and the questions it can answer.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use rusqlite::{Connection, OpenFlags};

use crate::index::{self, SCHEMA, stamp};
use crate::walk::{Kind, UNKNOWN_CALL, UNKNOWN_NEW};

pub type ProcId = usize;
pub type TypeId = usize;

struct File {
    path: String,
    stamp: (i64, i64),
}

pub struct Type {
    pub path: String,
    pub parent: Option<TypeId>,
    lo: i64,
    hi: i64,
}

pub struct Proc {
    pub ty: TypeId,
    pub name: String,
    pub def: usize,
    /// The last definition on its type, which is the one that runs.
    pub active: bool,
    pub declares: Option<String>,
    pub params: String,
    pub file: Option<usize>,
    pub line: usize,
    pub end_line: usize,
    pub parent: Option<ProcId>,
}

pub struct Edge {
    pub src: Option<ProcId>,
    pub src_type: TypeId,
    pub kind: Kind,
    pub name: String,
    pub dst: Option<ProcId>,
    pub recv: Option<TypeId>,
    pub file: Option<usize>,
    pub line: usize,
}

impl Edge {
    pub fn is_unresolved(&self) -> bool {
        self.dst.is_none() && matches!(self.kind, Kind::Call | Kind::Ref | Kind::Global)
    }

    /// A call whose proc isn't even named, like `call(x, name)()`.
    pub fn is_nameless(&self) -> bool {
        self.kind == Kind::Dynamic && self.name == UNKNOWN_CALL
    }
}

pub struct Graph {
    /// When it was built, in milliseconds since 1970.
    pub built: String,
    pub db: PathBuf,
    pub dme: PathBuf,
    pub defines: Vec<String>,
    /// What the parser couldn't make sense of.
    pub errors: Vec<String>,
    files: Vec<File>,
    pub types: Vec<Type>,
    pub procs: Vec<Proc>,
    pub edges: Vec<Edge>,
    type_by_path: HashMap<String, TypeId>,
    procs_by_name: HashMap<String, Vec<ProcId>>,
    procs_by_type: Vec<Vec<ProcId>>,
    edges_from: Vec<Vec<usize>>,
    edges_to: Vec<Vec<usize>>,
    /// The edges that may run an override, by the name of the proc.
    dispatched: HashMap<String, Vec<usize>>,
    /// The edges that have a name but no known target.
    unresolved: HashMap<String, Vec<usize>>,
}

/// A use of a proc.
#[derive(Clone, Copy)]
pub struct Use {
    pub edge: usize,
    /// The declared type has another definition; this one runs if the object is of its type.
    pub possible: bool,
}

pub struct Level {
    pub procs: Vec<ProcId>,
    /// How many of them are reached without going through a possible override.
    pub sure: usize,
}

pub struct Found {
    pub id: ProcId,
    /// Set when the answer isn't exactly what was asked for.
    pub note: Option<String>,
}

pub fn open(db: &Path) -> Result<Connection> {
    if !db.is_file() {
        bail!("there is no graph at {}", db.display());
    }
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| format!("opening {}", db.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    Ok(conn)
}

pub fn meta(conn: &Connection, key: &str) -> Result<String> {
    conn.query_row("select value from meta where key = ?", [key], |r| r.get(0))
        .with_context(|| format!("the graph has no {key}"))
}

/// Tells whether a graph was rebuilt, without loading it.
fn built(db: &Path) -> Result<String> {
    meta(&open(db)?, "built")
}

/// Loads the graph of a project, building it first if there is none or if the source changed.
/// `loaded` is the graph from last time, which is kept if it's still right.
pub fn fresh(dme: &Path, db: &Path, loaded: Option<Graph>) -> Result<Graph> {
    let graph = match loaded {
        Some(graph) if built(db).is_ok_and(|b| b == graph.built) => Ok(graph),
        _ => Graph::load(db),
    };
    // A graph of another project is one that was copied along with its folder.
    let same = |g: &Graph| g.dme.as_os_str().eq_ignore_ascii_case(dme);
    let (defines, why) = match graph {
        Ok(graph) if same(&graph) => match graph.stale_files() {
            0 => return Ok(graph),
            1 => (graph.defines, "1 file changed".to_owned()),
            n => (graph.defines, format!("{n} files changed")),
        },
        _ => {
            let defines = open(db).and_then(|conn| meta(&conn, "defines")).ok();
            let defines = defines.and_then(|text| serde_json::from_str(&text).ok());
            (defines.unwrap_or_default(), "none yet".to_owned())
        },
    };
    eprintln!("dreamgraph: building the graph ({why})");
    index::build(dme, db, &defines)?;
    Graph::load(db)
}

impl Graph {
    pub fn load(db: &Path) -> Result<Graph> {
        let mut conn = open(db)?;
        // One transaction, so that a rebuild in between can't mix two graphs.
        let conn = conn.transaction()?;
        if meta(&conn, "schema")? != SCHEMA {
            bail!("the graph was built by another version of DreamGraph");
        }

        // Ids in the database are file and proc numbers from 1, and type numbers from 0.
        let mut files = Vec::new();
        let mut stmt = conn.prepare("select path, mtime, size from file order by id")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            files.push(File {
                path: r.get(0)?,
                stamp: (r.get(1)?, r.get(2)?),
            });
        }

        let mut types = Vec::new();
        let mut stmt = conn.prepare("select path, parent, lo, hi from type order by id")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            types.push(Type {
                path: r.get(0)?,
                parent: r.get(1)?,
                lo: r.get(2)?,
                hi: r.get(3)?,
            });
        }

        let mut procs = Vec::new();
        let mut stmt = conn.prepare(
            "select type, name, def, active, declares, params, file - 1, line, end_line, super - 1
             from proc order by id",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let line = r.get::<_, Option<usize>>(7)?.unwrap_or(0);
            procs.push(Proc {
                ty: r.get(0)?,
                name: r.get(1)?,
                def: r.get(2)?,
                active: r.get(3)?,
                declares: r.get(4)?,
                params: r.get(5)?,
                file: r.get(6)?,
                line,
                end_line: r.get::<_, Option<usize>>(8)?.unwrap_or(line).max(line),
                parent: r.get(9)?,
            });
        }

        let mut edges = Vec::new();
        let mut stmt = conn.prepare(
            "select src - 1, src_type, kind, name, dst - 1, recv, file - 1, line from edge",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let kind = r.get_ref(2)?.as_str()?;
            edges.push(Edge {
                src: r.get(0)?,
                src_type: r.get(1)?,
                kind: Kind::from_name(kind).with_context(|| format!("unknown edge {kind}"))?,
                name: r.get(3)?,
                dst: r.get(4)?,
                recv: r.get(5)?,
                file: r.get(6)?,
                line: r.get::<_, Option<usize>>(7)?.unwrap_or(0),
            });
        }

        let mut graph = Graph {
            built: meta(&conn, "built")?,
            db: db.to_owned(),
            dme: PathBuf::from(meta(&conn, "dme")?),
            defines: serde_json::from_str(&meta(&conn, "defines")?)?,
            errors: serde_json::from_str(&meta(&conn, "errors")?)?,
            type_by_path: HashMap::new(),
            procs_by_name: HashMap::new(),
            procs_by_type: vec![Vec::new(); types.len()],
            edges_from: vec![Vec::new(); procs.len()],
            edges_to: vec![Vec::new(); procs.len()],
            dispatched: HashMap::new(),
            unresolved: HashMap::new(),
            files,
            types,
            procs,
            edges,
        };
        for (id, ty) in graph.types.iter().enumerate() {
            graph.type_by_path.insert(ty.path.clone(), id);
        }
        for (id, proc) in graph.procs.iter().enumerate() {
            graph.procs_by_type[proc.ty].push(id);
            push(&mut graph.procs_by_name, &proc.name, id);
        }
        for (id, edge) in graph.edges.iter().enumerate() {
            if let Some(src) = edge.src {
                graph.edges_from[src].push(id);
            }
            if let Some(dst) = edge.dst {
                graph.edges_to[dst].push(id);
                if edge.kind.dispatches() && edge.recv.is_some() {
                    push(&mut graph.dispatched, &edge.name, id);
                }
            } else if edge.is_unresolved()
                || edge.kind == Kind::Dynamic && !matches!(&*edge.name, UNKNOWN_CALL | UNKNOWN_NEW)
            {
                push(&mut graph.unresolved, &edge.name, id);
            }
        }
        Ok(graph)
    }

    pub fn root(&self) -> &Path {
        self.dme.parent().unwrap_or(Path::new(""))
    }

    /// How many files changed or went away since the graph was built.
    fn stale_files(&self) -> usize {
        let root = self.root();
        let stale = |f: &&File| stamp(&root.join(&f.path)) != Some(f.stamp);
        self.files.iter().filter(stale).count()
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn file(&self, id: usize) -> &str {
        &self.files[id].path
    }

    /// The path of a proc as `find` takes it: `/mob/living/death`, or `/proc/foo` for a global one.
    pub fn label(&self, id: ProcId) -> String {
        let proc = &self.procs[id];
        let ty = match self.types[proc.ty].path.as_str() {
            "" => "/proc",
            path => path,
        };
        match proc.active {
            true => format!("{ty}/{}", proc.name),
            false => format!("{ty}/{}#{}", proc.name, proc.def),
        }
    }

    pub fn place(&self, id: ProcId) -> String {
        let proc = &self.procs[id];
        match proc.file {
            Some(file) => format!("{}:{}", self.file(file), proc.line),
            None => "built into BYOND".to_owned(),
        }
    }

    pub fn type_label(&self, id: TypeId) -> &str {
        match self.types[id].path.as_str() {
            "" => "(global)",
            path => path,
        }
    }

    pub fn is_subtype(&self, ty: TypeId, of: TypeId) -> bool {
        (self.types[of].lo..=self.types[of].hi).contains(&self.types[ty].lo)
    }

    fn named(&self, name: &str) -> &[ProcId] {
        self.procs_by_name.get(name).map_or(&[], Vec::as_slice)
    }

    pub fn type_named(&self, path: &str) -> Result<TypeId> {
        if let Some(&ty) = self.type_by_path.get(path) {
            return Ok(ty);
        }
        let last = &path[path.rfind('/').unwrap_or(0)..];
        let paths = self.types.iter().map(|t| t.path.as_str());
        let similar: Vec<&str> = paths.filter(|p| p.ends_with(last)).take(10).collect();
        bail!("there is no type {path}{}", did_you_mean(&similar));
    }

    /// Finds a proc from `/mob/living/death`, `/mob/living/proc/death`, `/proc/foo` or `death`.
    /// `#0`, `#1`... picks one of several definitions on the same type.
    pub fn find(&self, spec: &str) -> Result<Found> {
        let spec = spec.trim().trim_end_matches("()");
        let (path, def) = match spec.rsplit_once('#') {
            Some((path, def)) => (path, Some(def.parse::<usize>().context("after #")?)),
            None => (spec, None),
        };
        let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let Some(name) = parts.pop() else {
            bail!("no proc was named");
        };
        let mut rooted = path.starts_with('/') || !parts.is_empty();
        if parts.last().is_some_and(|p| matches!(*p, "proc" | "verb")) {
            parts.pop();
            rooted = true;
        }

        if !rooted {
            return self.find_bare(name, def);
        }
        let ty_path: String = parts.iter().flat_map(|p| ["/", p]).collect();
        let ty = self.type_named(&ty_path)?;

        let mut on = Some(ty);
        while let Some(current) = on {
            let found = self.procs_by_type[current].iter().copied().find(|&id| {
                let proc = &self.procs[id];
                proc.name == name && def.map_or(proc.active, |def| proc.def == def)
            });
            // Objects can't call the global procs, which are on the root type.
            if let Some(id) = found.filter(|_| current == ty || !self.types[current].path.is_empty())
            {
                let note = (current != ty)
                    .then(|| format!("{ty_path} doesn't override {name}; this is the one it inherits."));
                return Ok(Found { id, note });
            }
            on = self.types[current].parent;
        }

        let tops: Vec<String> = self.tops(name).iter().map(|&id| self.label(id)).collect();
        let on = if ty_path.is_empty() {
            "no global proc".to_owned()
        } else {
            format!("{ty_path} has no proc")
        };
        bail!("{on} named {name}{}", did_you_mean(&tops[..tops.len().min(10)]));
    }

    fn find_bare(&self, name: &str, def: Option<usize>) -> Result<Found> {
        let tops = self.tops(name);
        match tops[..] {
            [] => {
                let similar = self.search(name, 10).1;
                let similar: Vec<String> = similar.iter().map(|&id| self.label(id)).collect();
                bail!("there is no proc named {name}{}", did_you_mean(&similar));
            },
            [id] => self.find(&match def {
                Some(def) => format!("{}#{def}", self.label(id).split('#').next().unwrap()),
                None => self.label(id).split('#').next().unwrap().to_owned(),
            }),
            _ => {
                let labels: Vec<String> = tops.iter().map(|&id| self.label(id)).collect();
                let more = match labels.len() {
                    0..=20 => String::new(),
                    n => format!("\n  and {} more", n - 20),
                };
                bail!(
                    "{} unrelated procs are named {name}. Give the full path of one:\n  {}{more}",
                    labels.len(),
                    labels[..labels.len().min(20)].join("\n  "),
                );
            },
        }
    }

    /// The definitions of a name that don't override another one.
    fn tops(&self, name: &str) -> Vec<ProcId> {
        let tops = self.named(name).iter().copied();
        tops.filter(|&id| self.procs[id].parent.is_none()).collect()
    }

    /// The definitions on subtypes that replace this one.
    pub fn overrides(&self, id: ProcId) -> Vec<ProcId> {
        let proc = &self.procs[id];
        self.others_under(&proc.name, proc.ty, id)
    }

    fn others_under(&self, name: &str, ty: TypeId, except: ProcId) -> Vec<ProcId> {
        // The root holds the global procs, and nothing overrides those.
        if self.types[ty].path.is_empty() {
            return Vec::new();
        }
        let all = self.named(name).iter().copied();
        all.filter(|&id| {
            let proc = &self.procs[id];
            id != except && proc.active && proc.ty != ty && self.is_subtype(proc.ty, ty)
        })
        .collect()
    }

    /// The other definitions a call may run, depending on the real type of the object.
    pub fn alternatives(&self, edge: &Edge) -> Vec<ProcId> {
        match (edge.dst, edge.recv) {
            (Some(dst), Some(recv)) if edge.kind.dispatches() => {
                self.others_under(&edge.name, recv, dst)
            },
            _ => Vec::new(),
        }
    }

    /// Every place that uses this definition, in the order of the source.
    pub fn uses(&self, id: ProcId) -> Vec<Use> {
        let mut uses: Vec<Use> = self.edges_to[id]
            .iter()
            .map(|&edge| Use {
                edge,
                possible: false,
            })
            .collect();
        let proc = &self.procs[id];
        // `..()` is the only way to reach a definition that a later one on the same type replaced.
        if proc.active {
            let named = self.dispatched.get(&proc.name).map_or(&[][..], Vec::as_slice);
            uses.extend(
                named
                    .iter()
                    .copied()
                    .filter(|&edge| {
                        let edge = &self.edges[edge];
                        edge.dst != Some(id)
                            && edge.recv.is_some_and(|recv| self.is_subtype(proc.ty, recv))
                    })
                    .map(|edge| Use {
                        edge,
                        possible: true,
                    }),
            );
        }
        uses.sort_by_key(|u| {
            let edge = &self.edges[u.edge];
            (edge.file.map(|f| self.file(f)), edge.line)
        });
        uses
    }

    /// Calls to a proc of this name on something whose type the source doesn't tell.
    pub fn unresolved(&self, id: ProcId) -> Vec<&Edge> {
        let proc = &self.procs[id];
        let global = self.types[proc.ty].path.is_empty();
        let named = self.unresolved.get(&proc.name).map_or(&[][..], Vec::as_slice);
        let mut edges: Vec<&Edge> = named
            .iter()
            .map(|&edge| &self.edges[edge])
            // `x:foo()` can't reach a global proc.
            .filter(|edge| !global || edge.kind == Kind::Dynamic)
            .collect();
        edges.sort_by_key(|edge| (edge.file.map(|f| self.file(f)), edge.line));
        edges
    }

    /// The definition that the others of its line override.
    pub fn top(&self, mut id: ProcId) -> ProcId {
        while let Some(parent) = self.procs[id].parent {
            id = parent;
        }
        id
    }

    pub fn edges_from(&self, id: ProcId) -> impl Iterator<Item = &Edge> {
        self.edges_from[id].iter().map(|&edge| &self.edges[edge])
    }

    /// The procs that can end up in this one, by how many calls away they are.
    pub fn impact(&self, id: ProcId, depth: usize) -> Vec<Level> {
        let sure = self.reach(id, depth, false);
        let sure: HashSet<ProcId> = sure.into_iter().flatten().collect();
        self.reach(id, depth, true)
            .into_iter()
            .map(|procs| Level {
                sure: procs.iter().filter(|id| sure.contains(id)).count(),
                procs,
            })
            .collect()
    }

    fn reach(&self, id: ProcId, depth: usize, possible: bool) -> Vec<Vec<ProcId>> {
        let mut seen = HashSet::from([id]);
        let mut levels: Vec<Vec<ProcId>> = Vec::new();
        let mut from = vec![id];
        for _ in 0..depth {
            let mut next = Vec::new();
            for id in from {
                for used in self.uses(id) {
                    if used.possible && !possible {
                        continue;
                    }
                    if let Some(src) = self.edges[used.edge].src
                        && seen.insert(src)
                    {
                        next.push(src);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            next.sort_by_key(|&id| {
                let proc = &self.procs[id];
                (proc.file.map(|f| self.file(f)), proc.line)
            });
            levels.push(next.clone());
            from = next;
        }
        levels
    }

    /// Types and procs whose name contains the text, best match first.
    pub fn search(&self, text: &str, limit: usize) -> (Vec<TypeId>, Vec<ProcId>) {
        let text = text.trim().trim_end_matches("()").to_lowercase();
        let rank = |name: &str| {
            let name = name.to_lowercase();
            match name.find(&text)? {
                0 if name.len() == text.len() => Some((0, 0)),
                0 => Some((1, name.len())),
                _ => Some((2, name.len())),
            }
        };
        let whole_path = text.contains('/');

        let mut types: Vec<_> = (0..self.types.len())
            .filter_map(|id| {
                let path = &self.types[id].path;
                let name = match whole_path {
                    true => path.as_str(),
                    false => path.rsplit('/').next()?,
                };
                Some((rank(name)?, path.len(), id))
            })
            .collect();
        types.sort();

        let mut procs: Vec<_> = (0..self.procs.len())
            .filter(|&id| self.procs[id].parent.is_none())
            .filter_map(|id| match whole_path {
                true => Some((rank(&self.label(id))?, id)),
                false => Some((rank(&self.procs[id].name)?, id)),
            })
            .collect();
        procs.sort();

        (
            types.into_iter().map(|(_, _, id)| id).take(limit).collect(),
            procs.into_iter().map(|(_, id)| id).take(limit).collect(),
        )
    }

    /// Whether code is under a type (`/mob/living`) or a folder or file (`code/modules/mob`).
    pub fn is_within(&self, src_type: TypeId, file: Option<usize>, within: &str) -> bool {
        if within.starts_with('/') {
            let within = within.trim_end_matches('/');
            let path = &self.types[src_type].path;
            path.strip_prefix(within)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        } else {
            let within = within.replace('\\', "/");
            file.is_some_and(|f| self.file(f).starts_with(&within))
        }
    }
}

fn push(map: &mut HashMap<String, Vec<usize>>, key: &str, value: usize) {
    match map.get_mut(key) {
        Some(list) => list.push(value),
        None => {
            map.insert(key.to_owned(), vec![value]);
        },
    }
}

pub fn did_you_mean<S: AsRef<str>>(similar: &[S]) -> String {
    let similar: Vec<&str> = similar.iter().map(AsRef::as_ref).collect();
    match similar[..] {
        [] => String::new(),
        _ => format!(". Did you mean:\n  {}", similar.join("\n  ")),
    }
}
