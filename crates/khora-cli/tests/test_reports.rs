//! `khora test --format json` and `--format junit`, end to end through the
//! driver, and `human` left as it was.
//!
//! **What these prevent: a report a CI system cannot read.** Every line of
//! `json` must parse and every test must have its events; `junit` must be one
//! document an XML parser accepts, with a `testcase` per test, even when the
//! run ended early. A test that prints `{` or `<` is the case that breaks a
//! report built by pasting output into it, so each suite here prints both.
//!
//! Each test builds for real, in its own `KHORA_HOME`, against a runtime
//! archive pinned for the whole process -- `pinned` says why -- and runs on
//! both fiber backends.

#![cfg(feature = "llvm")]

use std::path::{Path, PathBuf};
use std::process::Command;

mod pinned;

/// A package in a scratch directory, with its own `KHORA_HOME`.
struct World {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    project: PathBuf,
}

/// The tree's own `std`, named explicitly so that a copied compiler finds it.
fn tree_std() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std")
}

fn world(main: &str) -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let project = tmp.path().join("app");
    std::fs::create_dir_all(project.join("src")).expect("a src directory");
    let manifest = format!(
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n",
        khora_toolchain::RUNNING
    );
    std::fs::write(project.join("khora.toml"), manifest).expect("a manifest");
    std::fs::write(project.join("src").join("main.kh"), main).expect("a source file");
    World { _tmp: tmp, home, project }
}

/// What one `khora test` said.
struct Said {
    fibers: &'static str,
    ok: bool,
    out: String,
    err: String,
}

impl Said {
    fn all(&self) -> String {
        format!("[{}] ok {}\n--- stdout\n{}--- stderr\n{}", self.fibers, self.ok, self.out, self.err)
    }
}

/// `khora test . <args>` in `w`, once per fiber backend.
fn khora_test(w: &World, args: &[&str]) -> Vec<Said> {
    ["threads", "scheduler"]
        .into_iter()
        .map(|fibers| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
            if let Some(pinned) = pinned::runtime() {
                command.env("KHORA_RT_LIB", pinned);
            }
            let out = command
                .arg("test")
                .arg(".")
                .args(args)
                .current_dir(&w.project)
                .env("KHORA_HOME", &w.home)
                .env("KHORA_STD", tree_std())
                .env("KHORA_FIBERS", fibers)
                .env_remove("KHORA_PROFILE")
                .env_remove("KHORA_DEBUG")
                .env_remove("KHORA_TARGET")
                .env_remove("KHORA_CACHE_EXPLAIN")
                .env_remove("KHORA_BACKTRACE")
                .env_remove("RUST_BACKTRACE")
                .output()
                .expect("could not run `khora`");
            Said {
                fibers,
                ok: out.status.success(),
                out: String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
                err: String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
            }
        })
        .collect()
}

/// Four tests: one passes and prints, one traps, one fails an assertion with
/// a message, and one passes while a fiber it spawned prints.
const SUITE: &str = r#"module app::main;

import std::core::{assert, assert_that, print, Fiber};

pub fn main() { print("the program ran"); }

fn zero(n: Int) -> Int { n - n }

test "a prints a brace and passes" {
  print("{ <not xml> & \"quoted\"");
  assert(1 == 1);
}

test "b traps" {
  print("}");
  assert(7 / zero(3) == 0);
}

test "c fails an assertion" {
  assert_that(8080 == 8081, "port was 8081");
}

test "d prints from a child" {
  let child = Fiber::spawn(fn () => { print("from the child {"); 1 });
  assert(Fiber::join(child)! == 1);
}
"#;

