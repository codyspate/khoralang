//! Exhaustiveness and reachability for `match`.
//!
//! This is Maranget's usefulness algorithm ("Warnings for pattern matching",
//! JFP 2007). A pattern row is *useful* against a matrix of earlier rows if
//! some value matches it and none of them. Both checks fall out of that one
//! question:
//!
//! - **Exhaustiveness**: the wildcard row `_` must *not* be useful against all
//!   the arms. If it is, the witness it produces is a value nothing matches —
//!   exactly the pattern to name in the diagnostic.
//! - **Reachability**: arm *i* must be useful against arms `0..i`. If it is
//!   not, nothing can reach it.
//!
//! The matrix built here is deliberately public. `docs/roadmap.md` 2.1 note and
//! `khora-hir`'s `body` module explain why: the decision tree compiled nearer
//! codegen is derived from this same matrix, so building a tree first would
//! mean reconstructing the matrix in order to check it.

use std::fmt;

use crate::Type;

/// What a pattern tests for.
///
/// **It carries no types**, because a pattern does not know them: `Some(..)`
/// is written the same way against an `Option<Int>` and an `Option<Bool>`.
/// The types of a case's payload come from the column ([`Case`]), which does.
/// Reading them off the pattern is what refused a complete `match` three
/// constructors deep: below the first `Some`, `A` was only a parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ctor {
    /// A variant of an ADT, with the number of its payload fields.
    Variant { name: String, arity: usize, written: Written },
    Bool(bool),
    /// A literal of an effectively unbounded type. Such a column can never be
    /// complete, so a wildcard arm is always required.
    Literal(String),
    Tuple(usize),
}

/// How a case is spelled in a pattern, for a message only.
///
/// **A missing pattern is there to be copied into the `match`.** Named
/// `Some(None)`, it was not one: `None` alone is a name that binds, and the
/// editor's "add the missing arm" wrote exactly that.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Written {
    /// `Color::Red`, or the type alone for a record or a newtype.
    pub head: String,
    /// The field names of a record, which is written with them; empty for a
    /// case written by position.
    pub labels: Vec<String>,
}

/// One case of a closed type, with the types its payload has at *this*
/// instantiation: `Some` of an `Option<Option<Int>>` holds an `Option<Int>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    pub ctor: Ctor,
    pub fields: Vec<Type>,
}

impl Ctor {
    fn arity(&self) -> usize {
        match self {
            Ctor::Variant { arity, .. } => *arity,
            Ctor::Tuple(n) => *n,
            Ctor::Bool(_) | Ctor::Literal(_) => 0,
        }
    }

    fn matches(&self, other: &Ctor) -> bool {
        match (self, other) {
            (Ctor::Variant { name: a, .. }, Ctor::Variant { name: b, .. }) => a == b,
            _ => self == other,
        }
    }
}

/// A pattern, reduced to what exhaustiveness cares about. Bindings are
/// wildcards: `x` and `_` match the same values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pattern {
    Wildcard,
    Constructor { ctor: Ctor, fields: Vec<Pattern> },
}

impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Pattern::Wildcard => write!(f, "_"),
            Pattern::Constructor { ctor, fields } => {
                match ctor {
                    // A field left out matches anything, so only the ones
                    // that say something are written.
                    Ctor::Variant { written: Written { head, labels }, .. } if !labels.is_empty() => {
                        let said: Vec<String> = labels
                            .iter()
                            .zip(fields)
                            .filter(|(_, p)| **p != Pattern::Wildcard)
                            .map(|(label, p)| format!("{label}: {p}"))
                            .collect();
                        return match said.is_empty() {
                            true => write!(f, "{head} {{}}"),
                            false => write!(f, "{head} {{ {} }}", said.join(", ")),
                        };
                    }
                    Ctor::Variant { written, .. } => write!(f, "{}", written.head)?,
                    Ctor::Bool(b) => return write!(f, "{b}"),
                    Ctor::Literal(l) => return write!(f, "{l}"),
                    Ctor::Tuple(_) => {}
                }
                if fields.is_empty() {
                    return Ok(());
                }
                let inner: Vec<String> = fields.iter().map(|p| p.to_string()).collect();
                write!(f, "({})", inner.join(", "))
            }
        }
    }
}

/// The constructors a column's type can take, which is what decides whether a
/// set of patterns covers everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnType {
    /// A closed set: an ADT's variants, `Bool`, or a tuple's one shape.
    Finite(Vec<Case>),
    /// `Int`, `String` — no finite set of literals covers it, so a wildcard is
    /// always needed.
    Unbounded,
    /// Type unknown, usually after an earlier error. Never report on it.
    Unknown,
}

