# DreamGraph

The call graph of a BYOND DM codebase, for people and coding agents. It answers what calls a proc, what a proc
calls, and what a change could affect.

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
```

- Global procs are `/proc/foo`. A bare name like `forceMove` works if only one type declares it.
- `~` marks a call on a parent type, which only reaches the proc if the object turns out to be of the subtype.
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

## What it can't see

- Calls by a name in a string, such as `call(x, "name")()`. It does see `nameof(x::foo())` and `/obj/proc/foo`, and
  lists them as "by name, not called here".
- Calls on a variable with no declared type.
- Which handlers an event runs, reads and writes of variables, TGUI, and maps.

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
