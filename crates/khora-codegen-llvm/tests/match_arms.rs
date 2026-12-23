#![cfg(feature = "llvm")]

//! The arm a compiled `match` takes, against the arm it should.
//!
//! `khora-types` holds the checker's idea of coverage to brute force
//! (`tests/match_oracle.rs`). That says nothing about the program: the code
//! generator tests patterns by itself, through a `switch` or a chain of
//! comparisons, for values in registers and on the heap. So the same
//! generated matches are built here, every value goes through every one, and
//! the arm taken is compared.
//!
//! `KHORA_MATCH_CASES` and `KHORA_MATCH_SEED` as there. A sample by default,
//! because building one costs far more than checking it.

use crate::matching::run_both;

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};
use khora_testgen::matching::{self, Case, Lone};
use khora_testgen::Entropy;

/// How many matches share one program.
const PER_PROGRAM: usize = 50;

fn setting(name: &str, default: u64) -> u64 {
    match std::env::var(name) {
        Ok(text) => text.parse().unwrap_or_else(|_| panic!("`{name}` is not a number: {text}")),
        Err(_) => default,
    }
}

/// A program that runs every value through every match and prints how many it
/// tried, then `case * 1000 + value` for each that took the wrong arm.
fn program(cases: &[Case]) -> (String, usize) {
    let mut text = format!(
        "module m;\nextern fn khora_print_int(value: Int);\n{}\
         fn check(got: Int, want: Int, at: Int) -> Int {{\n  \
         if got != want {{ khora_print_int(at); }}\n  1\n}}\n",
        matching::DECLARATIONS
    );
    let mut main = String::from("fn main() -> Int {\n  let mut tried = 0;\n");
    let mut tried = 0;
    for (i, case) in cases.iter().enumerate() {
        text.push_str(&case.function(&format!("f{i}")));
        text.push_str(&format!("fn t{i}() -> Int {{\n  let mut tried = 0;\n"));
        for (n, (value, g, taken)) in case.calls().into_iter().enumerate() {
            let taken = taken.expect("only an exhaustive match is built");
            let at = i * 1000 + n;
            text.push_str(&format!("  tried = tried + check(f{i}({value}, {g}), {taken}, {at});\n"));
            tried += 1;
        }
        text.push_str("  tried\n}\n");
        main.push_str(&format!("  tried = tried + t{i}();\n"));
    }
    main.push_str("  khora_print_int(tried);\n  0\n}\n");
    text.push_str(&main);
    (text, tried)
}

#[test]
fn every_value_takes_the_first_arm_that_matches_it() {
    let count = setting("KHORA_MATCH_CASES", 50) as usize;
    let first = setting("KHORA_MATCH_SEED", 0);

    // The ones the checker accepts, which are the ones there is a program of.
    let cases: Vec<Case> = (first..)
        .map(|seed| matching::case(&mut Entropy::new(&matching::seeded(seed, 600)), 60))
        .filter(|case| case.is_exhaustive() && case.unreachable().is_empty())
        .take(count)
        .collect();

    let mut total = 0;
    for (n, batch) in cases.chunks(PER_PROGRAM).enumerate() {
        let (source, tried) = program(batch);
        let ran = run_both(&format!("match_arms_{first}_{n}"), &source);
        assert_eq!(ran.code, Some(0), "stdout:\n{}\nstderr:\n{}", ran.stdout, ran.stderr);
        assert_eq!(
            ran.stdout.trim(),
            tried.to_string(),
            "a number before the last is `case * 1000 + value` for a value that took the wrong \
             arm:\n{source}"
        );
        total += tried;
    }
    println!("{} matches built, {total} values run", cases.len());
}

/// Whether code generation takes `functions`, and what it said if not. A
/// panic is an answer here, since one is what this looks for.
fn generates(functions: &[String]) -> Result<(), String> {
    let text = format!(
        "module m;\n{}{}fn main() -> Int {{ 0 }}\n",
        matching::DECLARATIONS,
        functions.concat()
    );
    let ran = std::panic::catch_unwind(|| {
        let db = KhoraDatabase::new();
        let file = SourceFile::new(&db, "a.kh".into(), text);
        let root = SourceRoot::new(&db, vec![file]);
        khora_codegen_llvm::verify_for_target(&db, root)
    });
    match ran {
        Ok(Ok(())) => Ok(()),
        Ok(Err(errors)) => Err(errors.iter().map(|e| e.message.clone()).collect::<Vec<_>>().join("\n")),
        Err(_) => Err("the compiler panicked".to_string()),
    }
}