/// Every stdout line of `--format json` is one JSON object, and the four
/// tests' events carry what each did -- including what each printed, which
/// is in its event and nowhere else on stdout.
#[test]
fn json_is_one_event_per_line_and_a_print_cannot_break_it() {
    let w = world(SUITE);
    for said in khora_test(&w, &["--format", "json"]) {
        let all = said.all();
        assert!(!said.ok, "a failed test fails the run:\n{all}");
        let events: Vec<serde_json::Value> = said
            .out
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line:?}\n{all}")))
            .collect();
        let of = |kind: &str| -> Vec<&serde_json::Value> {
            events.iter().filter(|e| e["event"] == kind).collect()
        };
        let named = |kind: &str, name: &str| -> &serde_json::Value {
            of(kind).into_iter().find(|e| e["name"] == name).unwrap_or_else(|| panic!("no {kind} for {name}:\n{all}"))
        };

        let started = of("run_started");
        assert_eq!(started.len(), 1, "{all}");
        assert_eq!(started[0]["tests"], 4, "{all}");
        assert_eq!(started[0]["names"].as_array().map(Vec::len), Some(4), "{all}");
        assert_eq!(of("test_started").len(), 4, "{all}");

        let a = named("test_passed", "a prints a brace and passes");
        assert_eq!(a["output"], "{ <not xml> & \"quoted\"\n", "{all}");
        assert!(a["duration_ms"].is_number(), "{all}");

        let b = named("test_failed", "b traps");
        assert_eq!(b["kind"], "trap", "{all}");
        assert_eq!(b["message"], "Int division by zero", "{all}");
        assert!(b["location"].as_str().is_some_and(|at| at.contains("main.kh:")), "{all}");
        assert_eq!(b["output"], "}\n", "{all}");

        let c = named("test_failed", "c fails an assertion");
        assert_eq!(c["kind"], "assertion", "{all}");
        let message = c["message"].as_str().unwrap_or_default();
        assert!(message.starts_with("assertion 1 failed, at line ") && message.contains("port was 8081"), "{all}");

        let d = named("test_passed", "d prints from a child");
        assert_eq!(d["output"], "from the child {\n", "a child's print is its test's:\n{all}");

        let finished = of("run_finished");
        assert_eq!(finished.len(), 1, "{all}");
        assert_eq!((finished[0]["passed"].as_u64(), finished[0]["failed"].as_u64()), (Some(2), Some(2)), "{all}");
        assert!(finished[0]["duration_ms"].is_number(), "{all}");
        assert_eq!(events.last().map(|e| &e["event"]), Some(&serde_json::json!("run_finished")), "{all}");

        // The assertion's report is in its event, not on stderr; the trap's
        // sentence is the runner's to print only under `human`.
        assert!(!said.err.contains("port was 8081"), "{all}");
        assert!(!said.err.contains("trapped"), "{all}");
    }
}

/// **A failed `assert` names its test and its file.** Two files with an
/// `assert` on line 7 printed one sentence twice, over verdicts in an order of
/// their own, and `--format json` had the test and not the file.
#[test]
fn a_failed_assertion_names_its_test_and_its_file() {
    let file = |module: &str, test: &str, assertion: &str| {
        format!(
            "module app::{module};\n\nimport std::core::{{assert, assert_that}};\n\n\
             test \"{test}\" {{\n  assert(1 == 1);\n  {assertion};\n}}\n"
        )
    };
    let w = world("module app::main;\n\npub fn main() -> Int { 0 }\n");
    let src = w.project.join("src");
    std::fs::write(src.join("alpha.kh"), file("alpha", "one", "assert(1 == 2)")).expect("alpha.kh");
    std::fs::write(src.join("beta.kh"), file("beta", "two", "assert_that(1 == 2, \"not two\")"))
        .expect("beta.kh");

    for said in khora_test(&w, &[]) {
        let all = said.all();
        for whole in [
            "khora: test `one`: assertion 2 failed, at line 7\n  at ./src/alpha.kh:7\n",
            "khora: test `two`: assertion 2 failed, at line 7\n  not two\n  at ./src/beta.kh:7\n",
        ] {
            assert!(said.err.contains(whole), "no {whole:?} in:\n{all}");
        }
    }
    for said in khora_test(&w, &["--format", "json"]) {
        let all = said.all();
        for (test, at) in [("one", "./src/alpha.kh:7"), ("two", "./src/beta.kh:7")] {
            let event = said
                .out
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find(|e| e["event"] == "test_failed" && e["name"] == test)
                .unwrap_or_else(|| panic!("no failure of {test}:\n{all}"));
            assert_eq!(event["location"], at, "{all}");
            assert_eq!(event["kind"], "assertion", "{all}");
        }
    }
}

