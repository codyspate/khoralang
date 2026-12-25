#![cfg(feature = "llvm")]

//! Capabilities, end to end.
//!
//! `docs/design/effect-runtime.md` §2 decides what these compile to: an effect
//! is a record of closures, a `with` clause is extra parameters, and installing
//! a handler is a block of `let`s. Nothing here needs a handler stack, a
//! dynamic lookup, or a stack map — which is the whole point of the decision,
//! and what these tests are really pinning.

use crate::harness;

use std::path::PathBuf;
use std::process::Command;

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

struct Ran {
    stdout: String,
    /// Kept because a program that failed is supposed to say so here, and for
    /// a long time it said nothing at all.
    stderr: String,
    code: Option<i32>,
}

/// Compiles `source` expecting it to be refused, and hands back the messages.
fn refused(name: &str, source: &str) -> Vec<String> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, dir.join("main.kh"), source.to_string());
    let root = SourceRoot::new(&db, vec![file]);

    // The parser first, then the backend — the order the CLI uses, because a
    // file that did not parse has no tree worth compiling. `compile` alone
    // never sees a syntax error, so a test that only called it would report
    // "should have been refused" about source the compiler does refuse.
    let parse = khora_db::parse(&db, file);
    if !parse.errors().is_empty() {
        return parse.errors().iter().map(|e| e.message.clone()).collect();
    }

    match khora_codegen_llvm::compile(&db, root, &exe) {
        Ok(()) => panic!("`{name}` should have been refused:

{source}"),
        Err(errors) => errors.into_iter().map(|e| e.message).collect(),
    }
}

fn run(name: &str, source: &str) -> Ran {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, dir.join("main.kh"), source.to_string());
    let root = SourceRoot::new(&db, vec![file]);

    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        panic!("compiling `{name}` failed:\n  {}\n\n{source}", messages.join("\n  "));
    }

    let output = Command::new(&exe).output().expect("the program should run");
    Ran {
        stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        stderr: String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n"),
        code: output.status.code(),
    }
}

const LEDGER: &str = "module t;
fn print(value: Int);
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub effect Ledger { balance: (Int) -> Int, }

pub fn report(id: Int) -> Int with { ledger: Ledger } { ledger.balance(id) }
";

