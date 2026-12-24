#![cfg(feature = "llvm")]

//! `Shared<A>` and `Dict<K, V>`, against the real `std`.
//!
//! The two go together. The sharing rules refuse a mutable value to a second
//! fiber on purpose, and `Shared` is what they refuse it *until* — but a cell
//! may only hold something shareable, and `Map` mutates its buckets in place,
//! so a shared table needs a map that is never written. `Dict` is that map.
//!
//! `docs/design/shared.md` decides the shape: a cell, not a lock over a
//! mutable record. Nothing unshareable goes in or comes out, which is what
//! makes the escape question — the one Rust answers with lifetimes — not arise.
//!
//! Compiled against `std` itself rather than a copy, because the point of
//! most of these is that the library composes.

use crate::harness;

use std::path::PathBuf;
use std::process::Command;

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

/// Every `.kh` file of `std`, plus the program under test.
fn sources(db: &KhoraDatabase, dir: &std::path::Path, main: &str) -> Vec<SourceFile> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std");
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(here) = stack.pop() {
        for entry in std::fs::read_dir(&here).expect("a readable std") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "kh")
                && khora_db::selected_for_target(&path, khora_db::host_target())
            {
                let text = std::fs::read_to_string(&path).expect("readable");
                out.push(SourceFile::new(db, path, text));
            }
        }
    }
    out.push(SourceFile::new(db, dir.join("main.kh"), main.to_string()));
    out
}

fn run(name: &str, main: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let root = SourceRoot::new(&db, sources(&db, &dir, main));
    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<String> = errors.into_iter().map(|e| e.message).collect();
        panic!("compiling `{name}` failed:\n  {}\n\n{main}", messages.join("\n  "));
    }

    let output = Command::new(&exe).output().expect("the program should run");
    assert!(output.status.success(), "`{name}` exited with {:?}", output.status.code());
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

// --- the cell --------------------------------------------------------------

/// Read, replace, and read-modify-write, which is the whole surface.
#[test]
fn a_cell_holds_a_value_and_swaps_it() {
    let out = run(
        "shared_basics",
        "module main;
import std::core::{Shared, print};

pub fn main() -> () {
  let count = Shared::of(0);
  print(Int::to_string(Shared::get(count)));
  Shared::set(count, 7);
  print(Int::to_string(Shared::get(count)));
  // `update` gives back what it left in there, so a caller can see what it did
  // without a second read another fiber could get between.
  print(Int::to_string(Shared::update(count, fn n => n + 1)));
  print(Int::to_string(Shared::get(count)))
}
",
    );
    assert_eq!(out, "0\n7\n8\n8\n");
}

/// The motivating case, and the one the sharing rules refuse outright for a
/// `mut` record: a test double that counts its calls.
///
/// The handler captures a `Shared<Int>`, which is shareable, so it passes the
/// certification at the `handler for` literal that every handler goes through.
#[test]
fn a_handler_can_count_its_calls() {
    let out = run(
        "shared_double",
        "module main;
import std::core::{Shared, print};

effect Ledger { balance: (Int) -> Int, }

fn report(id: Int) -> Int with { ledger: Ledger } { ledger.balance(id) }

pub fn main() -> () {
  let calls = Shared::of(0);
  with { ledger: handler for Ledger {
    balance: fn id => { Shared::update(calls, fn n => n + 1); id * 10 },
  } } {
    print(Int::to_string(report(4)));
    print(Int::to_string(report(5)));
  };
  print(Int::to_string(Shared::get(calls)))
}
",
    );
    assert_eq!(out, "40\n50\n2\n", "the double recorded both calls");
}

/// No lost update. Each fiber reads, adds and writes as one step, so the
/// increments cannot interleave and lose one.
#[test]
fn several_fibers_update_one_cell() {
    let out = run(
        "shared_fibers",
        "module main;
import std::core::{Fiber, Fibers, Shared, print};

fn bump(cell: Shared<Int>) -> () { Shared::update(cell, fn n => n + 1); }

pub fn main() -> () {
  let count = Shared::of(0);
  let crew = Fibers::open();
  let mut i = 0;
  while i < 8 {
    Fibers::spawn(crew, fn () => bump(count));
    i = i + 1;
  };
  let _stopped = Fibers::wait(crew);
  print(Int::to_string(Shared::get(count)))
}
",
    );
    assert_eq!(out, "8\n", "every one of the eight increments landed");
}

