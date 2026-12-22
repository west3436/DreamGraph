# Benchmark

Does DreamGraph help Claude with DM code? This gives Claude the same tasks on vgstation13 with and without DreamGraph, and scores the answers without asking DreamGraph.

## Tasks

They are in `tasks.json`, all on one vgstation13 commit.

| Task | What it tests |
|---|---|
| `rename-cell-updateicon` | Rename a proc used in many files, when unrelated types have a proc with the same name |
| `rename-closet-open` | Rename a proc that has overrides and a very common name |
| `callers-mecha-use_power` | List every call of a proc, when other types have a proc and a variable with that name |
| `callers-ghostize` | Control: a unique name, where text search is enough |
| `uses-closet-welded` | List every read and write of a variable, when other types have one with that name |

## Scoring

The answer keys come from OpenDream's compiler. `keys` renames the proc or variable where it is defined, and every line the compiler then complains about is a use. It fixes those lines and compiles again, until there are no errors.

- A list is right if it has exactly the lines in the key.
- A rename is right if it compiles, nothing was missed, and no unrelated proc was renamed. Compiling alone isn't enough: renaming every proc of that name compiles too.

## What each run gets

Every run is a Claude Code subagent, started fresh in its own copy of the code. All of them get the same task, model and file tools (read, search, edit and write). Half are also told about DreamGraph and may run it from the command line. No run can compile. `collect` reads each subagent's record and reports any tool use that wasn't allowed.

Things to know when reading the results:

- All five tasks ask what uses a proc or variable, which is what DreamGraph is for. Many searches in real work are for
  other things, so the results show the best case, not the saving on a day's work.
- The runs with DreamGraph get a longer prompt that describes its commands, since the graph isn't connected as an MCP server here. The lookups and their output are the same.
- The copies have the code but not the icons, sounds or most maps, so text search has less to wade through than in the full repository.
- The graph is built before the run starts. After an edit it refreshes by itself, and that time counts.

## Running it

You need Python 3.11 or later, Git, Claude Code, a clone of vgstation13, and OpenDream's DMCompiler as a release build. The working folder, `target/bench`, takes about 2 GB, and the copies for 20 runs take about 1 GB.

```
python bench/bench.py setup --source PATH_TO_VGSTATION13 --compiler PATH_TO_DMCOMPILER
python bench/bench.py keys --compiler PATH_TO_DMCOMPILER
python bench/bench.py check --compiler PATH_TO_DMCOMPILER
python bench/bench.py prepare --source PATH_TO_VGSTATION13 --dreamgraph PATH_TO_DREAMGRAPH --runs FOLDER
```

`check` scores answers that are known to be right or wrong, to test the scoring itself. `prepare` makes the copies and writes a prompt for each to `FOLDER/prompts`. Keep `FOLDER` outside this repository, so that its path doesn't mention DreamGraph.

Then ask Claude Code to start one general-purpose subagent for each prompt, with the prompt word for word. When they are done, score them. The records are in `~/.claude/projects/PROJECT/SESSION/subagents`.

```
python bench/bench.py collect --records RECORDS_FOLDER --compiler PATH_TO_DMCOMPILER
```

`--reps` and `--task` choose how many runs to prepare, and of which tasks. Results are in `target/bench/results`, with everything each subagent did. Two runs of each task are enough to see whether a difference is worth measuring, not to put a number on it.
