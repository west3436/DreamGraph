"""Benchmark Claude on DM tasks with and without DreamGraph. See README.md."""

import argparse
import collections
import concurrent.futures as futures
import datetime
import json
import os
import pathlib
import queue
import random
import re
import shutil
import stat
import statistics
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
ERROR = re.compile(r"^Error (OD\d+) at (.+?):(\d+):(\d+): (.*)$", re.M)
TOOLS = ("Read", "Grep", "Glob", "Edit", "Write")
REPORTING = ("SubagentHandback",)
TOKENS = ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens")
ARMS = ("without", "with")

PROMPT = """Do this coding task in the codebase in {folder}, which is a copy made for this task.

{rules}

{task}

When you are done, answer with one short sentence."""

WITHOUT = "Use only the Read, Grep, Glob, Edit and Write tools, and only inside that folder. Don't run commands, and don't start other agents."

WITH = """Use only the Read, Grep, Glob, Edit and Write tools, and only inside that folder. Don't start other agents. You can also use Bash, but only to run DreamGraph, which looks things up in a graph of this code's types, procs, variables and calls:

{program} --project {folder} COMMAND

- search TEXT: find DM types, procs and variables by part of their name or path.
- show PROC [--source]: show a proc: where it is, its arguments, what it overrides and what overrides it. With --source, also its code with line numbers.
- callers PROC [--within TYPE_OR_FOLDER] [--direct] [--limit N]: list every place that calls or names a proc, by file and line. Calls on a parent type, which reach it only for some objects, are marked with ~; --direct leaves them out.
- uses VAR [--within TYPE_OR_FOLDER] [--changes] [--limit N]: list every place that reads or sets a variable, by file and line, and the types that start with another value. --changes leaves out the places that only read it. Uses it can't place are listed last.
- callees PROC [--builtins]: list what a proc calls, and how many overrides each call may run instead.
- impact PROC [--depth N]: show what a change to a proc could affect, by distance and folder.

Write a proc without its first slash, like mob/living/death, or proc/foo for a global one, and a variable like mob/living/health, or var/foo for a global one."""


# --- Files. Latin-1 keeps every byte as it was, whatever encoding a file is in.


def read(path):
    with open(path, encoding="latin-1", newline="") as f:
        return f.read()


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="latin-1", newline="") as f:
        f.write(text)


def remove_tree(path):
    def writable(function, name, _):
        os.chmod(name, stat.S_IWRITE)
        function(name)

    if path.exists():
        shutil.rmtree(path, onerror=writable)