/// A cell holding something boxed releases it, and releases the one it
/// replaced.
#[test]
fn a_cell_releases_what_it_held() {
    let out = run(
        "shared_leaks",
        "module main;
import std::core::{List, Shared, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

fn work() -> () {
  let names = Shared::of(List::Cons(\"a\", List::Nil));
  Shared::update(names, fn rest => List::Cons(\"b\", rest));
  Shared::set(names, List::Nil);
  print(Int::to_string(List::length(Shared::get(names))))
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  work();
  let live = khora_live_count();
  print(Int::to_string(live))
} }
",
    );
    assert_eq!(out, "0\n0\n", "the trailing 0 is the live-object count");
}

/// **A field read through a projection is counted, even when it is lent.**
///
/// `Shared::update(h.cell, g)` only looks at the cell, and `g` replaces
/// `h.cell` while `update` is inside the old one. The old cell survives
/// because reading `h.cell` took a reference of its own. Borrowing it whole,
/// as a read through a binding is borrowed, would let `g`'s write release the
/// last reference under `update`. That variant segfaulted here where this
/// prints `3` and a live count of 0. A binding cannot be reassigned by code a
/// read runs, and a `mut` field can, which is where borrowing has to stop.
///
/// This pins the fallback, so it passes with field borrowing off as well;
/// it goes red only if borrowing is widened to projections.
#[test]
fn a_cell_replaced_inside_its_own_update_survives_the_update() {
    let out = run(
        "shared_cell_in_a_field",
        "module main;
import std::core::{Shared, String, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

type Holder = { mut cell: Shared<String> };

fn swap_inside(h: Holder) -> Int {
  let g = fn old => {
    h.cell = Shared::of(\"new\");
    old + \"!\"
  };
  Shared::update(h.cell, g);
  String::byte_length(Shared::get(h.cell))
}

fn work() -> () {
  let h: Holder = { cell: Shared::of(\"old\" + String::slice(\"xyz\", 0, 1)) };
  print(Int::to_string(swap_inside(h)))
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  work();
  print(Int::to_string(khora_live_count()))
} }
",
    );
    assert_eq!(out, "3\n0\n", "`new` is three bytes; the trailing 0 is the live-object count");
}

// --- the map ---------------------------------------------------------------

/// Ordered, and a later insert for the same key replaces rather than adds.
#[test]
fn a_dict_keeps_its_keys_in_order() {
    let out = run(
        "dict_order",
        "module main;
import std::core::{Dict, List, Option, Pair, print};

fn show(entries: List<Pair<Int, String>>) -> String {
  match entries {
    List::Nil => \"\",
    List::Cons(first, rest) =>
      Int::to_string(first.key) + \":\" + first.value + \" \" + show(rest),
  }
}

pub fn main() -> () {
  let d = Dict::new()
    |> Dict::insert(3, \"c\")
    |> Dict::insert(1, \"a\")
    |> Dict::insert(2, \"b\")
    |> Dict::insert(1, \"A\");
  print(show(Dict::entries(d)));
  print(Int::to_string(Dict::size(d)));
  match Dict::get(d, 2) { Option::None => print(\"missing\"), Option::Some(v) => print(v) };
  match Dict::get(d, 9) { Option::None => print(\"missing\"), Option::Some(v) => print(v) }
}
",
    );
    assert_eq!(out, "1:A 2:b 3:c \n3\nb\nmissing\n");
}

/// Persistent: the map an insert or a removal was taken from is still there,
/// unchanged. That is the property a `Shared<Dict>` rests on — a reader holds
/// a whole map, not a view of one being edited underneath it.
#[test]
fn a_dict_is_not_changed_by_what_is_derived_from_it() {
    let out = run(
        "dict_persistent",
        "module main;
import std::core::{Dict, List, Pair, print};

fn keys(entries: List<Pair<Int, String>>) -> String {
  match entries {
    List::Nil => \"\",
    List::Cons(first, rest) => Int::to_string(first.key) + \" \" + keys(rest),
  }
}

pub fn main() -> () {
  let d = Dict::new() |> Dict::insert(1, \"a\") |> Dict::insert(2, \"b\");
  let more = Dict::insert(d, 3, \"c\");
  let fewer = Dict::remove(d, 1);
  print(keys(Dict::entries(d)));
  print(keys(Dict::entries(more)));
  print(keys(Dict::entries(fewer)))
}
",
    );
    assert_eq!(out, "1 2 \n1 2 3 \n2 \n", "the original outlived both");
}

/// Balanced, which is the whole reason it is a tree and not an association
/// list. Sorted insertion is the shape that degenerates an unbalanced one into
/// a chain: 500 of them must not be 500 deep.
#[test]
fn a_dict_stays_balanced_under_sorted_insertion() {
    let out = run(
        "dict_balance",
        "module main;
import std::core::{Dict, print};

fn ladder(into: Dict<Int, Int>, n: Int) -> Dict<Int, Int> {
  if n == 0 { into } else { ladder(Dict::insert(into, n, n), n - 1) }
}

fn depth(d: Dict<Int, Int>) -> Int {
  match d {
    Dict::Empty => 0,
    Dict::Node(n, k, v, l, r) => {
      let a = depth(l);
      let b = depth(r);
      1 + (if a > b { a } else { b })
    },
  }
}

pub fn main() -> () {
  let big = ladder(Dict::new(), 500);
  print(Int::to_string(Dict::size(big)));
  // Perfectly balanced would be 9. Weight-balanced with a slack of three
  // gives a little more; anything near 500 would mean no rotation happened.
  print(if depth(big) < 20 { \"balanced\" } else { \"a chain\" })
}
",
    );
    assert_eq!(out, "500\nbalanced\n");
}

/// Emptied one key at a time, with the rotations that go with it, and nothing
/// left behind.
#[test]
fn a_dict_can_be_emptied_without_leaking() {
    let out = run(
        "dict_leaks",
        "module main;
import std::core::{Dict, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

fn work() -> Int {
  let mut d = Dict::new();
  let mut i = 0;
  while i < 200 { d = Dict::insert(d, (i * 37) % 200, i); i = i + 1; };
  let kept = Dict::size(d);
  let mut j = 0;
  while j < 200 { d = Dict::remove(d, j); j = j + 1; };
  kept + Dict::size(d)
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  let total = work();
  let live = khora_live_count();
  print(Int::to_string(total));
  print(Int::to_string(live))
} }
",
    );
    assert_eq!(out, "200\n0\n", "200 distinct keys in, none left, nothing leaked");
}

// --- the two together ------------------------------------------------------

/// What the pair is for: a table several fibers read and write.
///
/// A `Map` cannot go in a cell — it mutates its buckets in place, so it is not
/// `Share` — and that is the whole reason `Dict` exists. Each fiber does a
/// read-modify-write of the entire map, which is cheap because a persistent
/// tree shares everything the insert did not touch.
#[test]
fn fibers_share_a_dict_as_a_cache() {
    let out = run(
        "shared_dict",
        "module main;
import std::core::{Dict, Fiber, Fibers, Option, Shared, print};

fn record(cache: Shared<Dict<Int, Int>>, key: Int) -> () {
  Shared::update(cache, fn table => Dict::insert(table, key, key * key));
}

pub fn main() -> () {
  let cache = Shared::of(Dict::new());
  let crew = Fibers::open();
  let mut i = 0;
  while i < 16 {
    Fibers::spawn(crew, fn () => record(cache, i));
    i = i + 1;
  };
  let _stopped = Fibers::wait(crew);
  let table = Shared::get(cache);
  print(Int::to_string(Dict::size(table)));
  match Dict::get(table, 9) {
    Option::None => print(\"missing\"),
    Option::Some(v) => print(Int::to_string(v)),
  }
}
",
    );
    assert_eq!(out, "16\n81\n", "all sixteen writers landed and the table reads back");
}

/// Accumulating a string through `update`, which is the shape a log is.
///
/// This is where the closure-concatenation bug was found: `soFar + "begin;"`
/// inside the closure `update` takes reported `arithmetic: expected Int, found
/// String`, because the parameter reaches `+` as a solved inference variable
/// rather than as a literal `String` and the check ran before zonking. The
/// annotation did not help — it was dropped in lowering. Compiled and run here
/// rather than only type-checked, so the fix is proved against a program.
#[test]
fn a_cell_accumulates_a_string() {
    let out = run(
        "shared_string_log",
        "module main;
import std::core::{Shared, print};

fn note(log: Shared<String>, what: String) -> () {
  Shared::update(log, fn (soFar: String) => soFar + what + \";\");
}

pub fn main() -> () {
  let log = Shared::of(\"\");
  note(log, \"begin\");
  note(log, \"execute\");
  note(log, \"commit\");
  // And the same with no annotation at all, solved from the other operand.
  Shared::update(log, fn soFar => soFar + \"done\");
  print(Shared::get(log))
}
",
    );
    assert_eq!(out, "begin;execute;commit;done\n");
}

// --- a record held inline -------------------------------------------------
//
// A record of pointers is laid out flat, so a cell holds it in a box it
// crossed in. Every read copies the fields out while the cell keeps them, and
// a read that does not count them makes two owners of one reference: the
// second release aborts the process with "drop of an object whose refcount is
// already zero". Each program ends by reading the live-object count, which
// is 0 only if nothing was over- or under-counted.

/// The shape the bug was found in: a record of a `String` and a `List`, read
/// by a function that consumes it, twice, then replaced and read again.
#[test]
fn a_record_read_out_of_a_cell_is_the_readers_own() {
    let out = run(
        "shared_record_get",
        r#"module main;
import std::core::{List, Shared, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

type Rec = { name: String, tags: List<String> };

fn mk(n: Int) -> Rec { { name: "n${n}", tags: List::Cons("t${n}", List::Nil) } }
fn read(r: Rec) -> Int { String::byte_length(r.name) + List::length(r.tags) }

fn work() -> Int {
  let cell = Shared::of(mk(1));
  let a = read(Shared::get(cell));
  let b = read(Shared::get(cell));
  Shared::set(cell, mk(22));
  a + b + read(Shared::get(cell))
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  let t = work();
  let live = khora_live_count();
  print("${t} ${live}")
} }
"#,
    );
    assert_eq!(out, "10 0\n", "three reads, and the trailing 0 is the live-object count");
}

/// A cell that is a temporary is released before its value is read, so the
/// reader's reference to the box is the last one and freeing it has to take
/// the box's hold on the fields with it. A box freed with no glue there
/// leaked both fields of every read: the program printed a live count of 6.
#[test]
fn a_record_read_out_of_a_temporary_cell_is_not_leaked() {
    let out = run(
        "shared_record_temporary",
        r#"module main;
import std::core::{List, Shared, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

type Rec = { name: String, tags: List<String> };

fn mk(n: Int) -> Rec { { name: "n${n}", tags: List::Cons("t${n}", List::Nil) } }
fn read(r: Rec) -> Int { String::byte_length(r.name) + List::length(r.tags) }

fn work() -> Int {
  let a = read(Shared::get(Shared::of(mk(1))));
  let b = read(Shared::update(Shared::of(mk(2)), fn r => r));
  a + b
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  let t = work();
  let live = khora_live_count();
  print("${t} ${live}")
} }
"#,
    );
    assert_eq!(out, "6 0\n", "the trailing 0 is the live-object count");
}

/// The change function is handed the cell's value while the cell keeps it,
/// and `update` hands back what the cell now holds while the cell keeps that
/// too: two more readers of the same kind as `get`.
#[test]
fn an_update_lends_a_record_and_hands_back_the_cells_own() {
    let out = run(
        "shared_record_update",
        r#"module main;
import std::core::{List, Shared, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

type Rec = { name: String, tags: List<String> };

fn mk(n: Int) -> Rec { { name: "n${n}", tags: List::Cons("t${n}", List::Nil) } }
fn read(r: Rec) -> Int { String::byte_length(r.name) + List::length(r.tags) }

fn work() -> Int {
  let cell = Shared::of(mk(1));
  // The argument handed straight back: the cell's fields, once more.
  Shared::update(cell, fn r => r);
  // A new record built from the old one's fields.
  let a = read(Shared::update(cell, fn r => { name: r.name + "x", tags: List::Cons("z", r.tags) }));
  // The old state kept as the answer, and a new one installed.
  let kept = Shared::modify(cell, fn r => { state: mk(4), result: r });
  let n = Shared::modify(cell, fn r => { state: r, result: 5 });
  a + read(kept) + n + read(Shared::get(cell))
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  let t = work();
  let live = khora_live_count();
  print("${t} ${live}")
} }
"#,
    );
    assert_eq!(out, "18 0\n", "the trailing 0 is the live-object count");
}

/// **`modify` on a small state leaked one object per counted half, per call.**
///
/// A `Changed<String, _>` is two words, so the change function hands it back
/// laid out flat rather than in a box. The flat value already owns both of
/// its halves; counting each half again on the way out, as the boxed case
/// must, left one count nobody would ever release. The three calls cover a
/// new state with the old one as the answer, the old state kept with a
/// scalar answer, and a new state built from the old one: live 3 before.
#[test]
fn a_modify_with_a_small_carrier_does_not_leak_its_halves() {
    let out = run(
        "shared_modify_inline_carrier",
        r#"module main;
import std::core::{Shared, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

fn work() -> Int {
  let c = Shared::of("s${1}");
  let a = String::byte_length(Shared::modify(c, fn s => { state: "q${2}", result: s }));
  let b = Shared::modify(c, fn s => { state: s, result: String::byte_length(s) });
  let d = String::byte_length(Shared::modify(c, fn s => { state: s + "x", result: s }));
  a + b + d + String::byte_length(Shared::get(c))
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  let t = work();
  let live = khora_live_count();
  print("${t} ${live}")
} }
"#,
    );
    assert_eq!(out, "9 0\n", "the trailing 0 is the live-object count");
}

// --- a shared function ------------------------------------------------------

/// **A `SharedFn` that captured a counted value leaked the capture.**
///
/// A `SharedFn` is its closure at run time, but releasing one looked up the
/// drop routine by the wrapper's name, found a type with no fields, and freed
/// the closure without releasing what it captured: one `String` per wrapper.
#[test]
fn a_shared_function_releases_what_it_captured() {
    let out = run(
        "shared_fn_capture",
        r#"module main;
import std::core::{SharedFn, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

fn work() -> Int {
  let s = "cap${1}";
  let f = SharedFn::of(fn x => x + String::byte_length(s));
  let a = SharedFn::call(f, 1);
  let b = SharedFn::call(f, 2);
  a + b + String::byte_length(s)
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  let t = work();
  let live = khora_live_count();
  print("${t} ${live}")
} }
"#,
    );
    assert_eq!(out, "15 0\n", "the trailing 0 is the live-object count");
}

/// A record inside a record: the walk that counts the outer one has to reach
/// the pointers of the inner one.
#[test]
fn a_nested_record_read_out_of_a_cell_is_the_readers_own() {
    let out = run(
        "shared_record_nested",
        r#"module main;
import std::core::{List, Shared, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

type Rec = { name: String, tags: List<String> };
type Outer = { id: Int, inner: Rec, label: String };

fn read(r: Rec) -> Int { String::byte_length(r.name) + List::length(r.tags) }

fn work() -> Int {
  let cell = Shared::of({ id: 1, inner: { name: "n${1}", tags: List::Cons("t", List::Nil) }, label: "l${1}" });
  let o = Shared::get(cell);
  let p = Shared::get(cell);
  read(o.inner) + String::byte_length(p.label) + read(Shared::get(cell).inner)
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  let t = work();
  let live = khora_live_count();
  print("${t} ${live}")
} }
"#,
    );
    assert_eq!(out, "8 0\n", "the trailing 0 is the live-object count");
}

/// An enum held inline, whose payload is counted only on the case that
/// carries one: a user type with a `String` and a `List`, and `Option<String>`.
#[test]
fn an_inline_enum_read_out_of_a_cell_is_the_readers_own() {
    let out = run(
        "shared_enum_inline",
        r#"module main;
import std::core::{List, Option, Shared, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

type Named = | Called(n: String, t: List<String>) | Blank;

fn nsize(b: Named) -> Int {
  match b { Named::Called(n, t) => String::byte_length(n) + List::length(t), Named::Blank => 0 }
}
fn osize(o: Option<String>) -> Int {
  match o { Option::Some(s) => String::byte_length(s), Option::None => 0 }
}

fn work() -> Int {
  let cell = Shared::of(Named::Called("n${1}", List::Cons("x", List::Nil)));
  let a = nsize(Shared::get(cell));
  let b = nsize(Shared::get(cell));
  let o = Shared::of(Option::Some("s${1}"));
  let c = osize(Shared::get(o));
  let d = osize(Shared::get(o));
  a + b + c + d
}

pub fn main() -> () { with { foreign: Foreign::real() } {
  let t = work();
  let live = khora_live_count();
  print("${t} ${live}")
} }
"#,
    );
    assert_eq!(out, "10 0\n", "the trailing 0 is the live-object count");
}

/// **A method call reaches an intrinsic, the same as the namespaced call.**
///
/// `Shared::get(cell)` worked and `cell.get()` did not: only the namespaced
/// spelling looked for a backend implementation, so the method spelling
/// resolved to a declaration with no body and failed at code generation --
/// telling the caller to give a `std` function a body they do not own.
///
/// The part that made it bad is that `khora check` passed. The checker
/// resolves both spellings to the same method, so the fast loop -- and the LSP
/// that shares it -- was green while the build was red, which is the one thing
/// a toolchain must not do.
///
/// Found by somebody meeting the language for the first time, on their fourth
/// program.
#[test]
fn a_method_call_reaches_the_same_intrinsic_the_path_call_does() {
    let out = run(
        "shared_method_syntax",
        "module main;
import std::core::{Array, Channel, Region, Shared, print};

// A row on `main` only so the channel stanza below can carry the `!` that
// `Channel::send` now wants. Nothing here raises.
pub type Stop = | Never;

pub fn main() -> () raises Stop {
  let cell = Shared::of(1);
  Shared::set(cell, 7);
  print(Int::to_string(Shared::get(cell)) + \" \" + Int::to_string(cell.get()));

  // The same for every other type whose methods the backend fills in.
  let text = \"khora\";
  print(Int::to_string(String::byte_length(text)) + \" \" + Int::to_string(text.byte_length()));
  print(String::slice(text, 0, 2) + \" \" + text.slice(0, 2));

  let room: Array<Int> = Array::new(3, 0);
  Array::set(room, 1, 9);
  print(Int::to_string(Array::length(room)) + \" \" + Int::to_string(room.length()));
  print(Int::to_string(Array::get(room, 1)) + \" \" + Int::to_string(room.get(1)));

  let line: Channel<Int> = Channel::bounded(2);
  Channel::send(line, 4)!;
  print(Int::to_string(Channel::depth(line)) + \" \" + Int::to_string(line.depth()));
  Channel::close(line);
}
",
    );

    assert_eq!(out, "7 7\n5 5\nkh kh\n3 3\n9 9\n1 1\n");
}

// --- a blocking change function, canceled ----------------------------------

/// The program: a fiber whose change function waits on a channel nobody sends
/// on, canceled from outside.
const BLOCKED_CHANGE: &str = "module main;
import std::core::{print, Fiber, Shared, Channel, Option};
import std::clock::{Clock};

pub type Stop = | Stop;

fn stuck(cell: Shared<Int>, ch: Channel<Int>, inside: Channel<Int>) -> Int raises Stop {
  Shared::update(cell, fn x => {
    Channel::send(inside, 1);
    let got = Channel::receive(ch);
    match got { Option::Some(v) => x + v, Option::None => x + 100 }
  })
}

pub fn main() -> Int raises Stop {
  with { clock: Clock::real() } {
    let cell = Shared::of(0);
    let ch: Channel<Int> = Channel::bounded(1);
    let inside: Channel<Int> = Channel::bounded(1);
    let child = Fiber::spawn(fn () => stuck(cell, ch, inside)!);
    let _ = Channel::receive(inside);
    Fiber::cancel(child);
    Fiber::wait(child)! catch { _ => () };
    print(\"stopped; cell=${Shared::get(cell)}\");
    0
  }
}
";

/// Compiles [`BLOCKED_CHANGE`] once and runs it on `backend` with a deadline,
/// killing it if it has not finished.
fn blocked_change_on(backend: &str) -> (Option<i32>, String) {
    watched("shared_blocked_change", BLOCKED_CHANGE, backend)
        .unwrap_or_else(|| {
            panic!(
                "`{backend}`: the canceled fiber never left its change function; \
                 the cell's lock is held for ever"
            )
        })
}

/// Compiles `source` once per `name` and runs it on `backend`, killing it
/// after 20 s. `None` when it had to be killed.
fn watched(name: &str, source: &str, backend: &str) -> Option<(Option<i32>, String)> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    static BUILT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    {
        let mut built = BUILT.lock().unwrap_or_else(|e| e.into_inner());
        if !built.iter().any(|b| b == name) {
            let _ = std::fs::remove_file(&exe);
            let db = KhoraDatabase::new();
            let root = SourceRoot::new(&db, sources(&db, &dir, source));
            if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
                let messages: Vec<String> = errors.into_iter().map(|e| e.message).collect();
                panic!("compiling failed:\n  {}", messages.join("\n  "));
            }
            built.push(name.to_string());
        }
    }
    let mut child = Command::new(&exe)
        .env("KHORA_FIBERS", backend)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the program should run");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().expect("waiting") {
            let mut out = String::new();
            std::io::Read::read_to_string(&mut child.stdout.take().expect("stdout"), &mut out)
                .expect("reading stdout");
            return Some((status.code(), out.replace("\r\n", "\n")));
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// **A change function blocked on a channel still gives way to a
/// cancellation**, on both backends.
///
/// `Channel::receive` inside a change function gives up when its fiber is
/// canceled, answers `None`, and the update finishes, so the lock is
/// released and the cell holds what the change function computed from that
/// `None`. Nothing inside a change function *stops*, so the fiber stops at its
/// first cancellation point after the update.
#[test]
fn a_canceled_fiber_blocked_inside_update_stops_on_both_backends() {
    for backend in ["threads", "scheduler"] {
        let (code, out) = blocked_change_on(backend);
        assert_eq!(code, Some(0), "`{backend}`: {out}");
        assert_eq!(out.trim(), "stopped; cell=100", "`{backend}`");
    }
}

/// The same change function, run by a finalizer: shielded cleanup.
const BLOCKED_CHANGE_IN_CLEANUP: &str = "module main;
import std::core::{print, Fiber, Shared, Channel, Option, Region};
import std::clock::{Clock};

fn stuck(cell: Shared<Int>, ch: Channel<Int>, ready: Channel<Int>) -> Int {
  let region = Region::open();
  Region::defer(region, fn () => {
    let _ = Shared::update(cell, fn x => {
      let got = Channel::receive(ch);
      match got { Option::Some(v) => x + v, Option::None => x + 100 }
    });
  });
  Channel::send(ready, 1);
  let mut n = 0;
  loop { n = n + 1; }
}

pub fn main() -> Int {
  with { clock: Clock::real() } {
    let cell = Shared::of(0);
    let ch: Channel<Int> = Channel::bounded(1);
    let ready: Channel<Int> = Channel::bounded(1);
    let child = Fiber::spawn(fn () => stuck(cell, ch, ready));
    let _ = Channel::receive(ready);
    Fiber::cancel(child);
    Fiber::wait(child);
    print(\"stopped; cell=${Shared::get(cell)}\");
    0
  }
}
";

/// **A change function run by cleanup still gives up a blocked wait.**
///
/// Cleanup is shielded, so a `receive` in a finalizer ordinarily goes on
/// waiting after a cancel. Inside a change function it must not: the fiber
/// holds the cell's lock, and a wait that never ends holds it for ever. So a
/// canceled fiber inside a change function gives up the wait whether or not
/// it is shielded, and the finalizer finishes with the "gave up" answer.
#[test]
fn a_change_function_in_cleanup_gives_up_its_wait_on_both_backends() {
    for backend in ["threads", "scheduler"] {
        let Some((code, out)) =
            watched("shared_blocked_change_in_cleanup", BLOCKED_CHANGE_IN_CLEANUP, backend)
        else {
            panic!("`{backend}`: a shielded change function waited for ever holding the lock");
        };
        assert_eq!(code, Some(0), "`{backend}`: {out}");
        assert_eq!(out.trim(), "stopped; cell=100", "`{backend}`");
    }
}
