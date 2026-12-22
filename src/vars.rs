//! Finds variables and what uses them.
//!
//! There are several times more of these than calls, so they are read from the database when
//! they are asked for, not loaded with the graph.

use anyhow::{Context as _, Result, bail};
use rusqlite::{Connection, Row, params};

use crate::graph::{Graph, ProcId, TypeId, did_you_mean, meta, open};
use crate::walk::Access;

pub struct Var {
    id: i64,
    pub ty: TypeId,
    pub name: String,
    /// Its declared type, like `list/obj/item`.
    pub of: String,
    pub value: Option<String>,
    pub file: Option<usize>,
    pub line: usize,
}

pub struct Found {
    pub var: Var,
    /// The type that was asked about, which may have inherited the variable.
    pub on: TypeId,
}

pub struct Use {
    pub src: Option<ProcId>,
    pub src_type: TypeId,
    pub access: Access,
    pub recv: Option<TypeId>,
    pub file: Option<usize>,
    pub line: usize,
}

const VAR: &str = "select id, type, name, of, value, file - 1, line from var";
const USE: &str = "select src - 1, src_type, kind, recv, file - 1, line from var_use";

fn var(r: &Row) -> rusqlite::Result<Var> {
    Ok(Var {
        id: r.get(0)?,
        ty: r.get(1)?,
        name: r.get(2)?,
        of: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        value: r.get(4)?,
        file: r.get(5)?,
        line: r.get::<_, Option<usize>>(6)?.unwrap_or(0),
    })
}

pub struct Vars<'g> {
    graph: &'g Graph,
    conn: Connection,
}