/// The type of each column, in order.
type Types = [ColumnType];

/// Rows of patterns, all the same width.
pub type Matrix = Vec<Vec<Pattern>>;

/// Expands a type to the constructors it admits.
///
/// **Given the whole type, arguments and declaring module included.** It took
/// a name once, so an `Option` inside an `Option` was expanded with nothing
/// known about what it held, and a type two modules both declare was expanded
/// as whichever came first.
///
/// Lazy by design: an ADT may contain itself, and this is only consulted as
/// deep as the patterns actually go.
pub type Resolver<'a> = &'a dyn Fn(&Type) -> ColumnType;

/// A resolver for callers with no declared types to expand.
pub fn no_types(_: &Type) -> ColumnType {
    ColumnType::Unknown
}

/// Patterns not covered by `arms`, as witnesses to name in a diagnostic.
///
/// Empty means the match is exhaustive. Up to one more than [`MOST_NAMED`],
/// which says that there are others.
pub fn missing_patterns(
    arms: &[Pattern],
    scrutinee: &ColumnType,
    resolve: Resolver<'_>,
) -> Vec<Pattern> {
    let matrix: Matrix = arms.iter().map(|p| vec![p.clone()]).collect();
    let types = vec![scrutinee.clone()];
    match usefulness(&matrix, &[Pattern::Wildcard], &types, resolve, MOST_NAMED + 1) {
        Usefulness::Useless => Vec::new(),
        Usefulness::Useful(witnesses) => witnesses
            .into_iter()
            .filter_map(|mut w| w.pop())
            .flat_map(|witness| match (&witness, scrutinee) {
                // Nothing at all is covered. `_` is true and says nothing, so
                // the cases are named, here at the top only: a payload no
                // pattern looked into stays `_`, or one missing arm over a
                // tuple of three large types would name every combination.
                (Pattern::Wildcard, ColumnType::Finite(all)) => all.iter().map(whole).collect(),
                _ => vec![witness],
            })
            .collect(),
    }
}

/// The pattern that matches every value of one case.
fn whole(case: &Case) -> Pattern {
    Pattern::Constructor {
        ctor: case.ctor.clone(),
        fields: vec![Pattern::Wildcard; case.ctor.arity()],
    }
}

/// Indices of arms no value can reach, because earlier arms already cover them.
///
/// `guarded[i]` says whether arm `i` has a guard. Such an arm hides nothing
/// after it, since its guard may be false, and can itself be hidden: leaving
/// guarded arms out of both questions accepted `_ => 0, n if n > 3 => 1`,
/// whose second arm never runs.
pub fn unreachable_arms(
    arms: &[Pattern],
    guarded: &[bool],
    scrutinee: &ColumnType,
    resolve: Resolver<'_>,
) -> Vec<usize> {
    let types = vec![scrutinee.clone()];
    let mut unreachable = Vec::new();
    let mut earlier = Matrix::new();
    for (i, arm) in arms.iter().enumerate() {
        if matches!(
            usefulness(&earlier, std::slice::from_ref(arm), &types, resolve, 1),
            Usefulness::Useless
        ) {
            unreachable.push(i);
        }
        if !guarded.get(i).copied().unwrap_or(false) {
            earlier.push(vec![arm.clone()]);
        }
    }
    unreachable
}

enum Usefulness {
    Useless,
    /// Values matching `q` that the matrix does not cover.
    Useful(Vec<Vec<Pattern>>),
}

/// How many missing patterns a message names before it says there are more.
///
/// **They multiply.** Thirty arms over a tuple of six ten-case types can
/// leave half a million, which was one error of 38 MB.
pub const MOST_NAMED: usize = 100;