/// What a JUnit reader sees: the document's root, every `testcase` with its
/// suite, and every `failure`, `error` and `system-out`, each with the test
/// case it is inside (`""` for one directly in a suite).
#[derive(Debug, Default)]
struct Junit {
    roots: Vec<Vec<(String, String)>>,
    cases: Vec<String>,
    failures: Vec<(String, String)>,
    errors: Vec<String>,
    skipped: Vec<String>,
    outputs: Vec<(String, String)>,
}

/// Parses `doc` with an XML parser; panics on anything it refuses.
fn junit(doc: &str) -> Junit {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(doc);
    let mut seen = Junit::default();
    let mut case = String::new();
    let mut in_output = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => opened(&mut seen, &mut case, &mut in_output, &e, false),
            Ok(Event::Empty(e)) => opened(&mut seen, &mut case, &mut in_output, &e, true),
            Ok(Event::End(e)) if e.name().as_ref() == b"testcase" => case.clear(),
            Ok(Event::End(e)) if e.name().as_ref() == b"system-out" => in_output = false,
            Ok(Event::Text(t)) if in_output => {
                let text = t.decode().expect("text");
                if let Some((_, last)) = seen.outputs.last_mut() {
                    last.push_str(&text);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => panic!("not XML at {}: {e}\n{doc}", reader.buffer_position()),
        }
    }
    seen
}

/// One element opened (or, `empty`, opened and closed at once).
fn opened(seen: &mut Junit, case: &mut String, in_output: &mut bool, e: &quick_xml::events::BytesStart, empty: bool) {
    let list: Vec<(String, String)> = e
        .attributes()
        .map(|a| {
            let a = a.expect("a well-formed attribute");
            let value = a.unescape_value().expect("an attribute value").into_owned();
            (String::from_utf8_lossy(a.key.as_ref()).into_owned(), value)
        })
        .collect();
    let get = |key: &str| list.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or_default();
    match e.name().as_ref() {
        b"testsuites" => seen.roots.push(list.clone()),
        b"testcase" => {
            seen.cases.push(get("name"));
            *case = if empty { String::new() } else { get("name") };
        }
        b"failure" => seen.failures.push((case.clone(), get("type"))),
        b"error" => seen.errors.push(case.clone()),
        b"skipped" => seen.skipped.push(case.clone()),
        b"system-out" => {
            *in_output = !empty;
            seen.outputs.push((case.clone(), String::new()));
        }
        _ => {}
    }
}