impl<'g> Vars<'g> {
    pub fn open(graph: &'g Graph) -> Result<Vars<'g>> {
        let conn = open(&graph.db)?;
        // Keeps a rebuild from changing the numbers while they are being read.
        conn.execute_batch("begin")?;
        if meta(&conn, "built")? != graph.built {
            bail!("the graph was rebuilt just now, so ask again");
        }
        Ok(Vars { graph, conn })
    }

    fn vars(&self, filter: &str, name: &str) -> Result<Vec<Var>> {
        let mut stmt = self.conn.prepare(&format!("{VAR} where {filter} order by id"))?;
        let found = stmt.query_map([name], var)?.collect::<Result<_, _>>()?;
        Ok(found)
    }

    /// `/mob/living/var/health`, or `/var/foo` for a global one.
    pub fn label(&self, var: &Var) -> String {
        format!("{}/var/{}", self.graph.types[var.ty].path, var.name)
    }

    pub fn place(&self, var: &Var) -> String {
        match var.file {
            Some(file) => format!("{}:{}", self.graph.file(file), var.line),
            None => "built into BYOND".to_owned(),
        }
    }

    /// Finds a variable from `/mob/living/health`, `/mob/living/var/health`, `/var/foo` or `health`.
    pub fn find(&self, spec: &str) -> Result<Found> {
        let spec = spec.trim();
        let mut parts: Vec<&str> = spec.split('/').filter(|p| !p.is_empty()).collect();
        let Some(name) = parts.pop() else {
            bail!("no variable was named");
        };
        let mut rooted = spec.starts_with('/') || !parts.is_empty();
        // What comes after `var` is the variable's own type: `/obj/var/list/things`.
        if let Some(at) = parts.iter().position(|p| *p == "var") {
            parts.truncate(at);
            rooted = true;
        }

        let mut declared = self.vars("name = ? and declares", name)?;
        let labels = |vars: &[Var]| -> Vec<String> { vars.iter().map(|v| self.label(v)).collect() };
        if !rooted {
            return match declared.len() {
                0 => {
                    let similar = labels(&self.search(name, 10)?);
                    bail!("there is no variable named {name}{}", did_you_mean(&similar));
                },
                1 => {
                    let var = declared.remove(0);
                    Ok(Found { on: var.ty, var })
                },
                n => {
                    let shown = labels(&declared[..n.min(20)]).join("\n  ");
                    let more = match n {
                        0..=20 => String::new(),
                        n => format!("\n  and {} more", n - 20),
                    };
                    bail!(
                        "{n} unrelated variables are named {name}. Give the full path of one:\n  {shown}{more}"
                    );
                },
            };
        }

        let path: String = parts.iter().flat_map(|p| ["/", p]).collect();
        let on = self.graph.type_named(&path)?;
        let mut current = Some(on);
        while let Some(ty) = current {
            // Objects don't have the global variables, which are on the root type.
            if (ty == on || !self.graph.types[ty].path.is_empty())
                && let Some(at) = declared.iter().position(|v| v.ty == ty)
            {
                let var = declared.swap_remove(at);
                return Ok(Found { var, on });
            }
            current = self.graph.types[ty].parent;
        }
        let similar = labels(&declared[..declared.len().min(10)]);
        let on = match path.is_empty() {
            true => "there is no global variable".to_owned(),
            false => format!("{path} has no variable"),
        };
        bail!("{on} named {name}{}", did_you_mean(&similar));
    }

    /// Types that give the variable another starting value: the nearest that the type asked about
    /// gets its own from, if any, and those under it.
    pub fn other_values(&self, found: &Found) -> Result<(Option<Var>, Vec<Var>)> {
        let mut vars = self.vars("name = ? and not declares", &found.var.name)?;
        let mut current = Some(found.on);
        let mut own = None;
        while let Some(ty) = current
            && ty != found.var.ty
        {
            if let Some(at) = vars.iter().position(|v| v.ty == ty) {
                own = Some(vars.remove(at));
                break;
            }
            current = self.graph.types[ty].parent;
        }
        vars.retain(|v| self.graph.is_subtype(v.ty, found.on));
        Ok((own, vars))
    }

    /// How many are declared in the project, and how many uses of any there are.
    pub fn counts(&self) -> Result<(usize, usize)> {
        let count = |sql: &str| self.conn.query_row(sql, [], |r| r.get(0));
        Ok((
            count("select count(*) from var where declares and file is not null")?,
            count("select count(*) from var_use")?,
        ))
    }

    fn uses(&self, filter: &str, value: &dyn rusqlite::ToSql) -> Result<Vec<Use>> {
        let mut stmt = self.conn.prepare(&format!("{USE} where {filter}"))?;
        let mut rows = stmt.query(params![value])?;
        let mut uses = Vec::new();
        while let Some(r) = rows.next()? {
            let kind = r.get_ref(2)?.as_str()?;
            uses.push(Use {
                src: r.get(0)?,
                src_type: r.get(1)?,
                access: Access::from_name(kind).with_context(|| format!("unknown use {kind}"))?,
                recv: r.get(3)?,
                file: r.get(4)?,
                line: r.get::<_, Option<usize>>(5)?.unwrap_or(0),
            });
        }
        uses.sort_by_key(|u| (u.file.map(|f| self.graph.file(f)), u.line));
        Ok(uses)
    }

    /// Every use on the type asked about, its subtypes and its parents, in the order of the source.
    pub fn uses_of(&self, found: &Found) -> Result<Vec<Use>> {
        let mut uses = self.uses("var = ?", &found.var.id)?;
        uses.retain(|u| {
            u.recv.is_none_or(|recv| {
                self.graph.is_subtype(recv, found.on) || self.graph.is_subtype(found.on, recv)
            })
        });
        Ok(uses)
    }

    /// Uses of a variable of this name on something that may be of the type asked about, though the
    /// source doesn't say so.
    pub fn unresolved(&self, found: &Found) -> Result<Vec<Use>> {
        // `x:foo` can't reach a global variable.
        if self.graph.types[found.var.ty].path.is_empty() {
            return Ok(Vec::new());
        }
        let mut uses = self.uses("name = ?", &found.var.name)?;
        uses.retain(|u| u.recv.is_none_or(|recv| self.graph.is_subtype(found.on, recv)));
        Ok(uses)
    }

    /// Variables whose name contains the text, best match first.
    pub fn search(&self, text: &str, limit: usize) -> Result<Vec<Var>> {
        let text = text.trim().to_lowercase();
        let name = text.rsplit('/').next().unwrap_or_default();
        let mut vars = self.vars("declares and instr(lower(name), ?)", name)?;
        if text.contains('/') {
            vars.retain(|v| {
                let label = self.label(v).to_lowercase();
                label.contains(&text) || label.replace("/var/", "/").contains(&text)
            });
        }
        vars.sort_by_key(|v| {
            let at = v.name.to_lowercase().find(name).unwrap_or(0);
            (at.min(1), v.name.len(), v.id)
        });
        vars.truncate(limit);
        Ok(vars)
    }
}
