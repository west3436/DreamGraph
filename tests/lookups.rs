//! Runs the program on copies of the small DM project in tests/fixture.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Project {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&dir);
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture");
        std::fs::create_dir_all(dir.join("code")).unwrap();
        std::fs::copy(from.join("fixture.dme"), dir.join("fixture.dme")).unwrap();
        for file in std::fs::read_dir(from.join("code")).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), dir.join("code").join(file.file_name())).unwrap();
        }
        Project(dir)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dreamgraph"));
        command.current_dir(&self.0);
        command
    }

    /// What the program printed, and whether it succeeded.
    fn try_run(&self, args: &str) -> (String, bool) {
        let out = self.command().args(args.split(' ')).output().unwrap();
        let text = [out.stdout, out.stderr].concat();
        (String::from_utf8(text).unwrap(), out.status.success())
    }

    fn run(&self, args: &str) -> String {
        let (text, ok) = self.try_run(args);
        assert!(ok, "{args} failed:\n{text}");
        text
    }

    fn append(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        let old = std::fs::read_to_string(&path).unwrap();
        std::fs::write(path, old + text).unwrap();
    }
}

#[track_caller]
fn has(text: &str, line: &str) {
    assert!(
        text.lines().any(|l| l.trim() == line),
        "no line {line:?} in:\n{text}"
    );
}

#[test]
fn callers_follow_declared_types_and_overrides() {
    let p = Project::new("callers");

    let base = p.run("callers /obj/thing/damage");
    has(&base, "Used in 4 places");
    has(&base, "24  /obj/thing/fragile/damage  ..()");
    // A var, a var of a var, and a loop over a typed list.
    has(&base, "41, 42, 44  /obj/thing/fight");

    // Line 49 only names it inside the HURT macro.
    let glass = p.run("callers /obj/thing/fragile/glass/damage");
    has(&glass, "48, 49  /obj/thing/fragile/hit_glass");
    has(&glass, "41, 42, 44  /obj/thing/fight  ~ on /obj/thing");
    has(&glass, "52  /obj/thing/fragile/hit_fragile  ~ on /obj/thing/fragile");
    assert!(!glass.contains("/proc/start"), "a sibling type:\n{glass}");

    let direct = p.run("callers /obj/thing/fragile/glass/damage --direct");
    assert!(!direct.contains('~'), "{direct}");

    let within = p.run("callers /obj/thing/damage --within /obj/thing/fragile");
    has(&within, "Used in 1 place within /obj/thing/fragile");
    let within = p.run("callers /obj/thing/damage --within code/global.dm");
    has(&within, "Nothing uses it within code/global.dm.");
}

#[test]
fn callers_list_what_they_cannot_place() {
    let p = Project::new("unresolved");
    let text = p.run("callers /obj/thing/damage");
    has(&text, "Used in 4 places");
    has(&text, "2 more calls may or may not be to this one:");
    has(&text, "code/global.dm:23  /proc/loose  damage on something with no declared type");
    has(&text, "code/things.dm:55  /obj/thing/by_string  damage, named in a string for call()()");
    let within = p.run("callers /obj/thing/damage --within code/global.dm");
    has(&within, "1 more call may or may not be to this one:");
    has(&p.run("show damage"), "2 more calls may or may not be to this one; callers lists them");
    has(&p.run("impact damage"), "2 more calls may or may not be to this one; callers lists them");
    assert!(!p.run("callers destroy").contains("may or may not"));
}

#[test]
fn finding_no_use_is_not_called_proof() {
    let p = Project::new("unused");
    for lookup in ["callers", "impact"] {
        let text = p.run(&format!("{lookup} loose"));
        assert!(text.contains("That doesn't prove it is unused."), "{text}");
        assert!(text.contains("(1 in this project)"), "{text}");
        assert!(!text.contains("BYOND may run it"), "{text}");
        let click = p.run(&format!("{lookup} /obj/thing/Click"));
        has(&click, "It overrides one of BYOND's own procs, so BYOND may run it.");
    }
    assert!(!p.run("callers announce").contains("prove"));
}