/// `--format junit` is one document: a `testcase` per test, a `failure` per
/// failed test with its kind, each test's output in its own `system-out`, and
/// counts on the root that agree.
#[test]
fn junit_is_one_document_with_a_testcase_per_test() {
    let w = world(SUITE);
    for said in khora_test(&w, &["--format", "junit"]) {
        let all = said.all();
        assert!(!said.ok, "{all}");
        assert!(said.out.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"), "{all}");
        let doc = junit(&said.out);
        assert_eq!(doc.roots.len(), 1, "one document:\n{all}");
        let root = &doc.roots[0];
        let attr = |key: &str| root.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        assert_eq!((attr("tests"), attr("failures"), attr("errors")), (Some("4"), Some("2"), Some("0")), "{all}");
        assert_eq!(doc.cases.len(), 4, "{all}");
        assert_eq!(
            doc.failures,
            [("b traps".to_string(), "trap".to_string()), ("c fails an assertion".to_string(), "assertion".to_string())],
            "{all}"
        );
        assert!(doc.errors.is_empty(), "{all}");
        // Each test's output is inside its own `testcase`, not loose in the
        // suite: a child's print is its test's.
        let output_of = |name: &str| -> String {
            doc.outputs.iter().filter(|(case, _)| case == name).map(|(_, text)| text.as_str()).collect()
        };
        assert_eq!(output_of("d prints from a child"), "from the child {\n", "{all}");
        assert!(output_of("a prints a brace and passes").starts_with("{ "), "{all}");
        assert_eq!(output_of(""), "", "nothing printed outside a test's record:\n{all}");
    }
}

/// A run that ends on a trap nothing can contain still gets a whole JUnit
/// document: the test that ended it is the one `error`, every other test is
/// there too, and the trap's own message is on stderr as it always is.
#[test]
fn junit_is_finished_when_the_run_ends_early() {
    let w = world(
        r#"module app::main;

import std::core::{assert, Fiber};

pub fn main() {}

fn zero(n: Int) -> Int { n - n }

test "a passes" { assert(1 == 1); }

test "b traps in a child" {
  let child = Fiber::spawn(fn () => 7 / zero(3));
  assert(Fiber::join(child)! == 0);
}

test "c may finish" { assert(2 == 2); }
"#,
    );
    for said in khora_test(&w, &["--format", "junit"]) {
        let all = said.all();
        assert!(!said.ok, "{all}");
        let doc = junit(&said.out);
        assert_eq!(doc.cases.len(), 3, "{all}");
        assert_eq!(doc.errors, ["b traps in a child"], "{all}");
        assert!(said.err.contains("this ended the test run"), "{all}");
    }
}

/// Three tests, the middle one ending the run, written once per way a run can
/// end. [`SERIAL`] makes the package count objects, which runs its tests one
/// at a time, so the first has finished and the third has not started when
/// the second ends the run; [`PARALLEL`] leaves them concurrent.
const FATAL: &str = r#"module app::main;

import std::core::{assert, print, Array, Fiber, Region};
import std::foreign::{Foreign};

@SERIAL@

pub fn main() {}

fn zero(n: Int) -> Int { n - n }
fn big() -> Int { 9223372036854775807 }
fn down(n: Int) -> Int { if n <= 0 { 0 } else { 1 + down(n - 1) } }

test "finalizer: a passes" { print("a printed {"); assert(with { foreign: Foreign::real() } { counted() } >= 0); }
test "finalizer: b ends the run" {
  print("b printed this before the end");
  let region = Region::open();
  Region::defer(region, fn () => { let _x = 7 / zero(1); () });
  assert(1 == 1);
}
test "finalizer: c" { print("c printed"); assert(2 == 2); }

test "child: a passes" { print("a printed {"); assert(with { foreign: Foreign::real() } { counted() } >= 0); }
test "child: b ends the run" {
  print("b printed this before the end");
  let child = Fiber::spawn(fn () => { print("the child printed"); 7 / zero(3) });
  assert(Fiber::join(child)! == 0);
}
test "child: c" { print("c printed"); assert(2 == 2); }

test "runtime: a passes" { print("a printed {"); assert(with { foreign: Foreign::real() } { counted() } >= 0); }
test "runtime: b ends the run" {
  print("b printed this before the end");
  let n = 0 - big();
  let xs: Array<Int> = Array::new(n, 0);
  assert(Array::length(xs) == 0);
}
test "runtime: c" { print("c printed"); assert(2 == 2); }

test "stack: a passes" { print("a printed {"); assert(with { foreign: Foreign::real() } { counted() } >= 0); }
test "stack: b ends the run" {
  print("b printed this before the end");
  assert(down(1000000000) == 0);
}
test "stack: c" { print("c printed"); assert(2 == 2); }
"#;

/// What `@SERIAL@` becomes for a run one test at a time: a package that reads
/// the live-object count runs its tests serially.
const SERIAL: &str = "extern fn khora_live_count() -> Int;\nfn counted() -> Int with { foreign: Foreign } { khora_live_count() }";

/// What `@SERIAL@` becomes for a concurrent run.
const PARALLEL: &str = "fn counted() -> Int with { foreign: Foreign } { 0 }";

/// Each way to end the run, with the sentence its `run_ended` event carries.
const ENDINGS: [(&str, &str); 4] = [
    ("finalizer", "Int division by zero"),
    ("child", "Int division by zero"),
    ("runtime", "an array cannot have a negative length"),
    ("stack", "the stack ran out"),
];

/// The events of one `--format json` run, every line parsed.
fn events_of(said: &Said) -> Vec<serde_json::Value> {
    let all = said.all();
    said.out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line:?}\n{all}")))
        .collect()
}