def git(folder, *args):
    done = subprocess.run(["git", *args], cwd=folder, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if done.returncode:
        sys.exit(f"git {' '.join(args)} failed in {folder}:\n{done.stderr}")
    return done.stdout


def dm_files(folder):
    return [f for f in git(folder, "ls-files", "*.dm").split("\n") if f]


def code_only(text):
    """The text without comments, so that a name in a comment doesn't count."""
    pattern = r'"(?:\\.|[^"\\\n])*"|\'[^\'\n]*\'|//[^\n]*|/\*.*?\*/'
    return re.sub(pattern, lambda m: " " if m[0].startswith("/") else m[0], text, flags=re.S)


# --- Copies of the codebase and the compiler


def clone(source, folder, commit, sparse=None):
    subprocess.run(["git", "clone", "-q", "--shared", "--no-checkout", str(source), str(folder)], check=True)
    git(folder, "config", "core.autocrlf", "false")
    if sparse:
        git(folder, "sparse-checkout", "set", "--no-cone", *sparse)
    git(folder, "checkout", "-q", commit)


class Judge:
    """A full copy of the codebase that answers are compiled in."""

    def __init__(self, folder, compiler, dme):
        self.folder, self.compiler, self.dme = folder, compiler, dme

    def reset(self):
        git(self.folder, "checkout", "-q", ".")
        git(self.folder, "clean", "-fdq")

    def compile(self):
        done = subprocess.run(
            [str(self.compiler), "--suppress-unimplemented", str(self.folder / self.dme)],
            capture_output=True, text=True, encoding="utf-8", errors="replace",
        )
        (self.folder / self.dme).with_suffix(".json").unlink(missing_ok=True)
        errors = [(m[2].replace("\\", "/"), int(m[3]), int(m[4]), m[5]) for m in ERROR.finditer(done.stdout)]
        if not errors and "Compilation succeeded" not in done.stdout:
            errors = [("", 0, 0, "The compiler stopped: " + (done.stderr.strip() or done.stdout.strip())[:300])]
        return errors


class Bench:
    def __init__(self, args):
        self.args = args
        self.config = json.loads((HERE / "tasks.json").read_text("utf-8"))
        self.tasks = {t["id"]: t for t in self.config["tasks"]}
        self.work = pathlib.Path(args.work).resolve()
        self.keys = self.work / "keys"
        self.results = self.work / "results"
        self.judges = queue.Queue()
        for i in range(args.judges):
            self.judges.put(Judge(self.work / f"judge{i}", pathlib.Path(args.compiler).resolve(), self.config["dme"]))

    def with_judge(self, function, *args):
        judge = self.judges.get()
        try:
            judge.reset()
            return function(judge, *args)
        finally:
            judge.reset()
            self.judges.put(judge)

    # --- Setup and answer keys

    def setup(self):
        self.work.mkdir(parents=True, exist_ok=True)
        for judge in list(self.judges.queue):
            if not judge.folder.exists():
                print("copying", judge.folder)
                clone(self.args.source, judge.folder, self.config["commit"])
        errors = self.with_judge(lambda judge: judge.compile())
        print("unchanged codebase:", len(errors), "compile errors", *errors[:5], sep="\n")
        if errors:
            sys.exit("It has to compile before anything can be scored")

    def make_keys(self):
        self.parallel(lambda t: self.with_judge(self.make_key, t), self.chosen())
        self.find_unchecked()
        for task in self.chosen():
            self.key(task)

    def make_key(self, judge, task):
        """Rename the thing, then let the compiler say what else has to change."""
        old, new = task["name"], task.get("new", task["name"] + "_renamed_for_the_key")
        definitions = 0
        if "declaration" in task:
            path = judge.folder / task["declaration"]["file"]
            text, line = read(path), task["declaration"]["line"]
            if text.count(line) != 1:
                sys.exit(f"{task['id']}: the declaration is there {text.count(line)} times")
            write(path, text.replace(line, re.sub(rf"\b{old}\b", new, line)))
            definitions = 1
        else:
            pattern = definition(task["type"], old)
            for file in dm_files(judge.folder):
                text = read(judge.folder / file)
                changed, count = pattern.subn(rf"\g<1>{new}\2", text)
                if count:
                    write(judge.folder / file, changed)
                    definitions += count
        # The unchanged code has no errors, so each error here is a use that still has the
        # old name. Go by its line: the message can name another part of the statement.
        uses = set()
        for _ in range(8):
            errors = judge.compile()
            for file, line, column, message in errors:
                if not file:
                    sys.exit(f"{task['id']}: {message}")
                uses.add((file, line))
                rename_at(judge.folder / file, line, column, old, new)
            if not errors:
                break
        else:
            sys.exit(f"{task['id']}: still has errors: {errors[:5]}")
        words = sum(len(re.findall(rf"\b{old}\b", read(judge.folder / f))) for f in dm_files(judge.folder))
        key = {
            "definitions": definitions,
            "uses": sorted(uses),
            "same word elsewhere": words,
            "files": {f: read(judge.folder / f) for f in git(judge.folder, "diff", "--name-only").split("\n") if f},
        }
        self.keys.mkdir(exist_ok=True)
        (self.keys / f"{task['id']}.json").write_text(json.dumps(key), "utf-8")
        files = len({f for f, _ in uses})
        print(f"{task['id']}: {definitions} definitions, {len(uses)} lines that use it in {files} files, "
              f"{words} other places with the word '{old}'")

    def key(self, task):
        key = json.loads((self.keys / f"{task['id']}.json").read_text("utf-8"))
        found = {(f, n) for f, n in key["uses"]}
        by_hand = task.get("by_hand", {})
        kinds = {kind: {split_place(p) for p in by_hand.get(kind, [])} for kind in ("uses", "either", "not")}
        # The compiler doesn't check a:b or a name in a string, so a person has to say what those are.
        unknown = {(f, n) for f, n in key["unchecked"]} - found - set.union(*kinds.values())
        if unknown:
            sys.exit(f"{task['id']}: add these to by_hand in tasks.json: {sorted(unknown)}")
        key["uses"] = sorted(found | kinds["uses"])
        key["either"] = kinds["either"]
        return key

    def find_unchecked(self):
        """Put the lines the compiler can't judge into the keys."""
        folder = self.work / "judge0"
        for task in self.chosen():
            path, name = self.keys / f"{task['id']}.json", task["name"]
            key = json.loads(path.read_text("utf-8"))
            call = r"\s*\(" if "declaration" not in task else ""
            colon, quoted = re.compile(rf"[\w)\]]\??:{name}\b{call}"), re.compile(rf"([\"']){name}\1")
            lookup = re.compile(rf"\bproc/{name}\b(?!\s*\()|\bnameof\([^)]*\b{name}\b")
            key["unchecked"], strings = [], 0
            for file in dm_files(folder):
                text = read_original(folder, file) if name in read(folder / file) else ""
                for n, line in enumerate(text.split("\n"), 1):
                    if colon.search(line) or lookup.search(line):
                        key["unchecked"].append((file, n))
                    elif quoted.search(line):
                        strings += 1
            path.write_text(json.dumps(key), "utf-8")
            print(f"{task['id']}: {len(key['unchecked'])} lines the compiler can't judge {key['unchecked']}, {strings} with the name as a string")

    # --- Scoring

    def score(self, task, files, answer):
        """`files` are the changed files (None for a deleted one), `answer` is answer.txt."""
        if task["kind"] == "list":
            return self.score_list(task, answer)
        return self.with_judge(self.score_rename, task, files)

    def score_list(self, task, answer):
        key = self.key(task)
        either = {(f.lower(), n) for f, n in key["either"]}
        key = {(f.lower(), n) for f, n in key["uses"]}
        given = set()
        for line in answer.splitlines():
            m = re.match(r"^[\s\-*`]*(?:\./)?([^:`]+?\.dm):(\d+)", line.replace("\\", "/"))
            if m:
                given.add((m[1].lower(), int(m[2])))
        return grade(len(key & given), key - given, given - key - either)

    def score_rename(self, judge, task, files):
        key, new = self.key(task), task["new"]
        for file, text in files.items():
            if text is None:
                (judge.folder / file).unlink(missing_ok=True)
            else:
                write(judge.folder / file, text)
        count = lambda text: len(re.findall(rf"\b{new}\b", code_only(text or "")))
        want = {f: count(t) for f, t in key["files"].items()}
        have = {f: count(t) for f, t in files.items()}
        every = sorted(set(want) | set(have))
        right = sum(min(want.get(f, 0), have.get(f, 0)) for f in every)
        missed = [f for f in every for _ in range(want.get(f, 0) - have.get(f, 0))]
        extra = [f for f in every for _ in range(have.get(f, 0) - want.get(f, 0))]
        errors = judge.compile()
        result = grade(right, missed, extra)
        result["compile_errors"] = len(errors)
        result["correct"] = result["correct"] and not errors
        return result

    def check(self):
        """Score answers that are known to be right or wrong."""
        cases = []
        for task in self.chosen():
            key = self.key(task)
            if task["kind"] == "list":
                lines = [f"{f}:{n}" for f, n in key["uses"]]
                cases += [
                    (task, "the key itself", True, {}, "\n".join(lines)),
                    (task, "one missing", False, {}, "\n".join(lines[1:])),
                    (task, "one too many", False, {}, "\n".join(lines + ["code/world.dm:1"])),
                    (task, "nothing", False, {}, ""),
                ]
                continue
            source, old, new = self.work / "judge0", task["name"], task["new"]
            files = key["files"]
            file, line = key["uses"][0]
            missed_call = undo_line(source, files, file, line)
            defs = definition(task["type"], old)
            overriding = [f for f in files if defs.search(git(source, "show", f"HEAD:{f}"))]
            at = next(i for i, l in enumerate(git(source, "show", f"HEAD:{overriding[-1]}").split("\n"), 1) if defs.match(l))
            blanket = {"proc": {}, "word": {}}
            originals = {f: read_original(source, f) if f in files else read(source / f) for f in dm_files(source)}
            for f, text in originals.items():
                for kind, pattern in (("proc", rf"\b{old}(?=\s*\()"), ("word", rf"\b{old}\b")):
                    changed = re.sub(pattern, new, text)
                    if changed != text:
                        blanket[kind][f] = changed
            cases += [
                (task, "the reference rename", True, files, ""),
                (task, "one call left behind", False, missed_call, ""),
                (task, "one definition left behind", False, undo_line(source, files, overriding[-1], at), ""),
                (task, "every proc of that name renamed", False, blanket["proc"], ""),
                (task, "every place with that word changed", False, blanket["word"], ""),
                (task, "nothing", False, {}, ""),
            ]

        def one(case):
            task, name, expected, files, answer = case
            result = self.score(task, files, answer)
            ok = result["correct"] == expected
            print(f"{'ok  ' if ok else 'BAD '} {task['id']}: {name} -> {describe(result)}")
            return ok

        if not all(self.parallel(one, cases)):
            sys.exit("Some answers were scored wrongly")

    # --- Runs. Claude does these with subagents: one for each prompt that prepare writes.

    def prepare(self):
        folder = pathlib.Path(self.args.runs).resolve()
        jobs = [(t["id"], arm, n) for n in range(1, self.args.reps + 1) for t in self.chosen() for arm in ARMS]
        random.Random(self.args.seed).shuffle(jobs)  # so that a folder's name says nothing about the run
        plan = []
        for i, (task, arm, n) in enumerate(jobs, 1):
            copy = folder / f"run-{i:02}"
            rules = WITH if arm == "with" else WITHOUT
            prompt = PROMPT.format(rules=rules.format(program=self.args.dreamgraph, folder=copy.as_posix()),
                                   folder=copy.as_posix(), task=self.tasks[task]["prompt"])
            plan.append({"id": copy.name, "folder": copy.as_posix(), "task": task, "arm": arm, "run": n, "prompt": prompt})
        with futures.ThreadPoolExecutor(4) as pool:
            list(pool.map(self.fresh_copy, plan))
        (folder / "prompts").mkdir(exist_ok=True)
        for p in plan:
            (folder / "prompts" / f"{p['id']}.txt").write_text(p["prompt"], "utf-8")
        (self.work / "plan.json").write_text(json.dumps(plan, indent=2), "utf-8")
        print(f"{len(plan)} copies in {folder}, with a prompt for each in {folder / 'prompts'}")

    def fresh_copy(self, plan):
        folder = pathlib.Path(plan["folder"])
        remove_tree(folder)
        clone(self.args.source, folder, self.config["commit"], self.config["checkout"])
        if plan["arm"] == "with":
            subprocess.run([self.args.dreamgraph, "--project", str(folder), "index"], check=True, capture_output=True)

    def collect(self):
        records = {}
        for path in pathlib.Path(self.args.records).glob("agent-*.jsonl"):
            lines = [json.loads(l) for l in path.read_text("utf-8").splitlines() if l.strip()]
            asked = next((text_of(l["message"]["content"]) for l in lines if l["type"] == "user" and not l.get("isMeta")), "")
            records[" ".join(asked.split())] = (path, lines)
        plan = json.loads((self.work / "plan.json").read_text("utf-8"))
        ready = [p for p in plan if " ".join(p["prompt"].split()) in records]
        print(f"{len(ready)} of {len(plan)} runs have a record")
        self.parallel(lambda p: self.collect_one(p, *records[" ".join(p["prompt"].split())]), ready)
        self.report()

    def collect_one(self, plan, path, lines):
        task, folder = self.tasks[plan["task"]], pathlib.Path(plan["folder"])
        files = {}
        for line in git(folder, "status", "--porcelain", "--untracked-files=all").split("\n"):
            name = line[3:].strip('"')
            if name.endswith(".dm"):
                files[name] = read(folder / name) if (folder / name).exists() else None
        answer = folder / "answer.txt"
        answer = answer.read_text("utf-8", "replace") if answer.exists() else ""

        # A message is recorded once for each part of it, each time with its token counts so far.
        messages, uses = {}, []
        for line in lines:
            if line["type"] != "assistant":
                continue
            seen = messages.setdefault(line["message"]["id"], collections.Counter())
            for kind in TOKENS:
                seen[kind] = max(seen[kind], line["message"].get("usage", {}).get(kind) or 0)
            uses += [b for b in line["message"]["content"] if b.get("type") == "tool_use"]
        # The record starts with older messages from the session, so time it from the prompt.
        when = lambda l: datetime.datetime.fromisoformat(l["timestamp"].replace("Z", "+00:00"))
        asked = next(l for l in lines if l["type"] == "user" and not l.get("isMeta"))
        ended = [l for l in lines if l["type"] == "assistant"][-1]
        # What each message was answering: everything the agent had in front of it by then.
        context = [sum(m[kind] for kind in TOKENS[:3]) for m in messages.values()]
        result = {
            **{k: plan[k] for k in ("id", "task", "arm", "run")},
            "model": sorted({l["message"].get("model") for l in lines if l["type"] == "assistant"}),
            "score": self.score(task, files, answer),
            "broken_rules": broken_rules(uses, plan),
            "seconds": round((when(ended) - when(asked)).total_seconds()),
            "turns": len(messages),
            "tools": collections.Counter(u["name"] for u in uses if u["name"] not in REPORTING),
            "read": context[-1] - context[0],
            "tokens": {kind: sum(m[kind] for m in messages.values()) for kind in TOKENS},
        }
        out = self.results / f"{plan['task']}.{plan['arm']}.{plan['run']}"
        out.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, out / "record.jsonl")
        (out / "changes.diff").write_text(git(folder, "diff"), "utf-8")
        (out / "answer.txt").write_text(answer, "utf-8")
        (out / "result.json").write_text(json.dumps(result, indent=2), "utf-8")
        print(f"{plan['id']} {plan['task']} {plan['arm']}: {describe(result['score'])}, "
              f"{sum(result['tools'].values())} tool calls, {result['seconds']} s", *result["broken_rules"], sep="\n    ")

    # --- Report

    def report(self):
        rows = [json.loads(p.read_text("utf-8")) for p in sorted(self.results.glob("*/result.json"))]
        if not rows:
            sys.exit("No results yet")
        print("\n| Task | DreamGraph | Right | Found | Wrong extras | Tool calls | Tokens read for the task | Tokens written | All tokens, with every re-read | Time |")
        print("|---|---|---|---|---|---|---|---|---|---|")
        for name in [t for t in self.tasks if any(r["task"] == t for r in rows)] + [None]:
            for arm in ARMS:
                group = [r for r in rows if r["arm"] == arm and name in (None, r["task"])]
                if not group:
                    continue
                mean = lambda f: statistics.mean(f(r) for r in group)
                print(f"| {name or 'All'} | {arm} | {sum(r['score']['correct'] for r in group)} of {len(group)} "
                      f"| {mean(lambda r: r['score']['found']):.0%} | {mean(lambda r: r['score']['extra']):.1f} "
                      f"| {mean(lambda r: sum(r['tools'].values())):.0f} | {mean(lambda r: r['read']):,.0f} | {mean(lambda r: r['tokens']['output_tokens']):,.0f} "
                      f"| {mean(lambda r: sum(r['tokens'].values())):,.0f} | {mean(lambda r: r['seconds']):.0f} s |")
        broke = [f"{r['task']} {r['arm']} {r['run']}" for r in rows if r["broken_rules"]]
        if broke:
            print("\nWent outside the rules (see result.json):", ", ".join(broke))

    # --- Helpers

    def chosen(self):
        names = self.args.task.split(",") if self.args.task else list(self.tasks)
        return [self.tasks[n] for n in names]

    def parallel(self, function, items):
        with futures.ThreadPoolExecutor(self.args.judges) as pool:
            return list(pool.map(function, items))