/// The whole shape: a function that requires a capability and never says how it
/// is provided, and a caller that provides one.
#[test]
fn a_capability_is_supplied_by_the_caller() {
    let ran = run(
        "capability",
        &format!(
            "{LEDGER}
fn main() -> Int {{
  let live = handler for Ledger {{ balance: fn id => id * 10 }};
  with {{ ledger: live }} {{ print(report(4)); }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// **A `row` names a set of capabilities and is spliced where it is written.**
///
/// The declaration is the only new thing: everything after it -- the evidence
/// parameter, the handler, the `with` block -- is what a longhand clause
/// compiles to, because `with Deps` *is* `with { ledger: Ledger, ticks: Ticks }`
/// by the time anything downstream sees it. Running it is the check that the
/// splice reaches code generation and not merely the checker.
#[test]
fn a_row_names_a_set_of_capabilities() {
    let ran = run(
        "row_capabilities",
        &format!(
            "{LEDGER}
pub effect Ticks {{ now: () -> Int }}

pub row Deps = {{ ledger: Ledger, ticks: Ticks }};

fn audited(id: Int) -> Int with Deps {{ ledger.balance(id) + ticks.now() }}

fn main() -> Int {{
  let live = handler for Ledger {{ balance: fn id => id * 10 }};
  let clock = handler for Ticks {{ now: fn () => 2 }};
  with {{ ledger: live, ticks: clock }} {{ print(audited(4)); }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "42\n");
    assert_eq!(ran.code, Some(0));
}

/// A `row` merged into another hands its capabilities to a call, to a
/// function value and through a trait. The callee takes them in the order of
/// their labels, so one spliced at another place would be handed to the wrong
/// parameter.
#[test]
fn a_row_merged_into_a_row_reaches_the_callee() {
    let ran = run(
        "row_merged",
        &format!(
            "{LEDGER}
pub effect Ticks {{ now: () -> Int }}
pub effect Audit {{ note: (Int) -> Int }}

row Deps = {{ ledger: Ledger, ticks: Ticks }};

fn audited(id: Int) -> Int with {{ Deps | audit: Audit }} {{ audit.note(ledger.balance(id) + ticks.now()) }}
fn later(k: (Int) -> Int with {{ audit: Audit | Deps }}) -> Int with {{ Deps | audit: Audit }} {{ k(5) }}

trait Settle {{ fn settle(self) -> Int with {{ Deps | audit: Audit }}; }}
impl Settle for Int {{ fn settle(self) -> Int with {{ audit: Audit, ledger: Ledger }} {{ audit.note(ledger.balance(self)) }} }}
fn through<T: Settle>(t: T) -> Int with {{ Deps | audit: Audit }} {{ t.settle() }}

fn main() -> Int {{
  let live = handler for Ledger {{ balance: fn id => id * 10 }};
  let clock = handler for Ticks {{ now: fn () => 2 }};
  let loud = handler for Audit {{ note: fn n => n + 100 }};
  with {{ ledger: live, ticks: clock, audit: loud }} {{ print(audited(4)); print(later(audited)); print(through(6)); }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "142\n152\n160\n");
    assert_eq!(ran.code, Some(0));
}

/// **An impl may raise less than its trait declares, and a caller through the
/// trait still expects a failure.** The two have different return types in
/// the generated code, a value and a tagged one, so the call has to be made
/// at the impl's and answered at the trait's.
#[test]
fn an_impl_that_raises_less_is_called_through_its_trait() {
    let ran = run(
        "raises_less",
        &format!(
            "{LEDGER}
type Bad = | Bad;
type Worse = | Worse;
trait Load {{ fn load(self) -> Int raises Bad + Worse; }}
impl Load for Int {{ fn load(self) -> Int {{ self }} }}
impl Load for Bool {{ fn load(self) -> Int raises Worse {{ raise Worse::Worse }} }}
fn through<T: Load>(t: T) -> Int raises Bad + Worse {{ t.load()! }}

fn main() -> Int {{
  print(through(7)! catch {{ Bad::Bad => 1, Worse::Worse => 2 }});
  print(through(true)! catch {{ Bad::Bad => 1, Worse::Worse => 2 }});
  print(3.load()! catch {{ _ => 4 }});
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "7\n2\n3\n");
    assert_eq!(ran.code, Some(0));
}

/// **An impl's parameter may be in the trait's argument and nowhere else.**
/// The receiver says nothing of it, and it was left unsolved: every such call
/// passed `check`, and the build stopped inside the compiler.
#[test]
fn an_impls_parameter_is_read_from_the_traits_argument() {
    let ran = run(
        "trait_argument",
        "module app;
fn print(value: Int);
type Desk = { n: Int };
type Some2<A> = { v: A };
trait Back<A> { fn back(self, a: A) -> A; fn twice(self, a: A) -> A { self.back(self.back(a)) } }
impl<A> Back<A> for Desk { fn back(self, a: A) -> A { a } }
impl<A> Back<Some2<A>> for Int { fn back(self, a: Some2<A>) -> Some2<A> { { v: a.v } } }
fn through<T: Back<Int>>(t: T) -> Int { t.back(3) }

fn main() -> Int {
  let d: Desk = { n: 1 };
  print(d.back(1));
  print(if d.back(true) { 2 } else { 0 });
  print(through(d));
  print(d.twice(4));
  let some: Some2<Int> = { v: 5 };
  print(7.back(some).v);
  0
}
",
    );
    assert_eq!(ran.stdout, "1\n2\n3\n4\n5\n");
    assert_eq!(ran.code, Some(0));
}

/// **A trait may leave its row to its implementations**, and the handler
/// reaches the impl through it.
///
/// `with Self::Effects` is an associated item in row position, resolved per
/// impl the way `Self::Item` is. One trait then covers both a pure iterator and
/// an effectful stream, where Rust needs `Iterator` and `Stream` and Effect
/// needs `Iterable` and `Stream`.
///
/// Running it is the assertion that matters. The earlier reading -- a
/// capability *named* `Self::Effects`, which nothing could supply -- also
/// type-checked a bare declaration, and only asking for a handler exposed it.
#[test]
fn a_trait_leaves_its_row_to_its_implementations() {
    let ran = run(
        "assoc_effect_row",
        &format!(
            "{LEDGER}
pub trait Source {{
  type Item;
  type Effects;
  fn read(self) -> Self::Item with Self::Effects;
}}

pub type Account = {{ id: Int }};

impl Source for Account {{
  type Item = Int;
  type Effects = {{ ledger: Ledger }};
  fn read(self) -> Int with {{ ledger: Ledger }} {{ ledger.balance(self.id) }}
}}

fn main() -> Int {{
  let live = handler for Ledger {{ balance: fn id => id * 10 }};
  with {{ ledger: live }} {{ print(Source::read({{ id: 4 }})); }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// A function that requires a capability passes it on without naming it at the
/// call — that is the point of evidence being a parameter rather than a lookup.
#[test]
fn a_capability_passes_through_an_intermediate() {
    let ran = run(
        "capability_through",
        &format!(
            "{LEDGER}
pub fn twice(id: Int) -> Int with {{ ledger: Ledger }} {{ report(id) + report(id) }}

fn main() -> Int {{
  let live = handler for Ledger {{ balance: fn id => id * 10 }};
  with {{ ledger: live }} {{ print(twice(1)); }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "20\n");
    assert_eq!(ran.code, Some(0));
}

/// Two regions, two handlers, and the same function serving both. The bug this
/// pins: the two blocks bind the same label, and resolving it by name after
/// lowering picks whichever was declared last for *both* call sites.
#[test]
fn two_regions_get_the_handler_each_installed() {
    let ran = run(
        "capability_regions",
        &format!(
            "{LEDGER}
fn main() -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{
    print(report(4));
  }}
  with {{ ledger: handler for Ledger {{ balance: fn id => 0 }} }} {{
    print(report(4));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n0\n", "each region uses the handler it installed");
    assert_eq!(ran.code, Some(0));
}

/// A handler is a record of closures, so it captures like any closure does.
#[test]
fn a_handler_closes_over_its_environment() {
    let ran = run(
        "capability_capture",
        &format!(
            "{LEDGER}
fn main() -> Int {{
  let bonus = 100;
  with {{ ledger: handler for Ledger {{ balance: fn id => id + bonus }} }} {{
    print(report(5));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "105\n");
    assert_eq!(ran.code, Some(0));
}

/// An inner region shadows an outer one for the calls inside it, and the outer
/// one is back afterwards — installation is lexical, which is what makes it a
/// block of `let`s.
#[test]
fn an_inner_region_shadows_an_outer_one() {
    let ran = run(
        "capability_nested",
        &format!(
            "{LEDGER}
fn main() -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => 1 }} }} {{
    print(report(0));
    with {{ ledger: handler for Ledger {{ balance: fn id => 2 }} }} {{
      print(report(0));
    }}
    print(report(0));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n1\n");
    assert_eq!(ran.code, Some(0));
}

/// Everything a region owns is released when it ends: the handler record, the
/// closures in it, and whatever they captured.
#[test]
fn a_region_releases_its_handler() {
    let ran = run(
        "capability_leaks",
        &format!(
            "{LEDGER}
pub fn twice(id: Int) -> Int with {{ ledger: Ledger }} {{ report(id) + report(id) }}

fn run_it() -> Int {{
  let bonus = 100;
  with {{ ledger: handler for Ledger {{ balance: fn id => id + bonus }} }} {{
    twice(1)
  }}
}}

fn main() -> Int {{
  khora_print_int(run_it());
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "202\n0\n", "the trailing 0 is the live-object count");
    assert_eq!(ran.code, Some(0));
}

// --- failures --------------------------------------------------------------

const FALLIBLE: &str = "module t;
fn print(value: Int);
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub type DbError = | Timeout | Refused;
pub type Node = | Of(value: Int);

fn halve(n: Int) -> Int raises DbError {
  if n % 2 == 0 { n / 2 } else { raise DbError::Refused }
}
";

/// The ordinary path: a raise that never happens costs a branch.
#[test]
fn a_call_that_does_not_raise_returns_its_value() {
    let ran = run(
        "raises_ok",
        &format!(
            "{FALLIBLE}
fn twice(n: Int) -> Int raises DbError {{ halve(n)! + halve(n)! }}
fn main() -> Int raises DbError {{ print(twice(8)!); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "8\n");
    assert_eq!(ran.code, Some(0));
}

/// A raise leaves through every frame between it and the entry point, which
/// has nowhere to hand it — so an uncaught raise is a failing exit.
#[test]
fn a_raise_propagates_to_the_entry_point() {
    let ran = run(
        "raises_err",
        &format!(
            "{FALLIBLE}
fn twice(n: Int) -> Int raises DbError {{ halve(n)! + halve(n)! }}
fn main() -> Int raises DbError {{ print(twice(7)!); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "", "nothing after the raise runs");
    assert_eq!(ran.code, Some(1));
}

/// **And it says which error it was**, which it did not.
///
/// Exit 1 with both streams empty is the least useful thing a failure can do.
/// The first person to write `main() raises IoError` and run it on a missing
/// file got no output whatsoever, assumed their own `print` calls were broken,
/// and went looking in the wrong file -- while the error object sat there
/// holding the path.
///
/// The type's name rather than the value: the tag is a number generated code
/// assigned, so only generated code can turn it back into a name, and it is
/// available whether or not the error has a `Show`.
#[test]
fn an_uncaught_raise_names_the_error_on_the_way_out() {
    let ran = run(
        "raises_named",
        &format!(
            "{FALLIBLE}
fn main() -> Int raises DbError {{ print(halve(7)!); 0 }}
"
        ),
    );

    assert_eq!(ran.code, Some(1), "an uncaught raise is still a failing exit");
    assert_eq!(ran.stdout, "", "and still prints nothing to stdout");
    assert!(
        ran.stderr.contains("`DbError` reached the entry point"),
        "the failure must name the error type: {:?}",
        ran.stderr
    );
    // And say what to do about it, since the answer is not obvious to somebody
    // whose program has just ended without explanation.
    assert!(ran.stderr.contains("Catch it in `main`"), "{:?}", ran.stderr);
}

/// A program that does not fail says nothing extra, which is the half that
/// keeps the line above worth reading.
#[test]
fn a_program_that_succeeds_prints_nothing_to_stderr() {
    let ran = run(
        "raises_quiet",
        &format!(
            "{FALLIBLE}
fn main() -> Int raises DbError {{ print(halve(8)!); 0 }}
"
        ),
    );

    assert_eq!(ran.code, Some(0));
    assert_eq!(ran.stdout, "4\n");
    assert_eq!(ran.stderr, "", "a successful run has nothing to report");
}

/// **A `main` that asks for a capability is refused, rather than emitting a
/// module LLVM rejects.**
///
/// Nothing calls `main`, so a `with` clause on it names something no caller
/// exists to supply -- and the shim called it with no arguments anyway. The
/// result was
///
///     the generated module is not valid LLVM IR, which is a compiler bug:
///     "Incorrect number of arguments passed to called function!"
///
/// which is a true sentence about the wrong program: the compiler accusing
/// itself of a bug the author could fix in one line. The check for parameters
/// has been there from the start, and a capability is a parameter the
/// signature carries somewhere else.
#[test]
fn a_main_that_requires_a_capability_is_refused_with_a_sentence() {
    let found = refused(
        "main_requires",
        "module t;
fn print(value: Int);
extern fn khora_print_int(value: Int);

pub effect Ledger { record: Int -> () }

fn main() -> Int with { ledger: Ledger } { ledger.record(1); 0 }
",
    );

    assert!(
        found.iter().any(|m| m.contains("`main` requires `ledger`")),
        "the refusal must name the capability: {found:?}"
    );
    assert!(
        found.iter().any(|m| m.contains("installs its capabilities")),
        "and say what to do instead: {found:?}"
    );
    assert!(
        !found.iter().any(|m| m.contains("compiler bug")),
        "and must not accuse the compiler: {found:?}"
    );
}

/// Both paths from one program, so the branch is really a branch.
#[test]
fn the_tag_chooses_between_the_two_paths() {
    let ran = run(
        "raises_both",
        &format!(
            "{FALLIBLE}
fn attempt(n: Int) -> Int raises DbError {{
  if n < 0 {{ raise DbError::Timeout }}
  halve(n)!
}}
fn main() -> Int raises DbError {{
  print(attempt(10)!);
  print(attempt(20)!);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "5\n10\n");
    assert_eq!(ran.code, Some(0));
}

/// The whole of unwinding: the raising frame releases what it owns on the way
/// out. No tables, no personality routine — a raise is a return with a tag.
#[test]
fn a_raising_frame_releases_what_it_owns() {
    let ran = run(
        "raises_leaks",
        &format!(
            "{FALLIBLE}
/// Holds two boxed values, then raises past both.
fn holding(n: Int) -> Int raises DbError {{
  let node = Node::Of(n);
  let text = \"held\";
  if n == 0 {{ raise DbError::Refused }}
  n
}}

fn main() -> Int raises DbError {{
  khora_print_int(holding(3)!);
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "3\n0\n", "the ok path leaves nothing behind either");
    assert_eq!(ran.code, Some(0));
}

// --- catch -----------------------------------------------------------------

/// A `catch` that names the only error type takes the row to empty, so the
/// function needs no `raises` clause of its own.
#[test]
fn a_catch_handles_the_whole_row() {
    let ran = run(
        "catch_all",
        &format!(
            "{FALLIBLE}
fn safe(n: Int) -> Int {{
  halve(n)! catch {{
    DbError::Timeout => 0 - 1,
    DbError::Refused => 0 - 2,
  }}
}}
fn main() -> Int {{ print(safe(8)); print(safe(7)); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "4
-2
");
    assert_eq!(ran.code, Some(0));
}

const TWO_ERRORS: &str = "module t;
fn print(value: Int);
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub type DbError = | Timeout | Refused;
pub type ModelError = | RateLimited(ms: Int) | TooLong;

fn fetch(n: Int) -> Int raises DbError + ModelError {
  if n == 1 { raise DbError::Timeout }
  if n == 2 { raise ModelError::RateLimited(500) }
  if n == 3 { raise ModelError::TooLong }
  n
}
";

/// A `catch` arm may bind the failure instead of naming a constructor.
///
/// Four documentation pages said it could and the checker refused it, while
/// accepting `_` -- so `catch` had the arm that throws the failure away and
/// not the one that reads it. The cost is not cosmetic: folding a nine-variant
/// error into one answer meant nine identical arms, which is exactly the
/// boundary-translation recipe the Guide holds up.
///
/// A binding takes everything, like `_`, and is typed by the operand's row.
#[test]
fn a_catch_arm_may_bind_the_failure() {
    let ran = run(
        "catch_binding",
        &format!(
            "{FALLIBLE}
fn describe(n: Int) -> Int {{
  halve(n)! catch {{
    trouble => match trouble {{
      DbError::Timeout => 0 - 1,
      DbError::Refused => 0 - 2,
    }},
  }}
}}
fn main() -> Int {{
  print(describe(8));
  print(describe(7));
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "4\n-2\n");
    assert_eq!(ran.code, Some(0));
}

/// And the error it bound is released, rather than leaking because nothing
/// named it.
///
/// A `_` arm releases by id, since it has no handle. A binding owns the value
/// the way a `match` arm owns its scrutinee, so it takes the same route -- and
/// the count at the end is what says so. The payload is a `Node`, because an
/// error with nothing in it would leak nothing and prove nothing.
#[test]
fn a_bound_failure_is_released() {
    let ran = run(
        "catch_binding_released",
        &format!(
            "{FALLIBLE}
pub type Heavy = | Carrying(node: Node);

fn burden(n: Int) -> Int raises Heavy {{
  if n > 0 {{ raise Heavy::Carrying(Node::Of(n)) }} else {{ n }}
}}

fn weigh(n: Int) -> Int {{
  burden(n)! catch {{
    trouble => match trouble {{ Heavy::Carrying(node) => match node {{ Node::Of(v) => v }} }},
  }}
}}

fn main() -> Int {{
  print(weigh(5));
  print(weigh(0));
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "5\n0\n0\n", "the caught error was released");
    assert_eq!(ran.code, Some(0));
}

/// Half a row. `ModelError` is handled here and gone from the signature;
/// `DbError` is not named, so it leaves through the same `!` it always did.
#[test]
fn a_catch_handles_part_of_the_row() {
    let ran = run(
        "catch_partial",
        &format!(
            "{TWO_ERRORS}
fn attempt(n: Int) -> Int raises DbError {{
  fetch(n)! catch {{
    ModelError::RateLimited(ms) => ms,
    ModelError::TooLong => 0 - 1,
  }}
}}
fn main() -> Int raises DbError {{
  print(attempt(2)!);
  print(attempt(3)!);
  print(attempt(9)!);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "500
-1
9
");
    assert_eq!(ran.code, Some(0));
}

/// The unhandled half of the same row still leaves the function, and still
/// reaches the entry point as a failing exit.
#[test]
fn an_unnamed_error_type_passes_through_a_catch() {
    let ran = run(
        "catch_passthrough",
        &format!(
            "{TWO_ERRORS}
fn attempt(n: Int) -> Int raises DbError {{
  fetch(n)! catch {{
    ModelError::RateLimited(ms) => ms,
    ModelError::TooLong => 0 - 1,
  }}
}}
fn main() -> Int raises DbError {{ print(attempt(1)!); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "", "the `DbError` was not diverted into the arms");
    assert_eq!(ran.code, Some(1));
}

/// An arm reads the error's payload, so the error object has to survive until
/// the arm is done with it — and be released afterwards, since the raising
/// frame moved it here and nobody else will.
#[test]
fn a_caught_error_is_released_after_its_arm() {
    let ran = run(
        "catch_leaks",
        &format!(
            "{TWO_ERRORS}
fn attempt(n: Int) -> Int raises DbError {{
  fetch(n)! catch {{
    ModelError::RateLimited(ms) => ms,
    ModelError::TooLong => 0 - 1,
  }}
}}
fn main() -> Int raises DbError {{
  khora_print_int(attempt(2)!);
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "500
0
", "the trailing 0 is the live-object count");
    assert_eq!(ran.code, Some(0));
}

/// Two `catch`es, one inside the other. What the inner one does not name goes
/// to the outer one rather than out of the function.
#[test]
fn an_outer_catch_takes_what_the_inner_one_left() {
    let ran = run(
        "catch_nested",
        &format!(
            "{TWO_ERRORS}
fn attempt(n: Int) -> Int {{
  (fetch(n)! catch {{
    ModelError::RateLimited(ms) => ms,
    ModelError::TooLong => 0 - 1,
  }}) catch {{
    DbError::Timeout => 0 - 100,
    DbError::Refused => 0 - 200,
  }}
}}
fn main() -> Int {{
  print(attempt(1));
  print(attempt(2));
  print(attempt(9));
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "-100
500
9
");
    assert_eq!(ran.code, Some(0));
}

/// A `raise` written directly inside a `catch`'s operand is caught by it, the
/// same as one that arrived through a `!`. There is no third mechanism.
#[test]
fn a_catch_takes_a_raise_from_its_own_operand() {
    let ran = run(
        "catch_direct",
        &format!(
            "{TWO_ERRORS}
fn attempt(n: Int) -> Int {{
  (if n < 0 {{ raise DbError::Refused }} else {{ n }}) catch {{
    DbError::Timeout => 0 - 1,
    DbError::Refused => 0 - 2,
  }}
}}
fn main() -> Int {{ print(attempt(5)); print(attempt(0 - 5)); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "5
-2
");
    assert_eq!(ran.code, Some(0));
}

/// The same `catch`, in the shapes the one above does not reach: a frame
/// with a boxed answer, a `_` arm, and a `catch` inside a `catch`. None of
/// these functions has a loop, a call or a `raises` row, so none carries a
/// cancellation tag and none has anywhere to hand a tag on.
///
/// **What this pins: such a `catch` compiles, and its fall-through is never
/// taken.** Its fall-through once led to a path that, for a cancellation,
/// handed back a zero nobody computed -- or, for a boxed answer, ended the
/// process. No cancellation can exist in a frame with no cancellation point,
/// so the compiler seals that path, and refuses to build a frame that would
/// need it.
#[test]
fn a_catch_in_a_frame_with_no_cancellation_point_needs_no_way_out() {
    let ran = run(
        "catch_direct_pruned",
        &format!(
            "{TWO_ERRORS}
pub type Label = | Fine(n: Int) | Refused(n: Int);
fn label(n: Int) -> Label {{
  (if n < 0 {{ raise DbError::Refused }} else {{ Label::Fine(n) }}) catch {{
    _ => Label::Refused(0 - 7),
  }}
}}
fn nested(n: Int) -> Int {{
  ((if n < 0 {{ raise DbError::Timeout }} else {{ if n == 0 {{ raise ModelError::TooLong }} else {{ n }} }}) catch {{
    DbError::Timeout => 0 - 1,
    DbError::Refused => 0 - 3,
  }}) catch {{
    ModelError::RateLimited(ms) => ms,
    ModelError::TooLong => 0 - 2,
  }}
}}
fn show(l: Label) -> Int {{ match l {{ Label::Fine(n) => n, Label::Refused(n) => n }} }}
fn main() -> Int {{
  print(show(label(1)));
  print(show(label(0 - 1)));
  print(nested(4));
  print(nested(0 - 4));
  print(nested(0));
  0
}}
"
        ),
    );
    assert_eq!(ran.stderr, "");
    assert_eq!(ran.stdout, "1\n-7\n4\n-1\n-2\n");
    assert_eq!(ran.code, Some(0));
}

// --- composition -----------------------------------------------------------

const LAYERED: &str = "module t;
fn print(value: Int);
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub effect Config { rate: () -> Int, }
pub effect Ledger { balance: (Int) -> Int, }
pub effect Audit { note: (Int) -> Int, }

pub fn report(id: Int) -> Int with { ledger: Ledger } { ledger.balance(id) }
";

/// A service built on another service. `live_ledger` needs `Config` to be
/// built, and what it returns needs nothing — which is the whole of
/// `Layer<RIn, ROut>` without a wrapper type: the handler is a value, so a
/// function that makes one is a function.
#[test]
fn a_handler_can_be_built_from_another_capability() {
    let ran = run(
        "layer",
        &format!(
            "{LAYERED}
pub fn live_ledger() -> Ledger with {{ config: Config }} {{
  let rate = config.rate();
  handler for Ledger {{ balance: fn id => id * rate }}
}}

fn main() -> Int {{
  with {{ config: handler for Config {{ rate: fn () => 10 }} }} {{
    with {{ ledger: live_ledger() }} {{ print(report(4)); }}
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// Several capabilities installed by one `with`, which is what Effect calls
/// merging layers. Nothing special: a row with two labels.
#[test]
fn one_region_installs_several_capabilities() {
    let ran = run(
        "layer_merge",
        &format!(
            "{LAYERED}
pub fn audited(id: Int) -> Int with {{ ledger: Ledger, audit: Audit }} {{
  audit.note(report(id))
}}

fn main() -> Int {{
  with {{
    ledger: handler for Ledger {{ balance: fn id => id * 10 }},
    audit: handler for Audit {{ note: fn n => n + 1 }},
  }} {{
    print(audited(4));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "41\n");
    assert_eq!(ran.code, Some(0));
}

/// A handler built from a capability is still just a value, so the region that
/// built it releases it and everything it captured.
#[test]
fn a_composed_handler_is_released_with_its_region() {
    let ran = run(
        "layer_leaks",
        &format!(
            "{LAYERED}
pub fn live_ledger() -> Ledger with {{ config: Config }} {{
  let rate = config.rate();
  handler for Ledger {{ balance: fn id => id * rate }}
}}

fn run_it() -> Int {{
  with {{ config: handler for Config {{ rate: fn () => 10 }} }} {{
    with {{ ledger: live_ledger() }} {{ report(4) }}
  }}
}}

fn main() -> Int {{
  khora_print_int(run_it());
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n0\n", "the trailing 0 is the live-object count");
    assert_eq!(ran.code, Some(0));
}

/// Building a service can fail. The `raises` of the builder is the region's,
/// not the served computation's.
#[test]
fn building_a_handler_can_raise() {
    let ran = run(
        "layer_raises",
        &format!(
            "{LAYERED}
pub type ConfigError = | Missing;

pub fn live_ledger() -> Ledger with {{ config: Config }} raises ConfigError {{
  let rate = config.rate();
  if rate == 0 {{ raise ConfigError::Missing }}
  handler for Ledger {{ balance: fn id => id * rate }}
}}

fn attempt(rate: Int) -> Int raises ConfigError {{
  with {{ config: handler for Config {{ rate: fn () => rate }} }} {{
    with {{ ledger: live_ledger()! }} {{ report(4) }}
  }}
}}

fn main() -> Int raises ConfigError {{ print(attempt(10)!); print(attempt(0)!); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n", "the second build raises before it can serve");
    assert_eq!(ran.code, Some(1));
}

// --- effectful function values ---------------------------------------------

/// A function that needs a capability, passed as a value and called somewhere
/// else. The requirement is part of its type, so it is supplied at the *call*
/// — the value itself carries nothing but a code pointer.
#[test]
fn a_function_value_can_need_a_capability() {
    let ran = run(
        "fnval_capability",
        &format!(
            "{LEDGER}
pub fn apply_to<'r>(f: (Int) -> Int with 'r, n: Int) -> Int with 'r {{ f(n) }}

fn main() -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{
    print(apply_to(report, 4));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// The same value called under two different handlers. This is what a
/// requirement traveling in the type buys over capturing it at the mention:
/// the function is mounted once and served differently.
#[test]
fn one_function_value_serves_two_handlers() {
    let ran = run(
        "fnval_two_handlers",
        &format!(
            "{LEDGER}
pub fn apply_to<'r>(f: (Int) -> Int with 'r, n: Int) -> Int with 'r {{ f(n) }}

pub fn twice_over<'r>(f: (Int) -> Int with 'r) -> Int with 'r {{
  apply_to(f, 1) + apply_to(f, 2)
}}

fn main() -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{
    print(twice_over(report));
  }}
  with {{ ledger: handler for Ledger {{ balance: fn id => id }} }} {{
    print(twice_over(report));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "30\n3\n");
    assert_eq!(ran.code, Some(0));
}

/// A fallible function as a value. The tagged return is part of the closure's
/// convention too, so `!` on a call through a value is the same branch it is
/// on a direct call.
#[test]
fn a_function_value_can_raise() {
    let ran = run(
        "fnval_raises",
        &format!(
            "{FALLIBLE}
pub fn apply_to<'e>(f: (Int) -> Int raises 'e, n: Int) -> Int raises 'e {{ f(n)! }}

fn main() -> Int raises DbError {{
  print(apply_to(halve, 8)!);
  print(apply_to(halve, 7)!);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "4\n", "the second call raises before it can print");
    assert_eq!(ran.code, Some(1));
}

/// Both at once, which is the shape `Router::post` mounts: a handler that
/// needs services and can fail.
#[test]
fn a_function_value_can_need_a_capability_and_raise() {
    let ran = run(
        "fnval_both",
        "module t;
fn print(value: Int);
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub type DbError = | Timeout | Refused;
pub effect Ledger { balance: (Int) -> Int, }

pub fn report(id: Int) -> Int with { ledger: Ledger } raises DbError {
  if id < 0 { raise DbError::Refused }
  ledger.balance(id)
}

pub fn apply_to<'r, 'e>(f: (Int) -> Int with 'r raises 'e, n: Int) -> Int
  with 'r
  raises 'e
{ f(n)! }

fn main() -> Int raises DbError {
  with { ledger: handler for Ledger { balance: fn id => id * 10 } } {
    print(apply_to(report, 4)!);
  }
  0
}
",
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// Nothing leaks along the way: the handler, the closure object and whatever
/// the evidence held are all released.
#[test]
fn an_effectful_function_value_leaves_nothing_behind() {
    let ran = run(
        "fnval_leaks",
        &format!(
            "{LEDGER}
pub fn apply_to<'r>(f: (Int) -> Int with 'r, n: Int) -> Int with 'r {{ f(n) }}

fn run_it() -> Int {{
  let bonus = 100;
  with {{ ledger: handler for Ledger {{ balance: fn id => id + bonus }} }} {{
    apply_to(report, 1)
  }}
}}

fn main() -> Int {{
  khora_print_int(run_it());
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "101\n0\n", "the trailing 0 is the live-object count");
    assert_eq!(ran.code, Some(0));
}

// --- capabilities inside a closure -----------------------------------------

/// A `with` block lowers to a block of `let`s, so a capability is an ordinary
/// binding and a closure that uses one captures it — the same as any other
/// name it reads. Except that this one is never written down: `report(n)`
/// needs `ledger` without saying so, and the capture scan watches names.
///
/// It compiled and segfaulted before the checker's answer was published to the
/// scan.
#[test]
fn a_closure_captures_a_capability_it_uses_without_naming() {
    let ran = run(
        "closure_capability",
        &format!(
            "{LEDGER}
pub fn apply(f: (Int) -> Int, n: Int) -> Int {{ f(n) }}

fn main() -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{
    print(apply(fn n => report(n), 4));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// And it is still the handler that was installed where the closure was
/// *written*, not one installed where it is called. A capability is captured
/// lexically because it is a binding, and a binding does not change meaning by
/// being read somewhere else.
#[test]
fn a_captured_capability_is_the_one_in_scope_where_the_closure_was_written() {
    let ran = run(
        "closure_capability_lexical",
        &format!(
            "{LEDGER}
pub fn apply(f: (Int) -> Int, n: Int) -> Int {{ f(n) }}

fn make() -> (Int) -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{
    fn n => report(n)
  }}
}}

fn main() -> Int {{
  let f = make();
  with {{ ledger: handler for Ledger {{ balance: fn id => 0 }} }} {{
    print(apply(f, 4));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n", "the closure kept the handler it was made with");
    assert_eq!(ran.code, Some(0));
}

/// A closure inside a closure reads the binding out of the outer one's frame,
/// so the outer one has to have captured it too.
#[test]
fn a_nested_closure_captures_through_the_one_around_it() {
    let ran = run(
        "closure_capability_nested",
        &format!(
            "{LEDGER}
pub fn apply(f: (Int) -> Int, n: Int) -> Int {{ f(n) }}

fn main() -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{
    print(apply(fn n => apply(fn m => report(m), n), 4));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// Nothing leaks: the closure holds a reference to the handler and gives it
/// back.
#[test]
fn a_closure_holding_a_capability_leaves_nothing_behind() {
    let ran = run(
        "closure_capability_leaks",
        &format!(
            "{LEDGER}
pub fn apply(f: (Int) -> Int, n: Int) -> Int {{ f(n) }}

fn run_it() -> Int {{
  let bonus = 100;
  with {{ ledger: handler for Ledger {{ balance: fn id => id + bonus }} }} {{
    apply(fn n => report(n), 1)
  }}
}}

fn main() -> Int {{
  khora_print_int(run_it());
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "101\n0\n", "the trailing 0 is the live-object count");
    assert_eq!(ran.code, Some(0));
}

// --- a closure that can fail -----------------------------------------------

/// A closure cannot charge its failures to whoever wrote it — by the time it
/// is called that function has returned — so the error row is part of its
/// type, and the lifted function returns the tagged pair like any other
/// fallible one.
#[test]
fn a_closure_can_raise() {
    let ran = run(
        "closure_raises",
        &format!(
            "{FALLIBLE}
pub fn apply<'e>(f: (Int) -> Int raises 'e, n: Int) -> Int raises 'e {{ f(n)! }}

fn main() -> Int raises DbError {{
  print(apply(fn n => halve(n)!, 8)!);
  print(apply(fn n => halve(n)!, 7)!);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "4\n", "the second call raises before it can print");
    assert_eq!(ran.code, Some(1));
}

/// The row is inferred, not declared, so a closure that cannot fail is not
/// charged for the possibility.
#[test]
fn a_closure_that_cannot_fail_has_an_empty_row() {
    let ran = run(
        "closure_infallible",
        &format!(
            "{FALLIBLE}
pub fn apply(f: (Int) -> Int, n: Int) -> Int {{ f(n) }}

fn main() -> Int {{ print(apply(fn n => n * 2, 21)); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "42\n");
    assert_eq!(ran.code, Some(0));
}

/// A `raise` written straight into a closure counts the same as one that
/// arrived through a `!`.
#[test]
fn a_closure_can_raise_directly() {
    let ran = run(
        "closure_raise_direct",
        &format!(
            "{FALLIBLE}
pub fn apply<'e>(f: (Int) -> Int raises 'e, n: Int) -> Int raises 'e {{ f(n)! }}

fn main() -> Int raises DbError {{
  print(apply(fn n => if n < 0 {{ raise DbError::Timeout }} else {{ n }}, 5)!);
  print(apply(fn n => if n < 0 {{ raise DbError::Timeout }} else {{ n }}, 0 - 5)!);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "5\n");
    assert_eq!(ran.code, Some(1));
}

/// A raising closure releases what its frame owns on the way out, the same as
/// any other frame does.
#[test]
fn a_raising_closure_leaves_nothing_behind() {
    let ran = run(
        "closure_raises_leaks",
        &format!(
            "{FALLIBLE}
pub fn apply<'e>(f: (Int) -> Int raises 'e, n: Int) -> Int raises 'e {{ f(n)! }}

fn attempt(n: Int) -> Int raises DbError {{
  apply(fn m => {{ let text = \"held\"; halve(m)! }}, n)!
}}

fn main() -> Int {{
  let value = attempt(7)! catch {{ DbError::Timeout => 0 - 1, DbError::Refused => 0 - 2 }};
  khora_print_int(value);
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "-2\n0\n", "the trailing 0 is the live-object count");
    assert_eq!(ran.code, Some(0));
}

// --- a `let` at module level ------------------------------------------------

const CONST: &str = "module t;
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub effect Ledger { balance: (Int) -> Int, }

pub fn report(id: Int) -> Int with { ledger: Ledger } { ledger.balance(id) }
";

/// A `let` at module level is a **constant**: a named expression, lowered
/// wherever it is mentioned.
///
/// It used to be a name with no type and no value at all. Nothing complained —
/// the reference to it typed as `Unknown`, which is compatible with everything
/// — and the first sign was the code generator saying it could not represent a
/// binding whose type nobody had worked out. Errata 40.
#[test]
fn a_module_level_const_is_a_constant() {
    let ran = run(
        "const_let",
        &format!(
            "{CONST}
const mock = handler for Ledger {{ balance: fn id => id * 10 }};

fn main() -> Int {{
  with {{ ledger: mock }} {{ khora_print_int(report(4)); }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// And a `context` may name one, which is what the whole thing was for: a
/// composed set of handlers written once and installed by name.
#[test]
fn a_context_can_name_a_constant() {
    let ran = run(
        "const_context",
        &format!(
            "{CONST}
const mock = handler for Ledger {{ balance: fn id => id * 10 }};

pub context Mock {{ ledger: mock, }}

fn main() -> Int {{
  with Mock {{ khora_print_int(report(4)); }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// A context that installs `ledger`, and an effect it does not install.
const PROD: &str = "pub effect Ticks { now: () -> Int, }
fn stamp() -> Int with { ticks: Ticks } { ticks.now() }
pub context Prod { ledger: handler for Ledger { balance: fn id => id * 10 }, }
";

/// **The block form of `with Ctx { .. } { body }` installs what is written,
/// as the postfix form does.** It installed the context's bindings and
/// dropped the written ones without a word: an override ran the context's
/// handler, and a label the context lacks was not installed at all. Both
/// forms make the context's bindings first and the written ones after, so a
/// written binding replaces the context's and an extra one is added.
#[test]
fn a_context_with_written_bindings_honors_them_in_either_form() {
    for (name, main, want) in [
        (
            "ctx_override_block",
            "with Prod { ledger: handler for Ledger { balance: fn id => id * 2 } } {\n    \
             khora_print_int(report(4));\n  }",
            "8\n",
        ),
        (
            "ctx_override_postfix",
            "khora_print_int(report(4) with Prod { ledger: handler for Ledger { balance: fn id => id * 2 } });",
            "8\n",
        ),
        (
            "ctx_addition_block",
            "with Prod { ticks: handler for Ticks { now: fn () => 5 } } {\n    \
             khora_print_int(report(4) + stamp());\n  }",
            "45\n",
        ),
        (
            "ctx_addition_postfix",
            "khora_print_int((report(4) + stamp()) with Prod { ticks: handler for Ticks { now: fn () => 5 } });",
            "45\n",
        ),
    ] {
        let ran = run(name, &format!("{CONST}{PROD}\nfn main() -> Int {{\n  {main}\n  0\n}}\n"));
        assert_eq!(ran.stdout, want, "{name}: {}", ran.stderr);
        assert_eq!(ran.code, Some(0), "{name}");
    }
}

/// And the order rule holds across the two: a context's binding that needs a
/// capability only the written row supplies is made before that row, so both
/// forms refuse it, with the same message.
#[test]
fn a_context_binding_needing_a_written_one_is_refused_in_either_form() {
    let logs = "pub effect Log { note: (Int) -> Int, }
fn make_log() -> Log with { ticks: Ticks } { let b = ticks.now(); handler for Log { note: fn x => x + b } }
fn use_log() -> Int with { log: Log } { log.note(1) }
pub context Logs { log: make_log(), }
const tk = handler for Ticks { now: fn () => 5 };
";
    for (name, main) in [
        ("ctx_later_block", "with Logs { ticks: tk } { khora_print_int(use_log()); }"),
        ("ctx_later_postfix", "khora_print_int(use_log() with Logs { ticks: tk });"),
    ] {
        let said = refused(name, &format!("{CONST}{PROD}{logs}\nfn main() -> Int {{\n  {main}\n  0\n}}\n"));
        assert!(
            said.iter().any(|m| m.starts_with("`log` needs `ticks`, which this `with` binds after it")
                && m.contains("`with { ticks: .., log: .. }`")),
            "{name}: {said:?}"
        );
    }
}

/// **A function value in a constant may need a capability; the `with` it is
/// called in supplies it.** `check` passed `with { ticks: tk } { LATER() }`
/// for `const LATER = fn () => now();` and the build refused it ("`now`
/// needs the capability `ticks`, which is not in scope"): the checker took
/// `ticks` as captured from the `with` around the mention, which the
/// constant, made outside it, cannot capture. It is the closure's own
/// requirement, handed over at the call, as for a closure written in a
/// function.
#[test]
fn a_function_value_in_a_constant_takes_its_capability_where_it_is_called() {
    let ran = run(
        "const_lambda_needs",
        &format!(
            "{CONST}{PROD}
fn now() -> Int with {{ ticks: Ticks }} {{ ticks.now() }}
const LATER = fn () => now();

fn main() -> Int {{
  with {{ ticks: handler for Ticks {{ now: fn () => 5 }} }} {{ khora_print_int(LATER()); }}
  with {{ ticks: handler for Ticks {{ now: fn () => 6 }} }} {{ khora_print_int(LATER()); }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "5\n6\n", "{}", ran.stderr);
    assert_eq!(ran.code, Some(0));
}

/// **Inlined, not shared.** Two mentions are two handlers, which is the right
/// answer for the thing this exists to name — and the reason there is no
/// initialization order to get wrong and nothing to release at exit.
#[test]
fn two_mentions_are_two_values() {
    let ran = run(
        "const_twice",
        &format!(
            "{CONST}
const mock = handler for Ledger {{ balance: fn id => id * 10 }};

fn main() -> Int {{
  with {{ ledger: mock }} {{ khora_print_int(report(1)); }}
  with {{ ledger: mock }} {{ khora_print_int(report(2)); }}
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "10\n20\n0\n", "two handlers, and both released");
    assert_eq!(ran.code, Some(0));
}

/// A constant may be built from an ordinary expression, not only a handler.
#[test]
fn a_constant_can_be_any_expression() {
    let ran = run(
        "const_value",
        &format!(
            "{CONST}
const answer = 6 * 7;
const greeting = \"kh\" + \"ora\";

impl String {{ fn byte_length(self) -> Int; }}

fn main() -> Int {{
  khora_print_int(answer);
  khora_print_int(String::byte_length(greeting));
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "42\n5\n");
    assert_eq!(ran.code, Some(0));
}

/// A constant defined in terms of itself would be a stack overflow while
/// inlining, and a stack overflow is not a diagnostic.
#[test]
fn a_constant_defined_in_terms_of_itself_is_refused() {
    let found = refused(
        "const_cycle",
        &format!(
            "{CONST}
const a = b;
const b = a;

fn main() -> Int {{ khora_print_int(a); 0 }}
"
        ),
    );
    assert!(
        found.iter().any(|m| m.contains("defined in terms of itself")),
        "expected the loop to be named, got {found:?}"
    );
}

/// A mutable global is shared state two fibers could reach, which is the one
/// thing `docs/design/memory.md` §5a does not let cross. A constant has no
/// such question to answer.
#[test]
fn a_mutable_global_is_refused() {
    let found = refused(
        "const_mut",
        &format!(
            "{CONST}
const mut counter = 0;

fn main() -> Int {{ khora_print_int(counter); 0 }}
"
        ),
    );
    assert!(
        found.iter().any(|m| m.contains("cannot be `mut`")),
        "expected the reason to be named, got {found:?}"
    );
}

/// A `let` where a `const` belongs is the mistake somebody carrying the habit
/// over from inside a function will make, so it gets its own sentence rather
/// than "expected a declaration".
#[test]
fn a_let_at_module_level_says_to_write_const() {
    let found = refused(
        "module_let",
        &format!(
            "{CONST}
let counter = 0;

fn main() -> Int {{ khora_print_int(counter); 0 }}
"
        ),
    );
    assert!(
        found.iter().any(|m| m.contains("is a `const`, not a `let`")),
        "expected the right word to be named, got {found:?}"
    );
}

/// **Three errors in one row, not two and a ghost.**
///
/// `A + B + C` parses as `(A + B) + C`, and the reader took the outer union's
/// direct operands — a nested union, and `C`. The nested one is not a shape it
/// answers for, so `A` and `B` collapsed into one entry labeled after
/// `Unknown` and the row carried `C` and a ghost. Loud rather than silent: the
/// caller was told the function does not raise `A`, which was true of the row
/// that got built and useless as a message.
///
/// Nothing in the corpus had a three-error row until `Router::listen_tls`
/// needed `'e + HttpError + TlsError`, which is the whole reason this went
/// unnoticed.
#[test]
fn a_raises_row_may_have_three_errors() {
    let ran = run(
        "three_errors",
        "module t;
extern fn khora_print_int(value: Int);

pub type A = | AA;
pub type B = | BB;
pub type C = | CC;

fn pick(n: Int) -> Int raises A + B + C {
  if n == 1 { raise A::AA }
  if n == 2 { raise B::BB }
  if n == 3 { raise C::CC }
  n
}

/// Each of the three is catchable by name, which is the property the row is
/// for and the one the bug removed.
fn label(n: Int) -> Int {
  pick(n)! catch {
    A::AA => 10,
    B::BB => 20,
    C::CC => 30,
  }
}

fn main() -> Int {
  khora_print_int(label(1));
  khora_print_int(label(2));
  khora_print_int(label(3));
  khora_print_int(label(4));
  0
}
",
    );
    assert_eq!(ran.stdout, "10
20
30
4
");
    assert_eq!(ran.code, Some(0));
}

// --- `==` on something with a shape -----------------------------------------

const EQ: &str = "module t;
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub trait Eq { fn eq(self, other: Self) -> Bool; }

pub type Color = | Red | Green | Blue(shade: Int);

impl Eq for Color {
  fn eq(self, other: Color) -> Bool {
    match self {
      Color::Red => match other {
        Color::Red => true,
        Color::Green => false,
        Color::Blue(s) => false,
      },
      Color::Green => match other {
        Color::Red => false,
        Color::Green => true,
        Color::Blue(s) => false,
      },
      Color::Blue(mine) => match other {
        Color::Red => false,
        Color::Green => false,
        Color::Blue(theirs) => mine == theirs,
      },
    }
  }
}
";

/// **`==` on a scalar is an instruction; on anything with a shape it is
/// `Eq::eq`.** One meaning for the operator, and the type gets to say what
/// equality means for it — in Khora, in a function a reader can go and look at.
#[test]
fn equality_on_an_adt_calls_its_eq_impl() {
    let ran = run(
        "eq_adt",
        &format!(
            "{EQ}
fn main() -> Int {{
  khora_print_int(if Color::Red == Color::Red {{ 1 }} else {{ 0 }});
  khora_print_int(if Color::Red == Color::Green {{ 1 }} else {{ 0 }});
  khora_print_int(if Color::Blue(3) == Color::Blue(3) {{ 1 }} else {{ 0 }});
  khora_print_int(if Color::Blue(3) == Color::Blue(4) {{ 1 }} else {{ 0 }});
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n0\n1\n0\n0\n", "and nothing left alive");
    assert_eq!(ran.code, Some(0));
}

/// `!=` is `==` negated. Asking a type for both would be asking it to be
/// consistent about something it cannot get wrong.
#[test]
fn inequality_is_equality_negated() {
    let ran = run(
        "ne_adt",
        &format!(
            "{EQ}
fn main() -> Int {{
  khora_print_int(if Color::Blue(3) != Color::Blue(4) {{ 1 }} else {{ 0 }});
  khora_print_int(if Color::Green != Color::Green {{ 1 }} else {{ 0 }});
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n0\n");
    assert_eq!(ran.code, Some(0));
}

/// A record has a shape too, and the same rule.
#[test]
fn equality_on_a_record_calls_its_eq_impl() {
    let ran = run(
        "eq_record",
        &format!(
            "{EQ}
pub type Point = {{ x: Int, y: Int }};

impl Eq for Point {{
  fn eq(self, other: Point) -> Bool {{ self.x == other.x }}
}}

fn main() -> Int {{
  // Bound first: a record literal at the start of an `if` condition reads as
  // the start of a block, which is a grammar wrinkle rather than anything to
  // do with equality.
  let here: Point = {{ x: 1, y: 2 }};
  let same_x: Point = {{ x: 1, y: 9 }};
  let other: Point = {{ x: 2, y: 2 }};
  khora_print_int(if here == same_x {{ 1 }} else {{ 0 }});
  khora_print_int(if here == other {{ 1 }} else {{ 0 }});
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n0\n", "the impl only looks at `x`, and that is its business");
    assert_eq!(ran.code, Some(0));
}

/// Without an impl there is nothing to call, and the checker says so where the
/// comparison is rather than letting the code generator find out.
#[test]
fn equality_without_an_impl_is_refused() {
    let found = refused(
        "eq_missing",
        "module t;
extern fn khora_print_int(value: Int);

pub trait Eq { fn eq(self, other: Self) -> Bool; }

pub type Color = | Red | Green;

fn main() -> Int {
  khora_print_int(if Color::Red == Color::Green { 1 } else { 0 });
  0
}
",
    );
    assert!(
        found.iter().any(|m| m.contains("no `Eq` impl") && m.contains("impl Eq for Color")),
        "expected the missing impl to be named, got {found:?}"
    );
}

/// The scalars stay primitive, which is what keeps the rule from being
/// circular: `impl Eq for Int` is written *in terms of* `==`.
#[test]
fn scalars_still_compare_primitively() {
    let ran = run(
        "eq_scalars",
        &format!(
            "{EQ}
fn main() -> Int {{
  khora_print_int(if 1 == 1 {{ 1 }} else {{ 0 }});
  khora_print_int(if true == false {{ 1 }} else {{ 0 }});
  khora_print_int(if 1.5 == 1.5 {{ 1 }} else {{ 0 }});
  khora_print_int(if \"a\" == \"a\" {{ 1 }} else {{ 0 }});
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n0\n1\n1\n");
    assert_eq!(ran.code, Some(0));
}

// --- ordering -----------------------------------------------------------

const ORD: &str = "module t;
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub type Ordering = | Less | Equal | Greater;
pub trait Eq { fn eq(self, other: Self) -> Bool; }
pub trait Ord: Eq { fn cmp(self, other: Self) -> Ordering; }

pub type Version = { major: Int, minor: Int };

impl Eq for Version {
  fn eq(self, other: Version) -> Bool { self.major == other.major && self.minor == other.minor }
}

impl Ord for Version {
  fn cmp(self, other: Version) -> Ordering {
    if self.major < other.major { Ordering::Less }
    else if self.major > other.major { Ordering::Greater }
    else if self.minor < other.minor { Ordering::Less }
    else if self.minor > other.minor { Ordering::Greater }
    else { Ordering::Equal }
  }
}

fn show(flag: Bool) -> () { khora_print_int(if flag { 1 } else { 0 }); }
";

/// **`<` on a type with a shape is `Ord::cmp`**, the same bargain `==` makes
/// with `Eq`. What "less than" means for a type is the type's answer, and
/// `Ord: Eq` is the trait saying the two have to agree.
///
/// One call decides all four operators, which is what the three-way `Ordering`
/// is for.
#[test]
fn ordering_an_adt_calls_its_ord_impl() {
    let ran = run(
        "ord_adt",
        &format!(
            "{ORD}
fn main() -> Int {{
  let early: Version = {{ major: 1, minor: 2 }};
  let later: Version = {{ major: 1, minor: 9 }};
  show(early < later);
  show(later < early);
  show(early > later);
  show(later > early);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n0\n0\n1\n");
    assert_eq!(ran.code, Some(0));
}

/// `<=` is *not* "less or equal" spelled out; it is "not greater". Two tests
/// rather than one, the same answer, so the cheaper one wins — and equality is
/// where it shows.
#[test]
fn the_inclusive_operators_are_the_others_negated() {
    let ran = run(
        "ord_inclusive",
        &format!(
            "{ORD}
fn main() -> Int {{
  let same: Version = {{ major: 2, minor: 0 }};
  let also: Version = {{ major: 2, minor: 0 }};
  show(same <= also);
  show(same >= also);
  show(same < also);
  show(same > also);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n1\n0\n0\n", "equal is both inclusive and neither strict");
    assert_eq!(ran.code, Some(0));
}

/// The `Ordering` a comparison produces is a heap object, and it is released.
/// One allocation per comparison is what phase 9's reuse analysis exists to
/// remove; leaking one is a different problem and not this one.
#[test]
fn comparing_leaves_nothing_behind() {
    let ran = run(
        "ord_leaks",
        &format!(
            "{ORD}
fn count_below(limit: Version, at: Int, seen: Int) -> Int {{
  if at >= 20 {{
    seen
  }} else {{
    let here: Version = {{ major: 1, minor: at }};
    count_below(limit, at + 1, if here < limit {{ seen + 1 }} else {{ seen }})
  }}
}}

fn main() -> Int {{
  let limit: Version = {{ major: 1, minor: 7 }};
  khora_print_int(count_below(limit, 0, 0));
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    // The trailing 0 is the live-object count, and it was 1 when this was
    // written: `limit` stayed alive to the end of `main` because a block
    // released what it declared. Its only read is the call, so its reference
    // moves into `count_below` and the value is gone before the count is taken.
    // Freed at its last use, which is what Perceus is for.
    assert_eq!(ran.stdout, "7\n0\n", "twenty comparisons, and nothing outliving its last use");
    assert_eq!(ran.code, Some(0));
}

/// Without an impl there is nothing to call, and the checker says so where the
/// comparison is.
#[test]
fn ordering_without_an_impl_is_refused() {
    let found = refused(
        "ord_missing",
        "module t;
extern fn khora_print_int(value: Int);

pub type Ordering = | Less | Equal | Greater;
pub trait Eq { fn eq(self, other: Self) -> Bool; }
pub trait Ord: Eq { fn cmp(self, other: Self) -> Ordering; }

pub type Version = { major: Int };

fn main() -> Int {
  let a: Version = { major: 1 };
  let b: Version = { major: 2 };
  khora_print_int(if a < b { 1 } else { 0 });
  0
}
",
    );
    assert!(
        found.iter().any(|m| m.contains("no `Ord` impl") && m.contains("impl Ord for Version")),
        "expected the missing impl to be named, got {found:?}"
    );
}

// --- a wildcard arm --------------------------------------------------------
//
// `_` subtracts the whole row, tail included. It was type-checked before it
// was code-generated: `lower_catch` grouped the arms by the error type they
// name, a wildcard names none, so the switch's default still propagated while
// the checker said the function could not fail — and a program with no
// `raises` clause then walked into `unreachable`. These pin it.

/// Every concrete error in the row, taken by the one arm.
#[test]
fn a_wildcard_arm_catches_a_concrete_error() {
    let ran = run(
        "catch_wild_concrete",
        &format!(
            "{TWO_ERRORS}
fn safe(n: Int) -> Int {{ fetch(n)! catch {{ _ => 0 - 1, }} }}
fn main() -> Int {{
  print(safe(1));
  print(safe(2));
  print(safe(3));
  print(safe(9));
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "-1\n-1\n-1\n9\n",
        "both error types went to the one arm, and success still came back"
    );
    assert_eq!(ran.code, Some(0), "the function really cannot fail now");
}

/// The row the *caller* chose. `'e` is rigid inside `supervise`, so there is no
/// constructor to name and no set of error types to enumerate — the case a
/// wildcard exists for, and the one with no static type to take drop glue
/// from.
#[test]
fn a_wildcard_arm_catches_a_row_the_caller_chose() {
    let ran = run(
        "catch_wild_generic",
        &format!(
            "{TWO_ERRORS}
fn supervise<'e>(work: () -> Int raises 'e) -> Int {{ work()! catch {{ _ => 0 - 1, }} }}
fn main() -> Int {{
  print(supervise(fn () => fetch(1)!));
  print(supervise(fn () => fetch(2)!));
  print(supervise(fn () => fetch(9)!));
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "-1\n-1\n9\n",
        "a supervisor recovered from failures it cannot name"
    );
    assert_eq!(ran.code, Some(0));
}

/// An error type carrying something boxed.
const BOXED_ERRORS: &str = "module t;
fn print(value: Int);
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub type Node = | Of(value: Int);
pub type Heavy = | Detail(node: Node) | Plain;
pub type DbError = | Timeout | Refused;

fn fetch(n: Int) -> Int raises Heavy + DbError {
  if n == 1 { raise Heavy::Detail(Node::Of(7)) }
  if n == 2 { raise Heavy::Plain }
  if n == 3 { raise DbError::Timeout }
  n
}
";

/// The hard half. A wildcard arm binds nothing — there is no name to bind
/// under — so the arm is the only place the error can be let go of, and it has
/// no static type to select drop glue from. Releasing the object with a null
/// callback would free it and leak every boxed field inside, once per caught
/// error, which on a server's failure path is a leak per request.
#[test]
fn a_wildcard_arm_releases_what_it_caught() {
    let ran = run(
        "catch_wild_release",
        &format!(
            "{BOXED_ERRORS}
fn safe(n: Int) -> Int {{ fetch(n)! catch {{ _ => 0 - 1, }} }}
fn main() -> Int {{
  khora_print_int(safe(1));
  khora_print_int(safe(2));
  khora_print_int(safe(3));
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "-1\n-1\n-1\n0\n",
        "the trailing 0 is the live-object count: the `Node` inside the caught \
         `Heavy::Detail` went with it"
    );
    assert_eq!(ran.code, Some(0));
}

/// A named arm and a wildcard in one `catch`: the named one still gets its
/// own error, and the wildcard takes what is left including the row's tail.
#[test]
fn a_named_arm_and_a_wildcard_share_one_catch() {
    let ran = run(
        "catch_wild_mixed",
        &format!(
            "{TWO_ERRORS}
fn safe(n: Int) -> Int {{
  fetch(n)! catch {{
    ModelError::RateLimited(ms) => ms,
    ModelError::TooLong => 0 - 2,
    _ => 0 - 1,
  }}
}}
fn main() -> Int {{
  print(safe(1));
  print(safe(2));
  print(safe(3));
  print(safe(9));
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "-1\n500\n-2\n9\n",
        "the `DbError` fell to `_` while `ModelError` kept its own arms"
    );
    assert_eq!(ran.code, Some(0));
}

// --- a closure that is handed a capability ---------------------------------
//
// `docs/design/capability-passing.md`. A lambda resolves a capability
// lexically if it can and *requires* it if it cannot, so a higher-order
// function can install one for its callback. Before this, a lambda's
// requirement row was always empty and only a named function could be passed —
// which made eta-expansion change meaning.

/// The bug in one line: `f` and `fn x => f(x)` are the same function.
#[test]
fn eta_expansion_does_not_change_what_a_callback_can_do() {
    let ran = run(
        "capability_eta",
        &format!(
            "{LEDGER}
fn install(body: (Int) -> Int with {{ ledger: Ledger }}) -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{ body(4) }}
}}

fn main() -> Int {{
  print(install(report));
  print(install(fn id => report(id)));
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n40\n", "the named function and its eta-expansion agree");
    assert_eq!(ran.code, Some(0));
}

/// Handed at the *call*, not captured at creation.
///
/// The decisive one: one closure, called twice under two different
/// installations. A captured capability would give the same answer twice, or
/// no answer at all — this is what says the evidence is a parameter.
#[test]
fn a_closure_gets_the_capability_of_whoever_calls_it() {
    let ran = run(
        "capability_handed",
        &format!(
            "{LEDGER}
fn both(body: (Int) -> Int with {{ ledger: Ledger }}) -> () {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{ print(body(4)); }}
  with {{ ledger: handler for Ledger {{ balance: fn id => id + 1 }} }} {{ print(body(4)); }}
}}

fn main() -> Int {{ both(fn id => report(id)); 0 }}
"
        ),
    );
    assert_eq!(
        ran.stdout, "40\n5\n",
        "the same closure answered to two different handlers"
    );
    assert_eq!(ran.code, Some(0));
}

/// The common case is untouched: a capability that *is* in scope where the
/// lambda is written is captured, and the closure's row stays empty. That is
/// what keeps `List::map` from having to be polymorphic in its callback's
/// requirements.
#[test]
fn a_capability_in_scope_is_still_captured() {
    let ran = run(
        "capability_captured",
        &format!(
            "{LEDGER}
fn apply(body: (Int) -> Int) -> Int {{ body(4) }}

fn main() -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{
    // `apply` requires nothing, and this still compiles: the closure took the
    // handler with it rather than asking for one.
    print(apply(fn id => report(id)));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "40\n");
    assert_eq!(ran.code, Some(0));
}

/// Both at once. One capability is in scope and captured, the other is not and
/// is required, and the closure is right about which is which.
#[test]
fn a_closure_can_capture_one_capability_and_require_another() {
    let ran = run(
        "capability_mixed",
        &format!(
            "{LEDGER}
pub effect Rate {{ scale: () -> Int, }}
pub fn scaled(id: Int) -> Int with {{ ledger: Ledger, rate: Rate }} {{
  report(id) * rate.scale()
}}

fn install(body: (Int) -> Int with {{ rate: Rate }}) -> Int {{
  with {{ rate: handler for Rate {{ scale: fn () => 2 }} }} {{ body(4) }}
}}

fn main() -> Int {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{
    print(install(fn id => scaled(id)));
  }}
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "80\n", "`ledger` was captured and `rate` was handed in");
    assert_eq!(ran.code, Some(0));
}

/// `std::core::nursery` and `scoped` are the reason this exists: a library that
/// installs a capability for the duration of a callback. Both were callable
/// only with a named function before.
#[test]
fn a_lambda_can_be_given_a_nursery() {
    let ran = run(
        "capability_nursery_lambda",
        "module t;
fn print(value: Int);

pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> {
  fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>;
  fn join(self) -> A raises 'r;
  fn wait(self) -> () raises 'r;
  fn cancel(self) -> ();
}

pub type Fibers;
pub trait Share {}
impl Share for Fibers {}
impl Fibers {
  fn open() -> Fibers;
  fn spawn<'er>(self, body: () -> () raises 'er) -> ();
  fn wait(self) -> Int;
}

pub effect Nursery { spawn: (() -> () raises 'er) -> (), }

pub fn nursery<A, 'e, 'r>(body: () -> A with { 'e | nursery: Nursery } raises 'r) -> A
  with 'e
  raises 'r
{
  let crew = Fibers::open();
  let value = with { nursery: handler for Nursery { spawn: fn f => Fibers::spawn(crew, f) } } {
    body()!
  };
  let _stopped = Fibers::wait(crew);
  value
}

fn child(tag: Int) -> () { print(tag) }

/// The capability is *named* here, where a binding for it exists. A lambda can
/// require one it never mentions; it cannot mention one that is not in scope,
/// because a bare name is resolved by ordinary lookup and there is nothing for
/// it to find. See the note in `docs/design/capability-passing.md`.
fn spawn_one<'e>() -> () with { 'e | nursery: Nursery } {
  nursery.spawn(fn () => child(1));
}

fn main() -> Int {
  nursery(fn () => spawn_one()!);
  print(2);
  0
}
",
    );
    assert_eq!(
        ran.stdout, "1\n2\n",
        "the child ran and the nursery waited for it before `nursery` returned"
    );
    assert_eq!(ran.code, Some(0));
}

/// **A body that can unwind still hands a binding to its last use.**
///
/// Phase 9.1 skipped these entirely at first. Where nothing can unwind, whether
/// a binding was handed on is settled by the lowering position and the block
/// simply does not release it; where a `raise` can leave from the middle, the
/// same binding is the block's before the take and not after, and one release
/// list cannot say both. So the block keeps its release and the take clears the
/// slot, which makes it a question the slot answers at run time.
///
/// Both orders are checked, because they fail in opposite directions. A raise
/// *after* the take must not release what was handed on — a double free, which
/// the runtime aborts on. A raise *before* it must release — a leak, which only
/// the live count finds.
#[test]
fn a_binding_handed_to_its_last_use_survives_a_raise() {
    let ran = run(
        "unwind_last_use",
        &format!(
            "{FALLIBLE}

/// `text` is taken by the concatenation, and then the frame leaves.
fn after(text: Node) -> Node raises DbError {{
  let held = text;
  raise DbError::Refused
}}

/// `text` is still the block's when the frame leaves, and is handed on only on
/// the path that gets past the raise.
fn before(text: Node, fail: Bool) -> Node raises DbError {{
  if fail {{ raise DbError::Refused }} else {{ }};
  text
}}

fn count(n: Node) -> Int {{ match n {{ Node::Of(v) => v }} }}

fn run_it() -> Int {{
  let a = after(Node::Of(1))! catch {{ DbError::Timeout => Node::Of(8), DbError::Refused => Node::Of(9) }};
  let b = before(Node::Of(2), true)! catch {{ DbError::Timeout => Node::Of(8), DbError::Refused => Node::Of(9) }};
  let c = before(Node::Of(3), false)! catch {{ DbError::Timeout => Node::Of(8), DbError::Refused => Node::Of(9) }};
  count(a) + count(b) + count(c)
}}

fn main() -> Int {{
  print(run_it());
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout,
        "21\n0\n",
        "9 from the raise after the take, 9 from the one before it, 3 from the survivor — \
         and nothing left alive"
    );
    assert_eq!(ran.code, Some(0));
}

/// **A capability mentioned once and then forwarded**, in a body that can
/// unwind. The shape that crashed the link shortener.
///
/// `health` there names `clock` exactly once and afterwards calls two things
/// that also want a `Clock`. Code generation hands those the evidence, and
/// there is no expression for that read — so the last-use pass saw one mention,
/// called it the last use, and handed the binding away. In a body that can
/// unwind a take also clears the slot, so the two forwards read null and the
/// server died on its first request.
///
/// It was wrong before that too and survived, because the binding still pointed
/// at a handler the enclosing `with` block held: the count was one short rather
/// than the pointer being wrong.
#[test]
fn a_capability_survives_being_forwarded_after_its_only_mention() {
    let ran = run(
        "capability_forwarded",
        &format!(
            "{LEDGER}
pub type DbError = | Refused;

fn checked(id: Int) -> Int with {{ ledger: Ledger }} raises DbError {{
  if id < 0 {{ raise DbError::Refused }} else {{ report(id) }}
}}

/// One mention of `ledger`, then two calls that are handed it silently. The
/// `!` is what makes this a body that can unwind.
fn total(id: Int) -> Int with {{ ledger: Ledger }} raises DbError {{
  let mine = ledger.balance(id);
  mine + checked(id)! + checked(id)!
}}

fn run_it() -> Int raises DbError {{
  with {{ ledger: handler for Ledger {{ balance: fn id => id * 10 }} }} {{
    total(3)!
  }}
}}

fn main() -> Int raises DbError {{
  print(run_it()!);
  khora_print_int(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "90\n0\n", "three balances of 30, and nothing left alive");
    assert_eq!(ran.code, Some(0));
}

/// A capability, a helper that requires it, and a function that supplies it.
const CAPABILITY: &str = "module t;
fn print(value: Int);
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;

pub effect Ledger { record: Int -> () }

fn under<A>(body: () -> A with { ledger: Ledger }) -> A {
  with { ledger: handler for Ledger { record: fn n => print(n) } } { body() }
}
";

/// **A lambda may name a capability it requires.**
///
/// `capability-passing.md`'s rule is "resolve a capability lexically if you
/// can, and require it if you cannot", and a lambda could already require one
/// it never *mentioned* — a call inside it carries the row. Naming one was the
/// documented limit: a bare name is resolved by ordinary lookup and there was
/// nothing to find, so every group of children needed a named top-level
/// function to hold the label, and three in one program existed for no other
/// reason.
///
/// Lowering binds the name and the *checker* decides, because only it knows
/// what the lambda is expected to require.
#[test]
fn a_lambda_may_name_a_capability_it_requires() {
    let ran = run(
        "lambda_names_capability",
        &format!(
            "{CAPABILITY}
fn main() -> Int {{
  under(fn () => {{ ledger.record(7); 0 }});
  0
}}
"
        ),
    );

    assert_eq!(ran.stdout, "7\n");
    assert_eq!(ran.code, Some(0));
}

/// Named more than once in one body, and beside a capability the same lambda
/// resolves lexically.
#[test]
fn a_named_capability_may_be_used_more_than_once() {
    let ran = run(
        "lambda_names_capability_twice",
        &format!(
            "{CAPABILITY}
fn main() -> Int {{
  let outside = 100;
  under(fn () => {{ ledger.record(1); ledger.record(outside); 0 }});
  0
}}
"
        ),
    );

    assert_eq!(ran.stdout, "1\n100\n", "twice, and a capture beside it");
}

/// **The capability is released, once.**
///
/// It arrives owned, like every other argument, and the slot holds the
/// reference — so the closure's own scope releases it rather than the lifted
/// function holding it as a temporary. Holding it both ways is a double free
/// and holding it neither way leaks; this counts objects because both failures
/// are silent.
#[test]
fn a_named_capability_is_released_exactly_once() {
    let ran = run(
        "lambda_capability_counts",
        &format!(
            "{CAPABILITY}
fn round() -> () {{
  under(fn () => {{ ledger.record(0); 0 }});
}}

fn main() -> Int {{
  let mut i = 0;
  while i < 200 {{ round(); i = i + 1; }};
  print(khora_live_count());
  0
}}
"
        ),
    );

    let lines: Vec<&str> = ran.stdout.lines().collect();
    assert_eq!(lines.last(), Some(&"0"), "nothing left over: {}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// **And a typo is still a typo**, which is the objection the design doc
/// recorded against doing any of this: inventing a binding for an unresolved
/// name would turn one into a capability requirement and lose "cannot find `x`
/// in this scope".
///
/// The binding is invented and the *error* is deferred — the checker reports
/// it, at the same span, when the label turns out not to be one the lambda's
/// expected row names.
#[test]
fn an_unresolved_name_in_a_lambda_is_still_reported() {
    let found = refused(
        "lambda_typo",
        &format!(
            "{CAPABILITY}
fn main() -> Int {{
  under(fn () => {{ ledgr.record(7); 0 }});
  0
}}
"
        ),
    );

    assert!(
        found.iter().any(|e| e.contains("cannot find `ledgr` in this scope")),
        "a misspelling must not become a capability: {found:?}"
    );
}
