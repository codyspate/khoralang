//! The coverage check against brute force.
//!
//! **A `match` accepted as exhaustive that is not is a program that stops on
//! a value nobody tried.** One case of that got past every hand-written test:
//! a `match` on a tuple was never checked at all. So the checker's three
//! answers -- is it exhaustive, which arms are unreachable, what is missing --
//! are compared here with the ones `khora_testgen::matching` gets by trying
//! every value of the type.
//!
//! `KHORA_MATCH_CASES` sets how many are tried and `KHORA_MATCH_SEED` where
//! they start. The default is small enough for every run; a change to
//! `usefulness.rs` deserves a hundred thousand.

use khora_db::{KhoraDatabase, SourceFile};
use khora_testgen::matching::{self, Case, Lone};
use khora_testgen::Entropy;
use khora_types::diagnostics;

/// How many cases share one source file: enough that parsing the shared
/// declarations costs nothing, few enough that a failing file is readable.
const PER_FILE: usize = 40;

fn setting(name: &str, default: u64) -> u64 {
    match std::env::var(name) {
        Ok(text) => text.parse().unwrap_or_else(|_| panic!("`{name}` is not a number: {text}")),
        Err(_) => default,
    }
}

/// What the checker said about one case.
#[derive(Default)]
struct Said {
    missing: Vec<String>,
    unreachable: Vec<usize>,
    /// Anything else, which means the generator wrote something that is not a
    /// program and the case tested nothing.
    other: Vec<String>,
}

fn said(cases: &[Case]) -> Vec<Said> {
    let mut text = format!("module m;\n{}", matching::DECLARATIONS);
    let mut starts = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        starts.push(text.len());
        text.push_str(&case.function(&format!("f{i}")));
    }
    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, "a.kh".into(), text.clone());
    let syntax = khora_db::parse(&db, file).errors();
    assert!(syntax.is_empty(), "the generator wrote a syntax error: {syntax:?}\n{text}");

    let mut out: Vec<Said> = cases.iter().map(|_| Said::default()).collect();
    for error in diagnostics(&db, file) {
        let at = usize::from(error.range.start());
        let case = starts.partition_point(|s| *s <= at) - 1;
        let said = &mut out[case];
        let named = error
            .message
            .strip_prefix("this `match` is not exhaustive: pattern `")
            .and_then(|rest| rest.strip_suffix("` not covered"));
        if let Some(named) = named {
            said.missing.extend(named.split("`, `").map(str::to_string));
        } else if error.message == "this arm is unreachable" {
            // An arm's body is its own number.
            let body = &text[at..usize::from(error.range.end())];
            said.unreachable.push(body.parse().expect("an arm's body is its number"));
        } else {
            said.other.push(error.message.clone());
        }
    }
    out
}

/// What is wrong with the checker's answers about `case`, if anything.
fn disagreement(case: &Case, said: &Said) -> Option<String> {
    if !said.other.is_empty() {
        return Some(format!("an error about something else: {:?}", said.other));
    }
    if said.missing.is_empty() != case.is_exhaustive() {
        return Some(match case.is_exhaustive() {
            true => format!("refused, naming {:?}, and every value has an arm", said.missing),
            false => "ACCEPTED, and some value has no arm".to_string(),
        });
    }
    if said.unreachable != case.unreachable() {
        let (found, right) = (&said.unreachable, case.unreachable());
        return Some(format!("called arms {found:?} unreachable, and {right:?} are"));
    }
    said.missing.iter().find_map(|text| case.check_witness(text).err())
}

#[test]
fn coverage_agrees_with_trying_every_value() {
    let count = setting("KHORA_MATCH_CASES", 2000);
    let first = setting("KHORA_MATCH_SEED", 0);
    let mut wrong: Vec<String> = Vec::new();
    let (mut whole, mut hidden, mut deep) = (0u64, 0u64, 0u64);

    let seeds: Vec<u64> = (first..first + count).collect();
    for batch in seeds.chunks(PER_FILE) {
        let cases: Vec<Case> = batch
            .iter()
            .map(|seed| matching::case(&mut Entropy::new(&matching::seeded(*seed, 600)), 200))
            .collect();
        for ((case, said), seed) in cases.iter().zip(said(&cases)).zip(batch) {
            whole += u64::from(case.is_exhaustive());
            hidden += u64::from(!case.unreachable().is_empty());
            deep += u64::from(case.depth() >= 3);
            if let Some(why) = disagreement(case, &said) {
                wrong.push(format!("seed {seed}: {why}\n{}", case.function("f")));
            }
        }
    }

    println!(
        "{count} cases: {whole} exhaustive, {hidden} with an unreachable arm, {deep} three or \
         more constructors deep; {} wrong",
        wrong.len()
    );
    assert!(
        wrong.is_empty(),
        "{} of {count} cases wrong. The first few:\n\n{}",
        wrong.len(),
        wrong[..wrong.len().min(5)].join("\n")
    );
}

/// **A pattern that does not fit its value is refused, and one that does is
/// not.** The first half was the gap: a literal of another type and a case
/// with a field too many passed here, and the code generator panicked.
///
/// `khora-codegen-llvm`'s `match_arms` asks the other half of the question,
/// whether everything accepted here also builds.
#[test]
fn a_pattern_is_refused_exactly_when_it_does_not_fit() {
    let count = setting("KHORA_MATCH_CASES", 2000);
    let first = setting("KHORA_MATCH_SEED", 0);
    let mut wrong: Vec<String> = Vec::new();
    let mut refused = 0u64;

    let seeds: Vec<u64> = (first..first + count).collect();
    for batch in seeds.chunks(PER_FILE) {
        let lones: Vec<Lone> = batch
            .iter()
            .map(|seed| matching::lone(&mut Entropy::new(&matching::seeded(*seed, 600)), 200))
            .collect();
        let functions: Vec<String> =
            lones.iter().enumerate().map(|(i, l)| l.function(&format!("f{i}"))).collect();
        for ((lone, errors), seed) in lones.iter().zip(errors_in(&functions)).zip(batch) {
            refused += u64::from(!lone.is_program());
            if errors.is_empty() != lone.is_program() {
                wrong.push(format!("seed {seed}: {errors:?}\n{}", lone.function("f")));
            }
        }
    }

    println!("{count} patterns: {refused} do not fit; {} wrong", wrong.len());
    assert!(
        wrong.is_empty(),
        "{} of {count} patterns wrong. The first few:\n\n{}",
        wrong.len(),
        wrong[..wrong.len().min(8)].join("\n")
    );
}

/// What the checker says about each function, all in one file.
fn errors_in(functions: &[String]) -> Vec<Vec<String>> {
    let mut text = format!("module m;\n{}", matching::DECLARATIONS);
    let mut starts = Vec::new();
    for function in functions {
        starts.push(text.len());
        text.push_str(function);
    }
    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, "a.kh".into(), text.clone());
    let syntax = khora_db::parse(&db, file).errors();
    assert!(syntax.is_empty(), "the generator wrote a syntax error: {syntax:?}\n{text}");
    let mut out = vec![Vec::new(); functions.len()];
    for error in diagnostics(&db, file) {
        let at = usize::from(error.range.start());
        out[starts.partition_point(|s| *s <= at) - 1].push(error.message.clone());
    }
    out
}