def definition(type_path, name):
    return re.compile(rf"^({re.escape(type_path)}(?:/\w+)*?/(?:proc/|verb/)?){name}(\s*\()", re.M)


def rename_at(path, line, column, old, new):
    """Rename the use on this line that is nearest to the column the compiler gave."""
    lines = read(path).split("\n")
    found = list(re.finditer(rf"\b{old}\b", lines[line - 1]))
    if not found:
        sys.exit(f"{path}:{line}: an error, but no '{old}' on that line")
    m = min(found, key=lambda m: abs(m.start() + 1 - column))
    lines[line - 1] = lines[line - 1][: m.start()] + new + lines[line - 1][m.end():]
    write(path, "\n".join(lines))


def read_original(folder, file):
    done = subprocess.run(["git", "show", f"HEAD:{file}"], cwd=folder, capture_output=True, check=True)
    return done.stdout.decode("latin-1")


def undo_line(folder, files, file, line):
    """The reference files with one line put back as it was."""
    lines, before = files[file].split("\n"), read_original(folder, file).split("\n")
    lines[line - 1] = before[line - 1]
    return {**files, file: "\n".join(lines)}


def split_place(place):
    file, line = place.rsplit(":", 1)
    return file, int(line)


def text_of(content):
    return content if isinstance(content, str) else "".join(b.get("text", "") for b in content)


