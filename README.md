# DreamGraph

A map of a BYOND DM codebase, for people and coding agents. It answers what calls a proc, what a proc calls, what
reads or sets a variable, and what a change could affect.

Unlike a text search, it knows the declared type of each variable, follows overrides and `..()`, and sees calls made
inside macros. It reads the source only, so it works the same for BYOND and OpenDream projects, and nothing has to be
running.

## Install

Needs [Rust](https://rustup.rs) 1.95 or later. In this folder:

```sh
cargo install --path .
```

## Use

Run it in the project's folder, or name the project with `--project`:

```sh
dreamgraph search forceMove
dreamgraph show /mob/living/death --source
dreamgraph callers /atom/movable/forceMove --within code/modules/mob
dreamgraph callees /mob/living/death
dreamgraph impact /mob/living/adjustBruteLoss --depth 3
dreamgraph uses /obj/structure/closet/welded --changes
```

- Global procs are `/proc/foo`, and global variables `/var/foo`. A bare name like `forceMove` works if only one type
  declares it.
- `uses` lists what reads and sets a variable, and which subtypes start with another value. `--changes` leaves out the
  places that only read it. Asking about a subtype, like `/obj/structure/closet/crate/welded`, leaves out code that is
  only for other subtypes.
- `~` marks a use on a parent type, which only reaches this one if the object turns out to be of the subtype.
- In Git Bash, leave off the first slash (`mob/living/death`), or it turns into a Windows path.

The first lookup builds the graph, and later ones rebuild it if the source changed. On /vg/station's 3,200 files that
takes about 3 seconds, or up to half a minute if Windows hasn't read the files recently.

For code behind an `#ifdef`, set the define once with `dreamgraph index -D OPENDREAM`. It is kept until the next
`dreamgraph index`.

## Use from a coding agent

`dreamgraph mcp` serves the same lookups over [MCP](https://modelcontextprotocol.io). For Claude Code, in the
project's folder:

```sh
claude mcp add dreamgraph -- dreamgraph mcp
```

It answers about the folder it was started in, and each answer says which that is. To ask about another checkout, such
as a git worktree or a pull request, the agent passes its folder as `project`. Each checkout gets its own graph.

It is for questions about procs and variables. Text search is still the way to find defines, text and maps.

## What it can't see

- For certain, what a call reaches when the variable has no declared type, or when the proc is named in a string, as in
  `call(x, "name")()`. The same goes for variables, as in `x:name`. Those of the same name are listed last, as uses
  that may or may not be of this one.
- Calls that pick the proc while they run, as in `call(x, name)()`.
- Code behind an `#ifdef` that is off.
- Variables picked by name while it runs, as in `x.vars[name]`, though it does see `x.vars["name"]`.
- Which handlers an event runs, TGUI, and maps, which can set variables too.

So "nothing uses it" isn't proof that a proc or variable is unused. Search for its name as text too.

It does see `nameof(x::foo())` and `/obj/proc/foo`, and lists them as "by name, not called here".

## The database

The graph is a SQLite file in `.dreamgraph`, beside the `.dme`, which git ignores by itself. You can query it with any
SQLite tool; the tables are described at the top of [src/index.rs](src/index.rs). For example, the procs that are
called from the most places:

```sql
select type.path, proc.name, count(*) as places
from edge join proc on proc.id = edge.dst join type on type.id = proc.type
where proc.file is not null
group by proc.id order by places desc limit 20;
```

## Tests

```sh
cargo test
```

## License

GPL-3.0-or-later. The parser is [SpacemanDMM](https://github.com/SpaceManiac/SpacemanDMM)'s, and
[src/walk.rs](src/walk.rs) is adapted from its "find references".