/// **A run that ends early keeps what its tests said, and every test is
/// accounted for once.** Under `json`, for each way a test can end the run:
/// the test that ended it has a `run_ended` event with the reason and what it
/// printed up to the end (a child's print included); a test that finished
/// before has its `test_passed`; a test that had not finished is `not_run`.
/// The run's `tests` count is the sum of those.
///
/// What it was: the ending test's prints sat in its capture when the process
/// died and were in no report, though `human` shows them; and since results
/// were written in source order after joining, a test that had already
/// passed got no event at all, which in a serial run was every test before
/// the one that ended it.
#[test]
fn json_accounts_for_every_test_when_the_run_ends_early() {
    for serial in [true, false] {
        let w = world(&FATAL.replace("@SERIAL@", if serial { SERIAL } else { PARALLEL }));
        for (ending, why) in ENDINGS {
            for said in khora_test(&w, &["--format", "json", "--filter", &format!("{ending}: ")]) {
                let all = format!("[{ending}, serial {serial}] {}", said.all());
                assert!(!said.ok, "{all}");
                let events = events_of(&said);
                let started = events.iter().find(|e| e["event"] == "run_started").unwrap_or_else(|| panic!("{all}"));
                assert_eq!(started["tests"], 3, "{all}");
                let about = |name: &str| -> Vec<&serde_json::Value> {
                    events
                        .iter()
                        .filter(|e| e["name"] == format!("{ending}: {name}") && e["event"] != "test_started")
                        .collect()
                };
                let (a, b, c) = (about("a passes"), about("b ends the run"), about("c"));
                // **Windows reports a stack overflow on stderr only.** Its
                // handler runs on the overflowed stack in what the system
                // keeps back, which is no room to write a report from, so the
                // stream stops where the overflow happened: the test that ran
                // out and every test after it have no event. Everything else
                // below holds there as it does elsewhere.
                if cfg!(windows) && ending == "stack" {
                    assert!(said.err.contains(why), "the overflow, on stderr:\n{all}");
                    assert!(b.is_empty(), "no event for the test that ran out:\n{all}");
                    assert!(!events.iter().any(|e| e["event"] == "run_ended"), "{all}");
                    if serial {
                        assert_eq!(a.len(), 1, "{all}");
                        assert_eq!(a[0]["event"], "test_passed", "it passed before the end:\n{all}");
                        assert!(c.is_empty(), "{all}");
                    }
                    assert!(!events.iter().any(|e| e["event"] == "run_finished"), "{all}");
                    continue;
                }
                for (name, records) in [("a", &a), ("b", &b), ("c", &c)] {
                    assert_eq!(records.len(), 1, "{name}: exactly one record:\n{all}");
                }
                assert_eq!(b[0]["event"], "run_ended", "{all}");
                assert!(b[0]["message"].as_str().is_some_and(|m| m.contains(why)), "{all}");
                let output = b[0]["output"].as_str().unwrap_or_default();
                assert!(output.starts_with("b printed this before the end\n"), "what it printed:\n{all}");
                if ending == "child" {
                    assert!(output.contains("the child printed\n"), "a child's print is its test's:\n{all}");
                }
                if serial {
                    assert_eq!(a[0]["event"], "test_passed", "it passed before the end:\n{all}");
                    assert_eq!(a[0]["output"], "a printed {\n", "{all}");
                    assert_eq!(c[0]["event"], "not_run", "{all}");
                    assert_eq!(c[0]["started"], false, "{all}");
                    assert_eq!(c[0]["output"], "", "{all}");
                } else {
                    for (name, record) in [("a", a[0]), ("c", c[0])] {
                        let kind = record["event"].as_str().unwrap_or_default();
                        assert!(kind == "test_passed" || kind == "not_run", "{name}: {kind}:\n{all}");
                    }
                }
                assert!(!events.iter().any(|e| e["event"] == "run_finished"), "{all}");
                assert_eq!(events.last().map(|e| &e["event"]), Some(&serde_json::json!("run_ended")), "{all}");
            }
        }
    }
}