/// Whether `q` matches anything `matrix` does not, and up to `most` of what.
///
/// Stopping at `most` never changes the answer, only how much of it is
/// listed: a search is left early only with a witness in hand.
fn usefulness(
    matrix: &Matrix,
    q: &[Pattern],
    types: &Types,
    resolve: Resolver<'_>,
    most: usize,
) -> Usefulness {
    // No columns left: `q` is useful only if nothing has matched so far.
    if q.is_empty() {
        return if matrix.is_empty() {
            Usefulness::Useful(vec![Vec::new()])
        } else {
            Usefulness::Useless
        };
    }

    let column = types.first().cloned().unwrap_or(ColumnType::Unknown);

    match &q[0] {
        Pattern::Constructor { ctor, fields } => {
            let specialized = specialize(matrix, ctor);
            let mut sub_q = fields.clone();
            sub_q.extend_from_slice(&q[1..]);
            let sub_types = specialized_types(ctor, types, resolve);

            match usefulness(&specialized, &sub_q, &sub_types, resolve, most) {
                Usefulness::Useless => Usefulness::Useless,
                Usefulness::Useful(witnesses) => {
                    Usefulness::Useful(rebuild(witnesses, ctor))
                }
            }
        }
        Pattern::Wildcard => {
            let present = constructors_in_first_column(matrix);
            let complete = is_complete(&column, &present);

            if complete {
                // Every constructor is accounted for, so `q` is useful only if
                // it is useful under one of them.
                let all = match &column {
                    ColumnType::Finite(cases) => cases.iter().map(|c| c.ctor.clone()).collect(),
                    ColumnType::Unbounded | ColumnType::Unknown => present.clone(),
                };
                let mut witnesses = Vec::new();
                for ctor in &all {
                    let wanted = most.saturating_sub(witnesses.len());
                    if wanted == 0 {
                        break;
                    }
                    let specialized = specialize(matrix, ctor);
                    let mut sub_q = vec![Pattern::Wildcard; ctor.arity()];
                    sub_q.extend_from_slice(&q[1..]);
                    let sub_types = specialized_types(ctor, types, resolve);
                    if let Usefulness::Useful(found) =
                        usefulness(&specialized, &sub_q, &sub_types, resolve, wanted)
                    {
                        witnesses.extend(rebuild(found, ctor));
                    }
                }
                if witnesses.is_empty() {
                    Usefulness::Useless
                } else {
                    Usefulness::Useful(witnesses)
                }
            } else {
                // Some constructor is missing, so a wildcard reaches values no
                // row does. Recurse on the rows that also had a wildcard here.
                let defaulted = default_matrix(matrix);
                match usefulness(&defaulted, &q[1..], &types[1.min(types.len())..], resolve, most) {
                    Usefulness::Useless => Usefulness::Useless,
                    Usefulness::Useful(witnesses) => {
                        let heads = missing_constructors(&column, &present);
                        let mut out = Vec::new();
                        for w in witnesses {
                            for head in &heads {
                                let mut row = vec![head.clone()];
                                row.extend(w.iter().cloned());
                                out.push(row);
                            }
                            if out.len() >= most {
                                break;
                            }
                        }
                        out.truncate(most);
                        Usefulness::Useful(out)
                    }
                }
            }
        }
    }
}

/// Rows whose first pattern matches `ctor`, with that pattern replaced by its
/// fields.
fn specialize(matrix: &Matrix, ctor: &Ctor) -> Matrix {
    let mut out = Matrix::new();
    for row in matrix {
        let Some(first) = row.first() else { continue };
        match first {
            Pattern::Constructor { ctor: row_ctor, fields } if row_ctor.matches(ctor) => {
                let mut new_row = fields.clone();
                new_row.extend_from_slice(&row[1..]);
                out.push(new_row);
            }
            Pattern::Wildcard => {
                let mut new_row = vec![Pattern::Wildcard; ctor.arity()];
                new_row.extend_from_slice(&row[1..]);
                out.push(new_row);
            }
            _ => {}
        }
    }
    out
}

/// Rows whose first pattern is a wildcard, with that column dropped.
fn default_matrix(matrix: &Matrix) -> Matrix {
    matrix
        .iter()
        .filter(|row| matches!(row.first(), Some(Pattern::Wildcard)))
        .map(|row| row[1..].to_vec())
        .collect()
}

fn constructors_in_first_column(matrix: &Matrix) -> Vec<Ctor> {
    let mut seen: Vec<Ctor> = Vec::new();
    for row in matrix {
        if let Some(Pattern::Constructor { ctor, .. }) = row.first() {
            if !seen.iter().any(|c| c.matches(ctor)) {
                seen.push(ctor.clone());
            }
        }
    }
    seen
}

fn is_complete(column: &ColumnType, present: &[Ctor]) -> bool {
    match column {
        ColumnType::Finite(all) => all.iter().all(|c| present.iter().any(|p| p.matches(&c.ctor))),
        // A tuple has exactly one constructor, so seeing it once is complete.
        ColumnType::Unknown => !present.is_empty() && present.iter().all(|c| matches!(c, Ctor::Tuple(_))),
        ColumnType::Unbounded => false,
    }
}

fn missing_constructors(column: &ColumnType, present: &[Ctor]) -> Vec<Pattern> {
    match column {
        // No pattern looked at this column, so all of it is missing.
        _ if present.is_empty() => vec![Pattern::Wildcard],
        ColumnType::Finite(all) => all
            .iter()
            .filter(|c| !present.iter().any(|p| p.matches(&c.ctor)))
            .map(whole)
            .collect(),
        // Nothing useful to name for an unbounded type: `_` is the witness.
        ColumnType::Unbounded | ColumnType::Unknown => vec![Pattern::Wildcard],
    }
}

