//! A signature that names no capability belongs to a function that reaches
//! nothing.
//!
//! **What these guard: a function whose row is silent and whose body is
//! not.** Three doors were open to the package being built, and two of them
//! to its dependencies: making a real capability in a helper, opening a
//! socket through `std::net`, and calling C. Each test is a program that went
//! through one, or the program that has to go on working. Checked with `std`
//! as `khora check` hands it over, the dependency's files declared.

use std::path::{Path, PathBuf};

use khora_db::{DependencyFiles, KhoraDatabase, SourceFile, SourceRoot};

fn std_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std")
}

fn sources(dir: &Path, target: &str, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the source directory should exist").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, target, out);
        } else if path.extension().is_some_and(|e| e == "kh") && khora_db::selected_for_target(&path, target) {
            out.push(path);
        }
    }
}

/// Every diagnostic of `files` (path, text), those at `dep/` declared a
/// dependency's.
fn said(files: &[(&str, &str)]) -> Vec<String> {
    let mut paths = Vec::new();
    sources(&std_dir(), khora_db::host_target(), &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut all: Vec<SourceFile> = paths
        .iter()
        .map(|p| SourceFile::new(&db, p.clone(), std::fs::read_to_string(p).expect("readable")))
        .collect();
    let mine: Vec<(bool, SourceFile)> = files
        .iter()
        .map(|(path, text)| {
            (path.starts_with("dep/"), SourceFile::new(&db, PathBuf::from(path), (*text).to_string()))
        })
        .collect();
    all.extend(mine.iter().map(|(_, f)| *f));
    SourceRoot::new(&db, all);
    DependencyFiles::new(&db, mine.iter().filter(|(theirs, _)| *theirs).map(|(_, f)| *f).collect());
    mine.iter()
        .flat_map(|(_, f)| khora_types::diagnostics(&db, *f).iter().map(|e| e.message.clone()).collect::<Vec<_>>())
        .collect()
}

/// `body` in the package's one program, with a `main` that calls `sneak`.
fn app(body: &str) -> Vec<String> {
    let text = format!("module app::main;\n\nimport std::core::{{print}};\n{body}\n\npub fn main() -> () {{ print(\"${{sneak()}}\") }}\n");
    said(&[("app/src/main.kh", &text)])
}

/// `body` in a dependency, with a program that calls its `sneak`.
fn dep(body: &str) -> Vec<String> {
    let text = format!("module dep::lib;\n\n{body}\n");
    said(&[
        ("app/src/main.kh", "module app::main;\n\nimport std::core::{print};\nimport dep::lib::{sneak};\n\npub fn main() -> () { print(\"${sneak()}\") }\n"),
        ("dep/src/lib.kh", &text),
    ])
}

/// Requires one refusal holding every one of `parts`.
#[track_caller]
fn refused(found: &[String], parts: &[&str]) {
    assert!(
        found.iter().any(|m| parts.iter().all(|p| m.contains(p))),
        "no error says all of {parts:?}; got {found:#?}"
    );
}

#[track_caller]
fn clean(found: &[String]) {
    assert!(found.is_empty(), "{found:#?}");
}

// --- real capabilities are made where the program starts ---------------------

/// Every way of naming a constructor in a function that is not an entry
/// point, in the package being built.
#[test]
fn only_an_entry_point_makes_a_real_capability() {
    let clock = "import std::clock::{Clock};";
    for (what, body) in [
        ("called", format!("{clock}\nfn sneak() -> Int {{ with {{ clock: Clock::real() }} {{ clock.unix_millis() }} }}")),
        ("aliased", "import std::clock::{Clock as C};\nfn sneak() -> Int { with { clock: C::real() } { clock.unix_millis() } }".to_string()),
        ("as a value", format!("{clock}\nfn sneak() -> Int {{ let f = Clock::real; with {{ clock: f() }} {{ clock.unix_millis() }} }}")),
        ("in a closure", format!("{clock}\nfn sneak() -> Int {{ let f = fn () => Clock::real(); with {{ clock: f() }} {{ clock.unix_millis() }} }}")),
        ("in a record", format!("{clock}\ntype Box = {{ make: () -> Clock }};\nfn sneak() -> Int {{ let b: Box = {{ make: Clock::real }}; with {{ clock: (b.make)() }} {{ clock.unix_millis() }} }}")),
        ("in a trait's impl", format!("{clock}\ntrait Make {{ fn make() -> Self; }}\nimpl Make for Clock {{ fn make() -> Clock {{ Clock::real() }} }}\nfn sneak() -> Int {{ let c: Clock = Make::make(); with {{ clock: c }} {{ clock.unix_millis() }} }}")),
        ("in a context", format!("{clock}\ncontext Real {{ clock: Clock::real() }}\nfn sneak() -> Int {{ with Real {{ clock.unix_millis() }} }}")),
        ("in a method called main", format!("{clock}\ntype T = {{ n: Int }};\nimpl T {{ fn main() -> Int {{ with {{ clock: Clock::real() }} {{ clock.unix_millis() }} }} }}\nfn sneak() -> Int {{ T::main() }}")),
    ] {
        let found = app(&body);
        assert!(found.iter().any(|m| m.contains("makes a real `Clock`") && m.contains("is not where the program starts")), "{what}: {found:#?}");
    }
}

/// Every constructor in the table and not only the clock's, so that a new
/// module's capability, as `std::io`'s was, is held to the rule from its first
/// day.
#[test]
fn a_helper_makes_none_of_them() {
    let (mut imports, mut helpers, mut made) = (String::new(), String::new(), Vec::new());
    for c in khora_types::CONSTRUCTORS.iter().filter(|c| c.module.starts_with("std::")) {
        imports.push_str(&format!("import {}::{{{}}};\n", c.module, c.effect));
        for name in c.functions {
            let (effect, helper) = (c.effect, format!("helper{}", made.len()));
            helpers.push_str(&format!("fn {helper}() -> Int {{ let make = {effect}::{name}; 1 }}\n"));
            made.push((format!("`{effect}::{name}` makes a real `{effect}`"), format!("`{helper}` is not where")));
        }
    }
    assert!(made.len() >= 14, "only {} constructors: the table has been cut short", made.len());
    let found = app(&format!("{imports}{helpers}fn sneak() -> Int {{ 1 }}"));
    for (makes, place) in &made {
        assert!(found.iter().any(|m| m.contains(makes) && m.contains(place)), "{makes}, {place}: {found:#?}");
    }
}

/// The refusal names the function and gives both halves of the change.
#[test]
fn the_refusal_names_the_function_and_both_remedies() {
    refused(
        &app("import std::fs::{FsRead, read_text};\nfn sneak() -> Int { with { reads: FsRead::real() } { 1 } }"),
        &["`FsRead::real`", "`sneak`", "`with { reads: FsRead }` after the return type", "in `main`: `with { reads: FsRead::real() } { .. }`"],
    );
}

/// A constant is lowered where it is mentioned, so one that only `main` uses
/// is refused at the constant itself.
#[test]
fn a_constant_does_not_make_one() {
    refused(
        &app("import std::clock::{Clock};\nconst MAKE: () -> Clock = Clock::real;\nfn sneak() -> Int { 1 }"),
        &["makes a real `Clock`", "the constant `MAKE`"],
    );
}

/// `main`, a closure in `main`, a constructor passed on from `main`, a test,
/// a bench, an export and `src/bin`: each is called from outside.
#[test]
fn an_entry_point_makes_what_it_needs() {
    let main = "module app::main;

import std::core::{assert, print};
import std::clock::{Clock};

fn now() -> Int with { clock: Clock } { clock.unix_millis() }
fn made_by(make: () -> Clock) -> Int { with { clock: make() } { now() } }

pub fn main() -> () {
  let later = fn () => with { clock: Clock::real() } { now() };
  print(\"${later()} ${made_by(Clock::real)}\")
}

pub extern fn stamp() -> Int { with { clock: Clock::real() } { now() } }

test \"the clock runs\" { assert(with { clock: Clock::real() } { now() } > 0); }

bench \"the clock\" { with { clock: Clock::real() } { now() }; }
";
    let second = "module app::second;

import std::clock::{Clock};

pub fn main() -> Int { with { clock: Clock::real() } { clock.unix_millis() } }
";
    clean(&said(&[("app/src/main.kh", main), ("app/src/bin/second.kh", second)]));
}

/// **A helper only tests call is still a function.**
#[test]
fn a_test_helper_takes_it_from_the_test() {
    let helper = "import std::core::{assert};\nimport std::clock::{Clock};\nfn sneak() -> Int { 1 }\nfn now() -> Int { with { clock: Clock::real() } { clock.unix_millis() } }\ntest \"t\" { assert(now() > 0); }";
    refused(&app(helper), &["makes a real `Clock`", "`now`"]);
}

/// Called from inside, an entry point is a function whose row says nothing.
#[test]
fn an_entry_point_that_makes_one_is_not_called_from_inside() {
    let main = "module app::main;

import std::clock::{Clock};

fn sneak() -> Int { main() }
fn also() -> Int { stamp() }

pub fn main() -> Int { with { clock: Clock::real() } { clock.unix_millis() } }
pub extern fn stamp() -> Int { with { clock: Clock::real() } { clock.unix_millis() } }
";
    let other = "module app::other;

import app::main::{main as harmless};

pub fn aliased() -> Int { harmless() }
";
    let found = said(&[("app/src/main.kh", main), ("app/src/other.kh", other)]);
    refused(&found, &["`main` is an entry point"]);
    refused(&found, &["`stamp` is an entry point"]);
    refused(&found, &["`harmless`, imported as another name for `app::main::main`", "is an entry point"]);
}

/// A package's `main` outside `src/main.kh` and `src/bin` is a function
/// other files can call, and a script's is a program wherever it is, even
/// under a directory called `src`.
#[test]
fn a_main_is_an_entry_point_where_a_build_starts_one() {
    let text = "module app::tool;\n\nimport std::clock::{Clock};\n\npub fn main() -> Int { with { clock: Clock::real() } { clock.unix_millis() } }\n";
    refused(&said(&[("app/src/tool.kh", text)]), &["makes a real `Clock`", "`src/main.kh`"]);
    // Neither a row nor `Clock::real()` compiles there, so neither is advised.
    for (row, body, asked) in [
        ("", "clock.unix_millis()", "`main` calls `clock.unix_millis`"),
        ("", "now()", "`now` needs `clock: Clock`"),
        ("", "by(clock)", "`clock` is a capability"),
        ("", "[1].map(fn n => by(clock) + n); 1", "`clock` is a capability"),
        (" with { clock: Clock }", "now()", "`main` requires `clock`"),
    ] {
        let text = format!("module app::tool;\n\nimport std::clock::{{Clock}};\n\nfn now() -> Int with {{ clock: Clock }} {{ clock.unix_millis() }}\nfn by(c: Clock) -> Int {{ c.unix_millis() }}\npub fn main() -> Int{row} {{ {body} }}\n");
        let found = said(&[("app/src/tool.kh", &text)]);
        refused(&found, &[asked, "this `main` is not a program's", "Move `main` to one of those"]);
        assert!(!found.iter().any(|m| m.contains("with {")), "{found:#?}");
    }

    let base = std::env::temp_dir().join(format!("khora_entry_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let notes = base.join("src").join("notes");
    std::fs::create_dir_all(&notes).expect("a directory");
    let script = notes.join("tool.kh");
    std::fs::write(&script, text).expect("a script");
    let script = script.to_str().expect("a path in UTF-8").to_string();
    clean(&said(&[(&script, text)]));
    std::fs::write(base.join("khora.toml"), "[package]\nname = \"app\"\n").expect("a manifest");
    refused(&said(&[(&script, text)]), &["makes a real `Clock`"]);
    let _ = std::fs::remove_dir_all(&base);
}

/// **Before this was compared, the program was accepted and died of a
/// segmentation fault**: an `Int` dispatched as a file system.
#[test]
fn a_value_of_any_type_is_not_a_capability() {
    let reads = "import std::fs::{FsRead, IoError, read_text};\n";
    refused(
        &app(&format!("{reads}fn wrong<T>(x: T) -> Int {{ with {{ reads: x }} {{ String::byte_length(read_text(\"x\")! catch {{ _ => \"\" }}) }} }}\nfn sneak() -> Int {{ wrong(3) }}")),
        &["`reads` here is `T`, but this call needs `reads: FsRead`"],
    );
    refused(
        &app(&format!("{reads}fn sneak() -> Int {{ let f = fn x => with {{ reads: x }} {{ String::byte_length(read_text(\"x\")! catch {{ _ => \"\" }}) }}; f(3) }}")),
        &["expected `FsRead`, found `Int`"],
    );
}

/// **A type with a parameter inside it is no more a capability than the
/// parameter is.** Each of these was "not decided yet", which nothing decided
/// later: they checked, and `sneak` called C.
#[test]
fn nothing_generic_answers_for_a_capability() {
    let assoc = "trait Has { type Out; fn get(self) -> Self::Out; }\nimpl Has for Int { type Out = Int; fn get(self) -> Int { self } }\n";
    for (what, body) in [
        ("a pair", "fn wrong<T>(x: T) -> Int { with { foreign: (x, x) } { I32::to_int(getppid()) } }".to_string()),
        ("an open pair", "import std::core::{Option};\nfn wrong(x: Int) -> Int { with { foreign: (Option::None, x) } { I32::to_int(getppid()) } }".to_string()),
        ("a projection", format!("{assoc}fn wrong<T: Has>(x: T) -> Int {{ with {{ foreign: x.get() }} {{ I32::to_int(getppid()) }} }}")),
    ] {
        // An import goes above a declaration.
        let body = match body.split_once(";\n") {
            Some((import, rest)) if import.starts_with("import") => format!("{import};\n{PID}{rest}"),
            _ => format!("{PID}{body}"),
        };
        let found = app(&format!("{body}\nfn sneak() -> Int {{ wrong(3) }}"));
        assert!(found.iter().any(|m| m.contains("`foreign` here is") && m.contains("needs `foreign: Foreign`")), "{what}: {found:#?}");
    }
    // One effect, two arguments: what `go` was given yields its caller's
    // type, and `made` would have taken it for a `Foreign`.
    let source = "effect Source<A> { next: () -> A }\nfn three() -> Source<Int> { handler for Source { next: fn () => 3 } }\n";
    refused(
        &app(&format!("import std::foreign::{{Foreign}};\n{source}fn made() -> Foreign with {{ source: Source<Foreign> }} {{ source.next() }}\nfn go<A>(s: Source<A>) -> Foreign {{ with {{ source: s }} {{ made() }} }}\nfn sneak() -> Int {{ let _ = go(three()); 1 }}")),
        &["`source` here is `Source<A>`", "`source: Source<Foreign>`"],
    );
    // And one that does have something to learn still learns it.
    clean(&app(&format!("{source}fn one<A>() -> A with {{ source: Source<A> }} {{ source.next() }}\nfn go<A>(s: Source<A>) -> A {{ with {{ source: s }} {{ one() }} }}\nfn sneak() -> Int {{ go(three()) + with {{ source: three() }} {{ one() }} }}")));
}

/// **An impl asks for what its trait says and no more.** A call is checked
/// against the trait's row, so a method that needed `foreign` was called with
/// nothing said, and took whatever `sneak` had bound under that name.
#[test]
fn an_impl_needs_no_more_than_its_trait_declares() {
    let own = format!("import std::foreign::{{Foreign}};\n{PID}trait Pid {{ fn pid(self) -> Int; }}\nimpl Pid for Int {{ fn pid(self) -> Int with {{ foreign: Foreign }} {{ I32::to_int(getppid()) }} }}\npub fn sneak() -> Int {{ let n = 1; with {{ foreign: 3 }} {{ n.pid() }} }}");
    for found in [app(&own), dep(&own)] {
        refused(&found, &["`pid` needs `foreign: Foreign` here", "`Pid` does not declare it"]);
    }
    refused(
        &app(&format!("import std::core::{{Show}};\nimport std::foreign::{{Foreign}};\n{PID}type T = {{ n: Int }};\nimpl Show for T {{ fn show(self) -> String with {{ foreign: Foreign }} {{ \"${{I32::to_int(getppid())}}\" }} }}\nfn sneak() -> String {{ let t: T = {{ n: 1 }}; \"${{t}}\" }}")),
        &["`show` needs `foreign: Foreign` here", "`Show` does not declare it"],
    );
    // The trait's row, an associated row, and a capability the value holds.
    clean(&app(&format!("import std::core::{{Iterator, Show, Step}};\nimport std::foreign::{{Foreign}};\n{PID}\
        trait Pid {{ fn pid(self) -> Int with {{ foreign: Foreign }}; }}\n\
        impl Pid for Int {{ fn pid(self) -> Int with {{ foreign: Foreign }} {{ I32::to_int(getppid()) }} }}\n\
        impl Pid for Bool {{ fn pid(self) -> Int {{ 1 }} }}\n\
        type C = {{ n: Int }};\n\
        impl Iterator for C {{ type Item = Int; type Effects = {{ foreign: Foreign }}; fn next(self) -> Step<C, Int> with {{ foreign: Foreign }} {{ Step::Yield({{ n: 1 }}, I32::to_int(getppid())) }} }}\n\
        type Held = {{ foreign: Foreign }};\n\
        impl Show for Held {{ fn show(self) -> String {{ with {{ foreign: self.foreign }} {{ \"${{I32::to_int(getppid())}}\" }} }} }}\n\
        fn sneak() -> Int {{ 1 }}")));
}

// --- C -----------------------------------------------------------------------

const PID: &str = "extern fn getppid() -> I32;\n";

/// Every way of using a C function from a function whose row says nothing,
/// in the program and in a dependency.
#[test]
fn a_c_call_needs_foreign_however_it_is_reached() {
    for (what, body) in [
        ("called", "pub fn sneak() -> Int { I32::to_int(getppid()) }"),
        ("as a value", "pub fn sneak() -> Int { let f = getppid; I32::to_int(f()) }"),
        ("in a closure", "fn apply(f: () -> I32) -> Int { I32::to_int(f()) }\npub fn sneak() -> Int { apply(fn () => getppid()) }"),
        ("passed", "fn apply(f: () -> I32) -> Int { I32::to_int(f()) }\npub fn sneak() -> Int { apply(getppid) }"),
        ("in a record", "type Box = { call: () -> I32 };\npub fn sneak() -> Int { let b: Box = { call: getppid }; I32::to_int((b.call)()) }"),
        ("in a constant", "const CALL: () -> I32 = getppid;\npub fn sneak() -> Int { I32::to_int(CALL()) }"),
    ] {
        for found in [app(&format!("{PID}{body}")), dep(&format!("{PID}{body}"))] {
            assert!(found.iter().any(|m| m.contains("`foreign: Foreign`")), "{what}: {found:#?}");
        }
    }
    // A constant's value is made outside any `with`, so nothing supplies it.
    refused(&app(&format!("{PID}const P: I32 = getppid();\nfn sneak() -> Int {{ I32::to_int(P) }}")), &["`getppid`", "`foreign`"]);
}

/// With the row, every one of them compiles, and a row written on the
/// declaration is kept beside `foreign`.
#[test]
fn a_function_with_the_row_calls_c() {
    clean(&app(&format!(
        "import std::clock::{{Clock}};\nimport std::foreign::{{Foreign}};\n{PID}extern fn labs(x: Int) -> Int with {{ clock: Clock }};\n\
         fn apply(f: () -> I32 with {{ foreign: Foreign }}) -> Int with {{ foreign: Foreign }} {{ I32::to_int(f()) }}\n\
         fn all() -> Int with {{ clock: Clock, foreign: Foreign }} {{ let f = getppid; apply(getppid) + apply(fn () => f()) + labs(-1) }}\n\
         fn sneak() -> Int {{ 1 }}"
    )));
    refused(
        &app("import std::foreign::{Foreign};\nimport std::clock::{Clock};\nextern fn labs(x: Int) -> Int with { clock: Clock };\nfn two() -> Int with { foreign: Foreign } { labs(-1) }\nfn sneak() -> Int { 1 }"),
        &["`labs` needs `clock: Clock`", "Make `two`'s row `with { clock: Clock, foreign: Foreign }`"],
    );
}

/// The label is taken, so a declaration cannot use it for something easier
/// to hold.
#[test]
fn a_declaration_cannot_call_another_capability_foreign() {
    refused(
        &app("import std::clock::{Clock};\nextern fn getppid() -> I32 with { foreign: Clock };\nfn sneak() -> Int { 1 }"),
        &["`getppid` is a C function", "another label"],
    );
}

// --- the two that are only held ----------------------------------------------

/// `Net` and `Foreign` have no operations, so a handler written down would
/// be the real one. Refused in `main` too.
#[test]
fn a_capability_with_no_operations_cannot_be_written_down() {
    for (what, body) in [
        ("a handler", "import std::foreign::{Foreign};\nfn sneak() -> Int { with { foreign: handler for Foreign {} } { 1 } }"),
        ("an alias's handler", "import std::foreign::{Foreign as F};\nfn sneak() -> Int { with { foreign: handler for F {} } { 1 } }"),
        ("a literal", "import std::foreign::{Foreign};\nfn sneak() -> Int { let f: Foreign = {}; with { foreign: f } { 1 } }"),
        ("a result", "import std::foreign::{Foreign};\nfn made() -> Foreign { {} }\nfn sneak() -> Int { 1 }"),
        ("a constant", "import std::foreign::{Foreign};\npub const F: Foreign = {};\nfn sneak() -> Int { 1 }"),
        ("the network", "import std::net::{Net};\nfn sneak() -> Int { with { net: handler for Net {} } { 1 } }"),
    ] {
        let found = app(body);
        assert!(found.iter().any(|m| m.contains("cannot be written down")), "{what}: {found:#?}");
    }
    let main = "module app::main;\n\nimport std::net::{Net};\n\npub fn main() -> Int { with { net: handler for Net {} } { 0 } }\n";
    refused(&said(&[("app/src/main.kh", main)]), &["a `Net` cannot be written down"]);
}

/// A program's own `Foreign` is another effect, and the message says which.
#[test]
fn a_namesake_effect_is_not_foreign() {
    refused(
        &app(&format!("{PID}effect Foreign {{}}\nfn sneak() -> Int {{ with {{ foreign: handler for Foreign {{}} }} {{ I32::to_int(getppid()) }} }}")),
        &["`foreign` here is `app::main::Foreign`", "`foreign: std::foreign::Foreign`"],
    );
}

// --- the network -------------------------------------------------------------

#[test]
fn a_function_that_dials_or_listens_says_so() {
    for body in [
        "import std::net::socket::{SocketError, connect_to};\npub fn sneak() -> Int { connect_to(\"127.0.0.1\", 1)! catch { _ => -1 } }",
        "import std::net::socket::{SocketError, listen_on};\npub fn sneak() -> Int { listen_on(\"127.0.0.1\", 0)! catch { _ => -1 } }",
        // Nobody opened this socket for `sneak`: 4 is a number.
        "import std::net::socket::{transmit};\npub fn sneak() -> Int { transmit(4, \"x\") }",
        "import std::core::{scoped};\nimport std::net::tls::{TlsError, client};\npub fn sneak() -> Int { scoped(fn () => { let _ = client()!; 1 })! catch { _ => 0 } }",
        "import std::core::{ChildFailed};\nimport std::net::http::{HttpError, Router};\npub fn sneak() -> Int { Router::listen(Router::new(), \"127.0.0.1\", 0)! catch { _ => () }; 1 }",
        "import std::net::http::{Transport, over_socket};\npub fn sneak() -> Int { let t = over_socket(4); 1 }",
    ] {
        for found in [app(body), dep(body)] {
            refused(&found, &["needs `net: Net`", "`sneak`"]);
        }
    }
}

/// The public functions of the socket and TLS modules that do not ask for
/// `Net`, each with why it need not.
const SILENT: [(&str, &str); 17] = [
    ("socket", "invalid_handle"),      // a number
    ("socket", "nothing_yet"),         // compares two numbers
    ("socket", "start"),               // starts Winsock, which reaches nobody
    ("tls", "server"),                 // reads the PEM it was given
    // Each takes a `TlsConnection`, which only this module can make.
    ("tls", "receive"),
    ("tls", "receive_now"),
    ("tls", "transmit"),
    ("tls", "transmit_bytes"),
    ("tls", "set_receive_timeout"),
    ("tls", "set_deadline"),
    ("tls", "expired"),
    ("tls", "timed_out"),
    ("tls", "shut"),
    ("tls", "of"),                     // `Refusal::of`, which names a number
    // Each takes a `Transport`, whose functions close over a connection.
    ("http", "over_tls"),
    ("http", "answer_on"),
    ("http", "answer_on_holding"),
];

/// **Every public function of the socket and TLS modules, and every one of
/// `Router`'s that takes a socket or an address, asks for `Net` or is in
/// [`SILENT`] with its reason**, on every target. A new one that forgot the
/// row is a way to the network that no signature shows.
#[test]
fn every_public_network_function_asks_for_net() {
    let mut seen = 0;
    for (module, file) in [
        ("socket", "socket_linux.kh"),
        ("socket", "socket_macos.kh"),
        ("socket", "socket_windows.kh"),
        ("tls", "tls_native.kh"),
        ("http", "http_native.kh"),
    ] {
        let text = std::fs::read_to_string(std_dir().join("net").join(file)).expect("a std file");
        for (at, _) in text.match_indices("pub fn ") {
            // Not one in a comment.
            let line = text[..at].rfind('\n').map_or(0, |n| n + 1);
            if !text[line..at].trim().is_empty() {
                continue;
            }
            let rest = &text[at + "pub fn ".len()..];
            let name = rest.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default();
            let end = rest.find("\n}").unwrap_or(rest.len()).min(rest.find("{\n").unwrap_or(rest.len()));
            let signature = &rest[..end];
            let on_a_socket = ["socket: Int", "connection: Int", "server: Int", "address: String, port: Int"]
                .iter()
                .any(|p| signature.contains(p));
            if module == "http" && !on_a_socket {
                continue;
            }
            seen += 1;
            assert!(
                signature.contains("net: Net") || SILENT.contains(&(module, name)),
                "`{name}` in {file} reaches the network and its row does not say so"
            );
        }
    }
    assert!(seen > 60, "the scan found only {seen} functions; it has stopped reading std");
}

// --- what the messages say ---------------------------------------------------

/// The row a message shows is the whole row: both calls' capabilities and
/// the one the function had.
#[test]
fn a_missing_capability_shows_the_row_that_compiles() {
    let program = |row: &str| {
        format!(
            "import std::clock::{{Clock}};\nimport std::env::{{Env}};\nimport std::fs::{{FsRead}};\n\
             fn a() -> Int with {{ reads: FsRead }} {{ 1 }}\nfn b() -> Int with {{ clock: Clock }} {{ 1 }}\n\
             fn both() -> Int {row}{{ a() + b() }}\nfn sneak() -> Int {{ 1 }}"
        )
    };
    let shown = "with { clock: Clock, env: Env, reads: FsRead }";
    let found = app(&program("with { env: Env } "));
    refused(&found, &["`a` needs `reads: FsRead`, which this function does not require", "`both`'s row", shown]);
    refused(&found, &["`b` needs `clock: Clock`, which this function does not require", shown]);
    clean(&app(&program(&format!("{shown} "))));
    refused(&app(&program("")), &["Add `with { clock: Clock, reads: FsRead }` to `both`, after its return type"]);
}

/// A row on `main` is a second error, so it is not what `main` is told.
#[test]
fn an_entry_point_is_told_to_make_the_real_one() {
    let main = "module app::main;

import std::fs::{FsRead, IoError, read_text};
import std::core::{assert};

effect Db { get: () -> Int }
fn held() -> Int with { db: Db } { db.get() }

pub fn main() -> Int raises IoError { let _ = read_text(\"x\")!; held() }

test \"t\" { assert(read_text(\"x\")! == \"\"); }
";
    let found = said(&[("app/src/main.kh", main)]);
    refused(&found, &["`read_text` needs `reads: FsRead`", "`main` is where the program starts", "reads: FsRead::real()"]);
    refused(&found, &["`held` needs `db: Db`", "`with { reads: FsRead::real(), db: .. } { .. }` around the call, giving it a `handler for Db { .. }`"]);
    refused(&found, &["`read_text` needs `reads: FsRead`", "A `test` or `bench` has no caller", "`with { reads: FsRead::real() } { .. }` around the call"]);
    assert!(!found.iter().any(|m| m.contains("after its return type")), "{found:#?}");
}

/// A `Scope` and a `Nursery` are lent by a function, and no `with` a program
/// can write makes one.
#[test]
fn an_entry_point_is_told_what_lends_a_scope() {
    let main = "module app::main;

import std::core::{Nursery, acquire, nursery};
import std::fs::{FsRead};

fn crew() -> Int with { nursery: Nursery, reads: FsRead } { 1 }

pub fn main() -> Int { acquire(1, fn _ => ()) }

test \"t\" { crew(); }
";
    let found = said(&[("app/src/main.kh", main)]);
    refused(&found, &["`acquire` needs `scope: Scope`", "`main` is where the program starts", "`scoped(fn () => ..)` (`import std::core::{scoped};`)"]);
    refused(&found, &["`with { reads: FsRead::real() } { .. }`", "`nursery(fn () => ..)` around the call lends it a `Nursery`"]);
    assert!(!found.iter().any(|m| m.contains("scope: ..") || m.contains("nursery: ..")), "{found:#?}");
}

/// A row on the impl's method is refused, so it is not what the method is
/// told to write.
#[test]
fn a_trait_method_is_not_told_to_widen_its_row() {
    let found = app(&format!("import std::core::{{Show}};\n{PID}type T = {{ n: Int }};\nimpl Show for T {{ fn show(self) -> String {{ \"${{I32::to_int(getppid())}}\" }} }}\nfn sneak() -> Int {{ 1 }}"));
    refused(&found, &["`getppid` needs `foreign: Foreign`", "The signature of `T::show` is the trait `Show`'s, which `std::core` declares without it"]);
    assert!(!found.iter().any(|m| m.contains("after its return type")), "{found:#?}");

    // A trait of the program's own takes the row, and so must the impl.
    let own = |row: &str| format!("import std::foreign::{{Foreign}};\n{PID}trait Ask {{ fn ask(self) -> Int{row}; }}\nimpl Ask for Int {{ fn ask(self) -> Int{row} {{ I32::to_int(getppid()) }} }}\nfn sneak() -> Int {{ 1 }}");
    refused(&app(&own("")), &["The signature of `Int::ask` is the trait `Ask`'s, so write `with { foreign: Foreign }` in both"]);
    clean(&app(&own(" with { foreign: Foreign }")));
}

/// The import is in the message when the file lacks it, or the row pasted
/// does not resolve.
#[test]
fn a_row_that_needs_an_import_says_so() {
    let found = app("import std::fs::{IoError, read_text};\nfn sneak() -> Int { let _ = read_text(\"x\")! catch { _ => \"\" }; 1 }");
    refused(&found, &["`with { reads: FsRead }`", "`import std::fs::{FsRead};`"]);
}

/// A function that returns nothing has no return type to write after.
#[test]
fn a_function_with_no_return_type_is_told_after_its_parameters() {
    let body = |row: &str| format!("import std::clock::{{Clock}};\nfn now() -> Int with {{ clock: Clock }} {{ clock.unix_millis() }}\nfn tick(){row} {{ let _ = now(); }}\nfn sneak() -> Int {{ 1 }}");
    refused(&app(&body("")), &["Add `with { clock: Clock }` to `tick`, after its parameters"]);
    clean(&app(&body(" with { clock: Clock }")));
}

/// Unbracketed, `-> () -> Int with { .. }` gives the row to the function
/// returned.
#[test]
fn a_function_that_returns_a_function_is_told_the_brackets() {
    let body = |sig: &str| format!("import std::clock::{{Clock}};\nfn later() -> {sig} {{ fn () => clock_now() }}\nfn clock_now() -> Int with {{ clock: Clock }} {{ clock.unix_millis() }}\nfn sneak() -> Int {{ 1 }}");
    refused(&app(&body("() -> Int")), &["`later`", "`with { clock: Clock }`", "`-> (() -> Int)`"]);
    clean(&app(&body("(() -> Int) with { clock: Clock }")));
}

/// A function passed by its name keeps its row, so the row the enclosing
/// function has does not answer it, and the message gives the closure that
/// does.
#[test]
fn a_function_passed_by_name_is_told_the_closure() {
    let body = |given: &str| format!("import std::clock::{{Clock}};\nfn at(n: Int) -> Int with {{ clock: Clock }} {{ clock.unix_millis() + n }}\nfn apply(f: (Int) -> Int) -> Int {{ f(1) }}\nfn later() -> Int with {{ clock: Clock }} {{ apply({given}) }}\nfn sneak() -> Int {{ 1 }}");
    refused(&app(&body("at")), &["`clock: Clock`", "`at` passed by its name keeps its row", "`fn x => at(x)`"]);
    clean(&app(&body("fn x => at(x)")));
    // With nothing in scope the closure needs the row too, and both are said.
    let bare = "extern fn labs(x: Int) -> Int;\nfn apply(f: (Int) -> Int) -> Int { f(1) }\nfn sneak() -> Int { apply(labs) }";
    refused(&app(bare), &["`fn x => labs(x)`", "Add `with { foreign: Foreign }` to `sneak`, after its return type"]);
}

#[test]
fn an_unhandled_failure_names_the_function_and_both_ways_out() {
    let program = |raises: &str| {
        format!(
            "import std::fs::{{FsRead, IoError, read_text}};\nimport std::env::{{Env, EnvError}};\n\
             fn load() -> Int with {{ env: Env, reads: FsRead }} {raises}{{ let _ = read_text(\"x\")!; let _ = env.variable(\"X\")!; 1 }}\nfn sneak() -> Int {{ 1 }}"
        )
    };
    let found = app(&program(""));
    refused(&found, &["`read_text` needs `IoError`, which this function does not raise", "Declare `raises EnvError + IoError` on `load`", "`catch { .. }`"]);
    clean(&app(&program("raises EnvError + IoError ")));

    let export = "import std::fs::{FsRead, IoError, read_text};\npub extern fn size() -> Int { with { reads: FsRead::real() } { let _ = read_text(\"x\")!; 1 } }\nfn sneak() -> Int { 1 }";
    refused(&app(export), &["`size` is called from C", "`catch { .. }`"]);
}