#[test]
fn uses_tell_reads_from_changes() {
    let p = Project::new("uses");
    let text = p.run("uses /obj/box/welded");
    has(&text, "/obj/box/var/welded  code/vars.dm:2");
    has(&text, "Starts as 0");
    has(&text, "Also given a starting value on 1 type:");
    has(&text, "/obj/box/crate  1  code/vars.dm:7");
    has(&text, "Set or changed in 7 places, read in 5");
    // `src.welded = !src.welded` does both. Line 28 comes after a local of the same name is gone.
    has(&text, "15, 16, 28  /obj/box/weld");
    has(&text, "15  /obj/box/weld  sets it");
    // vars["welded"], new /obj/box/crate{welded = 0} and for(welded in ...).
    has(&text, "31, 32, 33, 35, 36, 37  /obj/box/crate/pry  sets it");
    has(&text, "2 more uses of this name may or may not be of this one:");
    has(&text, "code/vars.dm:34  /obj/box/crate/pry  sets it  on something with no declared type");
    // `O:welded` on an /obj may be this one, but `M:welded` on a /mob can't be.
    has(&text, "code/vars.dm:52  /proc/unweld  sets it  on /obj, which doesn't have it");
    assert!(!text.contains("vars.dm:53"), "{text}");
    // Another type's variable, and the local.
    assert!(!text.contains("19") && !text.contains("26, 27"), "{text}");

    let count = p.run("uses /obj/box/count");
    has(&count, "17, 18  /obj/box/weld  changes it");
    has(&count, "28  /obj/box/weld");
    has(&count, "Set or changed in 2 places, read in 1");
    // `new kind()` reads the type to create.
    has(&p.run("uses /obj/box/kind"), "48, 49  /obj/box/unpack");
    let parts = p.run("uses parts");
    has(&parts, "Declared as /list. Starts as list()");
    has(&parts, "20, 21  /obj/box/weld  changes it");
    has(&parts, "22, 23  /obj/box/weld");
}

#[test]
fn uses_can_be_narrowed() {
    let p = Project::new("narrow");
    let changes = p.run("uses /obj/box/welded --changes");
    has(&changes, "Set or changed in 7 places");
    assert!(!changes.contains("28"), "{changes}");

    // A crate isn't a bag, but a box may be one.
    let bag = p.run("uses /obj/box/bag/welded");
    has(&bag, "/obj/box/bag inherits it from:");
    has(&bag, "42  /obj/box/bag/New");
    has(&bag, "33  /obj/box/crate/pry  sets it");
    has(&bag, "32, 35  /obj/box/crate/pry  sets it  ~ on /obj/box");
    assert!(!bag.contains("31"), "{bag}");
    assert!(!bag.contains("Also given"), "{bag}");
    // A small crate starts with what the crate sets.
    let small = p.run("uses /obj/box/crate/small/welded");
    has(&small, "Starts as 1, set on /obj/box/crate  code/vars.dm:7");

    let within = p.run("uses /obj/box/welded --within /obj/box/bag");
    has(&within, "Set or changed in 0 places, read in 1 within /obj/box/bag");
    has(&p.run("uses /obj/box/welded --within code/global.dm"), "No code uses it within code/global.dm.");
}

#[test]
fn variables_can_be_found() {
    let p = Project::new("find_vars");
    let total = p.run("uses /var/total");
    has(&total, "Set or changed in 3 places, read in 1");
    has(&total, "Starts as 0");
    assert_eq!(
        p.run("uses total").replace(BUILDING, ""),
        p.run("uses var/total")
    );
    assert_eq!(p.run("uses obj/box/var/list/parts"), p.run("uses parts"));

    let (text, ok) = p.try_run("uses welded");
    assert!(!ok);
    has(&text, "/obj/box/var/welded");
    has(&text, "/obj/valve/var/welded");
    let (text, ok) = p.try_run("uses /obj/thing/welded");
    assert!(!ok);
    has(&text, "/obj/box/var/welded");
    // An object doesn't have the global ones.
    assert!(!p.try_run("uses /obj/box/total").1);
    assert!(!p.try_run("uses /obj/nosuch/welded").1);

    has(&p.run("uses /obj/thing/made"), "No code uses it.");
    assert!(p.run("uses /obj/thing/made").contains("That isn't proof"));
    has(&p.run("search weld"), "/obj/valve/var/welded  code/vars.dm:10");
    has(&p.run("search box/weld"), "/obj/box/weld  code/vars.dm:14");
}