/// Column types after expanding `ctor`'s payload.
///
/// The payload's types are the column's, never the pattern's: see [`Ctor`]. A
/// sub-column typed `Unknown` can never be complete, so losing a type here
/// demands a wildcard the program does not need.
fn specialized_types(ctor: &Ctor, types: &Types, resolve: Resolver<'_>) -> Vec<ColumnType> {
    let held = match types.first() {
        Some(ColumnType::Finite(cases)) => cases.iter().find(|c| c.ctor.matches(ctor)),
        Some(ColumnType::Unbounded | ColumnType::Unknown) | None => None,
    };
    let mut out: Vec<ColumnType> = (0..ctor.arity())
        .map(|i| match held.and_then(|case| case.fields.get(i)) {
            Some(ty) => resolve(ty),
            None => ColumnType::Unknown,
        })
        .collect();
    if types.len() > 1 {
        out.extend_from_slice(&types[1..]);
    }
    out
}

/// Folds a constructor's fields back out of a witness row.
fn rebuild(witnesses: Vec<Vec<Pattern>>, ctor: &Ctor) -> Vec<Vec<Pattern>> {
    let arity = ctor.arity();
    witnesses
        .into_iter()
        .map(|w| {
            let fields = w[..arity.min(w.len())].to_vec();
            let mut row = vec![Pattern::Constructor { ctor: ctor.clone(), fields }];
            row.extend(w[arity.min(w.len())..].iter().cloned());
            row
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(name: &str, arity: usize) -> Ctor {
        let written = Written { head: name.to_string(), labels: Vec::new() };
        Ctor::Variant { name: name.to_string(), arity, written }
    }

    /// A case whose payload types are not known.
    fn case(name: &str, arity: usize) -> Case {
        Case { ctor: variant(name, arity), fields: vec![Type::Unknown; arity] }
    }

    /// A case holding one value of type `ty`.
    fn case_of(name: &str, ty: &str) -> Case {
        Case { ctor: variant(name, 1), fields: vec![Type::adt(ty)] }
    }

    fn bools() -> ColumnType {
        let of = |b| Case { ctor: Ctor::Bool(b), fields: Vec::new() };
        ColumnType::Finite(vec![of(true), of(false)])
    }

    fn pat(ctor: Ctor) -> Pattern {
        let arity = ctor.arity();
        Pattern::Constructor { ctor, fields: vec![Pattern::Wildcard; arity] }
    }

    fn three_variants() -> ColumnType {
        ColumnType::Finite(vec![case("A", 0), case("B", 1), case("C", 0)])
    }

    #[test]
    fn all_variants_covered_is_exhaustive() {
        let arms = vec![pat(variant("A", 0)), pat(variant("B", 1)), pat(variant("C", 0))];
        assert!(missing_patterns(&arms, &three_variants(), &no_types).is_empty());
    }

    #[test]
    fn a_missing_variant_is_named() {
        let arms = vec![pat(variant("A", 0)), pat(variant("C", 0))];
        let missing = missing_patterns(&arms, &three_variants(), &no_types);
        let names: Vec<String> = missing.iter().map(|p| p.to_string()).collect();
        assert_eq!(names, vec!["B(_)"], "the witness should name the uncovered variant");
    }

    #[test]
    fn several_missing_variants_are_all_named() {
        let arms = vec![pat(variant("A", 0))];
        let missing = missing_patterns(&arms, &three_variants(), &no_types);
        let mut names: Vec<String> = missing.iter().map(|p| p.to_string()).collect();
        names.sort();
        assert_eq!(names, vec!["B(_)", "C"]);
    }

    #[test]
    fn a_wildcard_covers_everything() {
        let arms = vec![Pattern::Wildcard];
        assert!(missing_patterns(&arms, &three_variants(), &no_types).is_empty());
    }

    #[test]
    fn booleans_need_both_cases() {
        let bools = bools();
        let only_true = vec![pat(Ctor::Bool(true))];
        assert_eq!(
            missing_patterns(&only_true, &bools, &no_types).iter().map(|p| p.to_string()).collect::<Vec<_>>(),
            vec!["false"]
        );

        let both = vec![pat(Ctor::Bool(true)), pat(Ctor::Bool(false))];
        assert!(missing_patterns(&both, &bools, &no_types).is_empty());
    }

    /// No finite set of integer literals covers `Int`, so a wildcard is always
    /// required however many are listed.
    #[test]
    fn literals_never_exhaust_an_unbounded_type() {
        let arms = vec![pat(Ctor::Literal("1".into())), pat(Ctor::Literal("2".into()))];
        assert!(!missing_patterns(&arms, &ColumnType::Unbounded, &no_types).is_empty());

        let with_wildcard = vec![pat(Ctor::Literal("1".into())), Pattern::Wildcard];
        assert!(missing_patterns(&with_wildcard, &ColumnType::Unbounded, &no_types).is_empty());
    }

    #[test]
    fn an_arm_after_a_wildcard_is_unreachable() {
        let arms = vec![Pattern::Wildcard, pat(variant("A", 0))];
        assert_eq!(unreachable_arms(&arms, &[], &three_variants(), &no_types), vec![1]);
    }

    #[test]
    fn a_repeated_variant_is_unreachable() {
        let arms = vec![pat(variant("A", 0)), pat(variant("B", 1)), pat(variant("A", 0))];
        assert_eq!(unreachable_arms(&arms, &[], &three_variants(), &no_types), vec![2]);
    }

    #[test]
    fn distinct_arms_are_all_reachable() {
        let arms = vec![pat(variant("A", 0)), pat(variant("B", 1)), pat(variant("C", 0))];
        assert!(unreachable_arms(&arms, &[], &three_variants(), &no_types).is_empty());
    }

    /// The bug this file was rewired to fix: a nested `match` that names every
    /// case must not demand a wildcard on top.
    #[test]
    fn a_fully_covered_nested_match_is_exhaustive() {
        // Inner = | X | Y ;  Outer = | Wrap(Inner) | Empty
        let inner = ColumnType::Finite(vec![case("X", 0), case("Y", 0)]);
        let outer = ColumnType::Finite(vec![case_of("Wrap", "Inner"), case("Empty", 0)]);
        let resolve = move |ty: &Type| {
            if *ty == Type::adt("Inner") { inner.clone() } else { ColumnType::Unknown }
        };

        let nested = |name: &str| Pattern::Constructor {
            ctor: variant("Wrap", 1),
            fields: vec![pat(variant(name, 0))],
        };
        let arms = vec![nested("X"), nested("Y"), pat(variant("Empty", 0))];

        let missing = missing_patterns(&arms, &outer, &resolve);
        assert!(missing.is_empty(), "every case is named, yet reported missing: {missing:?}");
    }

    /// The fix must not swing the other way and call an incomplete nested match
    /// exhaustive.
    #[test]
    fn an_incomplete_nested_match_is_still_reported() {
        let inner = ColumnType::Finite(vec![case("X", 0), case("Y", 0)]);
        let outer = ColumnType::Finite(vec![case_of("Wrap", "Inner"), case("Empty", 0)]);
        let resolve = move |ty: &Type| {
            if *ty == Type::adt("Inner") { inner.clone() } else { ColumnType::Unknown }
        };

        let arms = vec![
            Pattern::Constructor {
                ctor: variant("Wrap", 1),
                fields: vec![pat(variant("X", 0))],
            },
            pat(variant("Empty", 0)),
        ];
        let missing = missing_patterns(&arms, &outer, &resolve);
        assert!(!missing.is_empty(), "Wrap(Y) is uncovered but was not reported");
    }

    /// A type containing itself must not send the resolver into a loop.
    #[test]
    fn a_recursive_type_terminates() {
        let list = || ColumnType::Finite(vec![case("Nil", 0), case_of("Cons", "List")]);
        let resolve = move |ty: &Type| {
            if *ty == Type::adt("List") { list() } else { ColumnType::Unknown }
        };

        let arms = vec![pat(variant("Nil", 0)), pat(variant("Cons", 1))];
        assert!(missing_patterns(&arms, &list(), &resolve).is_empty());

        let only_nil = vec![pat(variant("Nil", 0))];
        assert!(!missing_patterns(&only_nil, &list(), &resolve).is_empty());
    }

    /// A nested pattern must not be treated as covering its whole constructor.
    #[test]
    fn a_nested_pattern_does_not_cover_its_siblings() {
        let inner_a = Pattern::Constructor {
            ctor: variant("B", 1),
            fields: vec![pat(variant("A", 0))],
        };
        let arms = vec![pat(variant("A", 0)), inner_a, pat(variant("C", 0))];
        // `B(A)` leaves the rest of `B`'s payload uncovered.
        assert!(
            !missing_patterns(&arms, &three_variants(), &no_types).is_empty(),
            "B(A) should not exhaust B"
        );
    }
}