/// **What `khora check` accepts builds, and what it refuses does not.** They
/// disagreed four ways about one pattern: a literal of another type panicked
/// the code generator, a field too many was refused only there, a field too
/// few was accepted by both, and `let Sole::Only = x` was refused only there.
///
/// Whether each pattern is a program is known without asking either; the
/// checker is held to that in `khora-types`, and here the build is.
#[test]
fn a_pattern_builds_exactly_when_it_checks() {
    let count = setting("KHORA_MATCH_CASES", 400);
    let first = setting("KHORA_MATCH_SEED", 0);
    let mut wrong: Vec<String> = Vec::new();
    let mut accepted = 0;

    let seeds: Vec<u64> = (first..first + count).collect();
    for batch in seeds.chunks(PER_PROGRAM) {
        let lones = batch
            .iter()
            .map(|seed| (seed, matching::lone(&mut Entropy::new(&matching::seeded(*seed, 600)), 200)));
        let (right, not): (Vec<_>, Vec<_>) = lones.partition(|(_, lone)| lone.is_program());
        accepted += right.len();

        // Together, and one at a time only to find which.
        let named = |n: usize, lone: &Lone| lone.function(&format!("f{n}"));
        let all: Vec<String> = right.iter().enumerate().map(|(n, (_, l))| named(n, l)).collect();
        if generates(&all).is_err() {
            for (seed, lone) in &right {
                if let Err(said) = generates(&[named(0, lone)]) {
                    wrong.push(format!("seed {seed}: {said}\n{}", named(0, lone)));
                }
            }
        }
        // One at a time always: one refusal in a file refuses the file.
        for (seed, lone) in &not {
            match generates(&[named(0, lone)]) {
                Err(said) if said != "the compiler panicked" => {}
                Err(said) => wrong.push(format!("seed {seed}: {said}\n{}", named(0, lone))),
                Ok(()) => wrong.push(format!("seed {seed}: BUILT\n{}", named(0, lone))),
            }
        }
    }

    println!("{count} patterns: {accepted} build; {} wrong", wrong.len());
    assert!(
        wrong.is_empty(),
        "{} of {count} patterns wrong. The first few:\n\n{}",
        wrong.len(),
        wrong[..wrong.len().min(8)].join("\n")
    );
}

/// **What a `let` takes out of a record outlives the record.** The names it
/// bound took no reference of their own, so each was released with the record
/// and again by the `let`'s block: a crash with a `String` in it. A `match` on
/// the same pattern was right, and so was a case taken apart by position.
#[test]
fn a_let_keeps_what_it_takes_out_of_a_record() {
    let ran = run_both(
        "let_record_heap",
        "module m;
extern fn khora_print_int(value: Int);
extern fn khora_live_count() -> Int;
type Chain = | End | Link(n: Int, rest: Chain);
type Inner = { chain: Chain, n: Int };
type Outer = { inner: Inner, spare: Chain };
type Sole = | One(chain: Chain, n: Int);
fn chain(n: Int) -> Chain { Chain::Link(n, Chain::Link(n + 1, Chain::End)) }
fn sum(c: Chain) -> Int { match c { Chain::End => 0, Chain::Link(n, rest) => n + sum(rest) } }
fn inner(n: Int) -> Inner { { chain: chain(n), n: n } }
fn plain(n: Int) -> Int { let Inner { chain: c, n: k } = inner(n); let other = chain(100); sum(c) + sum(other) + k }
fn nested(n: Int) -> Int {
  let whole: Outer = { inner: inner(n), spare: chain(50) };
  let Outer { inner: Inner { chain: c }, spare } = whole;
  let again = chain(100);
  sum(c) + sum(spare) + sum(again) + sum(whole.spare)
}
fn sole(n: Int) -> Int { let Sole::One { chain: c, n: _ } = Sole::One(chain(n), n); let other = chain(100); sum(c) + sum(other) }
fn main() -> Int {
  let before = khora_live_count();
  khora_print_int(plain(1));
  khora_print_int(nested(1));
  khora_print_int(sole(1));
  khora_print_int(khora_live_count() - before);
  0
}
",
    );
    // The last is the one to trust: memory released too soon often still
    // reads right, and an object released twice is counted twice.
    assert_eq!((ran.stdout.trim(), ran.code), ("205\n406\n204\n0", Some(0)), "{}", ran.stderr);
}

/// **A `let` through a type's one case runs**, alone and beside other parts.
/// `khora check` accepted it and the build said it could fail.
#[test]
fn a_let_through_an_only_case_runs() {
    let ran = run_both(
        "let_only_case",
        "module m;
extern fn khora_print_int(value: Int);
type Sole = | Only;
type Held = { mark: Sole, count: Int };
fn sole() -> Sole { Sole::Only }
fn main() -> Int {
  let Sole::Only = sole();
  let (Sole::Only, n) = (sole(), 5);
  let held: Held = { mark: sole(), count: 7 };
  let Held { mark: Sole::Only, count } = held;
  khora_print_int(n * 10 + count);
  0
}
",
    );
    assert_eq!((ran.stdout.trim(), ran.code), ("57", Some(0)), "{}", ran.stderr);
}