#[test]
fn a_replaced_definition_is_only_reached_by_super() {
    let p = Project::new("replaced");
    let first = p.run("callers /obj/thing/fragile/glass/shatter#0");
    has(&first, "Used in 1 place");
    has(&first, "35  /obj/thing/fragile/glass/shatter  ..()");
    let last = p.run("callers /obj/thing/fragile/glass/shatter");
    has(&last, "28  /obj/thing/fragile/glass/damage");
}

#[test]
fn new_and_var_initializers() {
    let p = Project::new("new");
    let new = p.run("callers /obj/thing/New");
    has(&new, "5  /obj/thing var initializer  new");
    has(&new, "5  /proc/start  new");
}

#[test]
fn callees_say_what_is_not_known() {
    let p = Project::new("callees");

    let fight = p.run("callees /obj/thing/fight");
    has(&fight, "41, 42, 44  /obj/thing/damage  code/things.dm:14  or 3 overrides");

    let by_name = p.run("callees by_name");
    has(&by_name, "13  /obj/thing/destroy  code/things.dm:19  by name, not called here");
    has(&by_name, "14  /obj/thing/setup  code/things.dm:11  by name, not called here");
    has(&by_name, "15  call()() on a proc only known when it runs");
    has(&by_name, "17  new on a type only known when it runs");

    has(&p.run("callees loose"), "23  damage on something with no declared type");
    has(&p.run("callees recurse"), "27  /proc/recurse  code/global.dm:25  .()");
}

#[test]
fn impact_counts_each_proc_once() {
    let p = Project::new("impact");
    let one = p.run("impact announce --depth 1");
    has(&one, "1 call away: 2 procs");
    assert!(!one.contains("2 calls away"), "{one}");
    let two = p.run("impact announce");
    has(&two, "2 calls away: 3 procs");
    has(&two, "/obj/thing/fight  code/things.dm:40");
}

#[test]
fn names_can_be_short_when_only_one_type_declares_them() {
    let p = Project::new("names");
    let full = p.run("show /obj/thing/damage --source");
    has(&full, "14\t/obj/thing/proc/damage(amount, mob/user)");
    has(&full, "17\t\t\tdestroy()");
    for name in ["damage", "damage()", "obj/thing/damage", "/obj/thing/proc/damage"] {
        assert_eq!(p.run(&format!("show {name} --source")), full.replace(BUILDING, ""));
    }

    let inherited = p.run("show /obj/thing/sturdy/destroy");
    has(&inherited, "/obj/thing/sturdy doesn't override destroy; this is the one it inherits.");

    let (text, ok) = p.try_run("callers setup");
    assert!(!ok);
    has(&text, "/mob/setup");
    has(&text, "/obj/thing/setup");
    // An object can't call a global proc.
    let (text, ok) = p.try_run("callers /obj/thing/announce");
    assert!(!ok, "{text}");
}

const BUILDING: &str = "dreamgraph: building the graph (none yet)\n";

#[test]
fn the_graph_follows_the_source() {
    let p = Project::new("refresh");
    assert!(p.run("callers announce").contains("building the graph (none yet)"));
    assert!(!p.run("callers announce").contains("building the graph"));

    p.append("code/global.dm", "\n/proc/added()\n\tannounce(\"new\")\n");
    let after = p.run("callers announce");
    assert!(after.contains("building the graph (1 file changed)"), "{after}");
    has(&after, "33  /proc/added");
    assert!(!p.run("callers announce").contains("building the graph"));

    // git must not see the folder.
    let ignore = std::fs::read_to_string(p.0.join(".dreamgraph/.gitignore")).unwrap();
    assert_eq!(ignore, "*\n");
}

#[test]
fn defines_are_kept_when_the_graph_is_rebuilt() {
    let p = Project::new("defines");
    assert!(!p.run("callers announce").contains("/proc/extra"));
    has(&p.run("index -D EXTRA"), "Extra defines: EXTRA");
    has(&p.run("callers announce"), "2  /proc/extra");
    p.append("code/extra.dm", "\n/proc/more()\n\tannounce(\"more\")\n");
    has(&p.run("callers announce"), "5  /proc/more");
    has(&p.run("index"), "Extra defines: none");
    assert!(!p.run("callers announce").contains("/proc/extra"));
}

