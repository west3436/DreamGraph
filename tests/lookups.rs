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

#[test]
fn mcp() {
    let p = Project::new("mcp");
    let mut server = p
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let mut stdout = BufReader::new(server.stdout.take().unwrap());
    let mut send = |message: Value| writeln!(stdin, "{message}").unwrap();
    let mut read = || {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };

    send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}));
    let hello = read();
    assert_eq!(hello["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(hello["result"]["serverInfo"]["name"], "dreamgraph");

    // The notification gets no answer, so the next line is the tool list.
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let tools = read();
    assert_eq!(tools["id"], 2);
    let tools = tools["result"]["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["search", "show", "callers", "callees", "impact", "status"]);

    let mut call = |name: &str, args: Value| {
        send(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": name, "arguments": args}}));
        let result = read()["result"].clone();
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (text, result["isError"].as_bool().unwrap())
    };
    let (text, failed) = call("callers", json!({"proc": "announce"}));
    assert!(!failed, "{text}");
    has(&text, "7  /proc/start");

    // An edit while the server runs shows up in the next answer.
    p.append("code/global.dm", "\n/proc/added()\n\tannounce(\"new\")\n");
    has(&call("callers", json!({"proc": "announce"})).0, "33  /proc/added");

    let (text, failed) = call("callers", json!({"proc": "nosuch"}));
    assert!(failed);
    assert!(text.contains("no proc named nosuch"), "{text}");
    assert!(call("callers", json!({})).1);
    assert!(call("nosuch", json!({})).1);

    drop(send);
    drop(stdin);
    assert!(server.wait().unwrap().success());
}