def broken_rules(uses, plan):
    """Tool calls that the prompt didn't allow."""
    found, folder = [], plan["folder"].lower()
    for use in uses:
        name, given = use["name"], use["input"]
        if name in REPORTING:
            continue
        if name == "Bash" and plan["arm"] == "with":
            if "dreamgraph" not in given["command"] or folder not in given["command"].replace("\\", "/").lower():
                found.append(f"Bash: {given['command'][:200]}")
        elif name not in TOOLS:
            found.append(name)
        else:
            path = given.get("file_path") or given.get("path") or given.get("pattern", "")
            path = path.replace("\\", "/")
            # Claude Code saves a long search result to a file, and the agent reads it from there.
            own_result = name == "Read" and re.search(r"/\.claude/projects/.*/tool-results/toolu_\w+\.txt$", path)
            if not path.lower().startswith(folder) and not own_result:
                found.append(f"{name}: {path or 'no path'}")
    return found


def grade(right, missed, extra):
    total = right + len(missed)
    return {
        "correct": not missed and not extra, "found": right / total if total else 1.0,
        "right": right, "missed": len(missed), "extra": len(extra),
        "missed_where": sorted(map(str, missed)), "extra_where": sorted(map(str, extra))[:50],
    }


def describe(score):
    text = f"{'right' if score['correct'] else 'wrong'} ({score['right']} found, {score['missed']} missed, {score['extra']} extra"
    return text + (f", {score['compile_errors']} compile errors)" if "compile_errors" in score else ")")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["setup", "keys", "check", "prepare", "collect", "report"])
    parser.add_argument("--source", help="git repository of the codebase (needed by setup and prepare)")
    parser.add_argument("--compiler", default="DMCompiler", help="OpenDream's DMCompiler, best as a release build")
    parser.add_argument("--dreamgraph", default="dreamgraph", help="the dreamgraph program, as the agents should run it")
    parser.add_argument("--work", default=HERE.parent / "target" / "bench", help="folder for the keys, results and copies to compile in")
    parser.add_argument("--runs", default=HERE.parent / "target" / "bench" / "runs", help="folder for the copies the agents work in")
    parser.add_argument("--records", help="folder with the agents' agent-*.jsonl files (needed by collect)")
    parser.add_argument("--judges", type=int, default=3, help="how many copies to compile in at once")
    parser.add_argument("--task", help="only these tasks, separated by commas")
    parser.add_argument("--reps", type=int, default=2, help="runs of each task, each way")
    parser.add_argument("--seed", type=int, default=1, help="changes the order of the runs")
    args = parser.parse_args()
    if args.command in ("setup", "prepare") and not args.source:
        parser.error("--source is needed")
    if args.command == "collect" and not args.records:
        parser.error("--records is needed")
    bench = Bench(args)
    {"setup": bench.setup, "keys": bench.make_keys, "check": bench.check,
     "prepare": bench.prepare, "collect": bench.collect, "report": bench.report}[args.command]()


if __name__ == "__main__":
    main()