#[test]
fn parser_errors_are_reported() {
    let p = Project::new("errors");
    p.append("code/global.dm", "\n/proc/broken()\n\tvar/x = (1 +\n");
    let text = p.run("callers announce");
    assert!(text.contains("Note: the parser reported"), "{text}");
    assert!(text.contains("code/global.dm:"), "{text}");
}

/// An MCP server in a folder.
struct Server {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Server {
    fn start(folder: &Path) -> Server {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dreamgraph"))
            .current_dir(folder)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Server { child, stdin, stdout }
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn tools(&mut self) -> Vec<Value> {
        self.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
        let reply = self.read();
        assert_eq!(reply["id"], 2);
        reply["result"]["tools"].as_array().unwrap().clone()
    }

    /// The answer, and whether the call failed.
    fn call(&mut self, name: &str, args: Value) -> (String, bool) {
        self.send(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": name, "arguments": args}}));
        let result = self.read()["result"].clone();
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (text, result["isError"].as_bool().unwrap())
    }

    fn stop(mut self) {
        self.stdin = None;
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
fn mcp() {
    let p = Project::new("mcp");
    let mut server = Server::start(&p.0);

    server.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}));
    let hello = server.read();
    assert_eq!(hello["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(hello["result"]["serverInfo"]["name"], "dreamgraph");

    // The notification gets no answer, so the next line is the tool list.
    server.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let tools = server.tools();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["search", "show", "callers", "uses", "callees", "impact", "status"]);
    assert_eq!(tools[2]["inputSchema"]["required"], json!(["proc"]));

    let (text, failed) = server.call("callers", json!({"proc": "announce"}));
    assert!(!failed, "{text}");
    has(&text, "7  /proc/start");

    // An edit while the server runs shows up in the next answer.
    p.append("code/global.dm", "\n/proc/added()\n\tannounce(\"new\")\n");
    has(&server.call("callers", json!({"proc": "announce"})).0, "33  /proc/added");

    let (text, failed) = server.call("uses", json!({"var": "/obj/box/count", "changes": true}));
    assert!(!failed, "{text}");
    has(&text, "17, 18  /obj/box/weld  changes it");

    let (text, failed) = server.call("callers", json!({"proc": "nosuch"}));
    assert!(failed);
    assert!(text.contains("no proc named nosuch"), "{text}");
    assert!(server.call("callers", json!({})).1);
    assert!(server.call("nosuch", json!({})).1);
    server.stop();
}

#[test]
fn mcp_answers_for_the_project_a_call_names() {
    let main = Project::new("mcp_main");
    let other = Project::new("mcp_other");
    other.append("code/global.dm", "\n/proc/only_here()\n\tannounce(\"other\")\n");
    let ask = |project: Option<&Path>| match project {
        Some(path) => json!({"proc": "announce", "project": path}),
        None => json!({"proc": "announce"}),
    };
    let first = |text: &str| text.lines().next().unwrap().to_owned();

    let mut server = Server::start(&main.0);
    for _ in 0..2 {
        let text = server.call("callers", ask(None)).0;
        assert_eq!(first(&text), format!("In {}:", main.0.display()));
        assert!(!text.contains("only_here"), "{text}");
        // A folder inside the project will do.
        let text = server.call("callers", ask(Some(&other.0.join("code")))).0;
        assert_eq!(first(&text), format!("In {}:", other.0.display()));
        has(&text, "33  /proc/only_here");
    }
    assert!(server.call("callers", ask(Some(&main.0.join("nosuch")))).1);
    server.stop();

    // Started somewhere with no project, it needs to be told.
    let empty = std::env::temp_dir().join("dreamgraph_no_project");
    std::fs::create_dir_all(&empty).unwrap();
    let mut server = Server::start(&empty);
    assert_eq!(server.tools()[2]["inputSchema"]["required"], json!(["proc", "project"]));
    let (text, failed) = server.call("callers", ask(None));
    assert!(failed && text.contains("as project"), "{text}");
    has(&server.call("callers", ask(Some(&other.0))).0, "33  /proc/only_here");
    server.stop();
}