/// **The same, every time.** One concurrent run, its test executable started
/// directly two hundred times per backend: in every run, every test has
/// exactly one record.
///
/// What it was: a test's thread settled its result and then wrote it, and a
/// run ending in between skipped the test as written while the write was
/// refused -- so a test that passed was in no event at all, in about one run
/// in ten here, and JUnit showed it as an error.
#[test]
fn json_accounts_for_every_test_in_every_run() {
    let w = world(&FATAL.replace("@SERIAL@", PARALLEL));
    for said in khora_test(&w, &["--format", "json", "--filter", "finalizer: "]) {
        assert!(!said.ok, "{}", said.all());
    }
    let exe = w.project.join("build").join(if cfg!(windows) { "khora-tests.exe" } else { "khora-tests" });
    for fibers in ["threads", "scheduler"] {
        for run in 0..200 {
            let out = Command::new(&exe)
                .args(["--format", "json", "--filter", "finalizer: "])
                .env("KHORA_FIBERS", fibers)
                .output()
                .expect("the test executable should run");
            let text = String::from_utf8_lossy(&out.stdout);
            let events: Vec<serde_json::Value> = text
                .lines()
                .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("[{fibers} #{run}] not JSON ({e}): {line:?}")))
                .collect();
            for name in ["finalizer: a passes", "finalizer: b ends the run", "finalizer: c"] {
                let records = events
                    .iter()
                    .filter(|e| e["name"] == name)
                    .filter(|e| ["test_passed", "test_failed", "not_run", "run_ended"].iter().any(|k| e["event"] == *k))
                    .count();
                assert_eq!(records, 1, "[{fibers} #{run}] {name}: exactly one record:\n{text}");
            }
        }
    }
}

/// **A test executable killed from outside says so.** Under every format, a
/// run that ends some way the runtime does not end it -- here `SIGKILL`, which
/// nothing in the process can catch -- gets one line on stderr naming how it
/// ended, after whatever the report managed to say.
///
/// What it was: nothing at all. Both streams empty and a failed status, so a
/// CI log showed a red test with no clue, which is how one macOS failure of
/// `json_accounts_for_every_test_when_the_run_ends_early` arrived.
#[cfg(unix)]
#[test]
fn a_run_killed_from_outside_says_how_it_ended() {
    let w = world(
        r#"module app::main;

import std::core::{assert, print};
import std::foreign::{Foreign};

extern fn getpid() -> Int;
extern fn kill(pid: Int, signal: Int) -> Int;

pub fn main() {}

test "a is killed" { print("a printed"); with { foreign: Foreign::real() } { assert(kill(getpid(), 9) == 0) }; }
"#,
    );
    for format in ["human", "json", "junit"] {
        for said in khora_test(&w, &["--format", format]) {
            let all = format!("[{format}] {}", said.all());
            assert!(!said.ok, "{all}");
            assert!(said.err.contains("ended with signal: 9 (SIGKILL)"), "how it ended, on stderr:\n{all}");
        }
    }
}

/// **The same in JUnit.** A serial run that a test ends early: the test that
/// passed first is a plain `testcase`, the one that ended the run is the one
/// `error`, with what it printed in its `system-out`, and the one that never
/// started is `skipped` with the reason. The counts add up.
#[test]
fn junit_reports_a_passed_test_as_passed_when_a_later_one_ends_the_run() {
    let w = world(&FATAL.replace("@SERIAL@", SERIAL));
    for (ending, why) in ENDINGS {
        for said in khora_test(&w, &["--format", "junit", "--filter", &format!("{ending}: ")]) {
            let all = format!("[{ending}] {}", said.all());
            assert!(!said.ok, "{all}");
            let doc = junit(&said.out);
            let name = |n: &str| format!("{ending}: {n}");
            assert_eq!(doc.cases, [name("a passes"), name("b ends the run"), name("c")], "{all}");
            // Windows: the stream stops at the overflow (see the JSON test
            // above), so the test that ran out and the one after it are each
            // an `error` naming how the process ended, not one error and one
            // skip; the test that passed first is still a pass.
            let (errors, skipped) = if cfg!(windows) && ending == "stack" {
                (vec![name("b ends the run"), name("c")], vec![])
            } else {
                (vec![name("b ends the run")], vec![name("c")])
            };
            assert_eq!(doc.errors, errors, "only the test that ended the run:\n{all}");
            assert!(doc.failures.is_empty(), "{all}");
            assert_eq!(doc.skipped, skipped, "{all}");
            let output_of = |n: &str| -> String {
                doc.outputs.iter().filter(|(case, _)| *case == name(n)).map(|(_, t)| t.as_str()).collect()
            };
            assert_eq!(output_of("a passes"), "a printed {\n", "{all}");
            if cfg!(windows) && ending == "stack" {
                assert!(said.err.contains(why), "the overflow, on stderr:\n{all}");
                continue;
            }
            assert!(output_of("b ends the run").starts_with("b printed this before the end\n"), "{all}");
            let root = &doc.roots[0];
            let attr = |key: &str| root.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
            assert_eq!((attr("tests"), attr("failures"), attr("errors")), (Some("3"), Some("0"), Some("1")), "{all}");
            assert!(said.out.contains(why), "the reason, in the report:\n{all}");
        }
    }
}

/// **A filter that matches nothing says so in every format.** It fails the
/// run, as it does in `human` -- in CI it is a step that tested nothing --
/// and the reason has to reach the reader: `human` prints it, `json` puts it
/// on stderr, and `junit` makes it the `(run)` error's message. It was
/// "exit status: 1" in `junit` and nothing at all in `json`.
#[test]
fn a_filter_that_matches_nothing_says_so_in_every_format() {
    let w = world(SUITE);
    let why = "no tests matching `zzz` (4 declared)";
    for said in khora_test(&w, &["--filter", "zzz"]) {
        assert!(!said.ok, "{}", said.all());
        assert_eq!(said.out, format!("{why}\n"), "{}", said.all());
    }
    for said in khora_test(&w, &["--filter", "zzz", "--format", "json"]) {
        let all = said.all();
        assert!(!said.ok, "{all}");
        for line in said.out.lines() {
            serde_json::from_str::<serde_json::Value>(line)
                .unwrap_or_else(|e| panic!("not JSON ({e}): {line:?}\n{all}"));
        }
        assert!(said.err.contains(why), "the reason, on stderr:\n{all}");
    }
    for said in khora_test(&w, &["--filter", "zzz", "--format", "junit"]) {
        let all = said.all();
        assert!(!said.ok, "{all}");
        let doc = junit(&said.out);
        assert_eq!(doc.cases, ["(run)"], "{all}");
        assert!(said.out.contains(&format!("message=\"{why}\"")), "the reason, in the report:\n{all}");
    }
}

/// **`human` prints what it always printed** for a passing package, byte for
/// byte: a line per test in the order written, a blank line, the summary.
#[test]
fn a_passing_package_prints_the_same_human_report() {
    let w = world(
        r#"module app::main;

import std::core::{assert};

pub fn main() {}

test "first" { assert(1 == 1); }

test "second" { assert(2 == 2); }
"#,
    );
    for said in khora_test(&w, &[]) {
        assert!(said.ok, "{}", said.all());
        assert_eq!(said.out, "test first ... ok\ntest second ... ok\n\n2 passed, 0 failed\n", "{}", said.all());
    }
    for said in khora_test(&w, &["--format", "human"]) {
        assert_eq!(said.out, "test first ... ok\ntest second ... ok\n\n2 passed, 0 failed\n", "{}", said.all());
    }
}
