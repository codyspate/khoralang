//! Turning what the checker found into what a reader sees.
//!
//! Also the small translations `usefulness` needs, which live here because they
//! exist only to feed a diagnostic: exhaustiveness reports a missing pattern,
//! and a missing pattern has to be printed.

use super::*;

/// What a pattern naming `variant` tests for.
pub(crate) fn ctor_for(types: &TypeMap, variant: &VariantInfo) -> Ctor {
    // A record is written with its fields' names. A case that has them can be
    // written by position, which is shorter.
    let record = variant.name == variant.type_name && variant.labels.iter().any(|l| !l.is_empty());
    Ctor::Variant {
        name: variant.name.clone(),
        arity: variant.fields.len(),
        written: usefulness::Written {
            head: types.spelled(variant),
            labels: if record { variant.labels.clone() } else { Vec::new() },
        },
    }
}

/// The cases a value of type `ty` can be, each with its payload's types read
/// at `ty`'s own arguments.
///
/// **What reading them as declared cost**: `Err` of a `Result<A, E>` carries
/// an `E`, which has no cases, so an arm for every case of the error left
/// "`Err(_)` not covered" (errata 58). Substituting at the first level only
/// moved that one level down, to `Option<Option<Option<Int>>>`. The result is
/// whole types, so whoever expands a payload has its arguments too.
pub(crate) fn column_type(types: &TypeMap, ty: &Type) -> ColumnType {
    match ty {
        Type::Bool => ColumnType::Finite(
            [true, false].map(|b| Case { ctor: Ctor::Bool(b), fields: Vec::new() }).into(),
        ),
        // **One shape, whose elements are the question.** This answered
        // `Unknown`, "never report", so `match (a, b) { (true, true) => .. }`
        // built and stopped the program when any other pair arrived.
        Type::Tuple(items) => ColumnType::Finite(vec![Case {
            ctor: Ctor::Tuple(items.len()),
            fields: items.clone(),
        }]),
        // **Every type a literal pattern can be written for.** A `U8`, a
        // `Char` or a `Float` fell to `Unknown`, which means "never report",
        // so `255 => .., 0xFF => ..` on a byte was accepted in silence and a
        // `match` on a byte with no `_` built and stopped the program with an
        // illegal instruction when no arm matched.
        //
        // What it costs: a `U8` is finite, and a `match` that writes all 256
        // values is still told it needs a `_`. Listing them is not a program
        // anyone writes, and enumerating them would name 255 missing
        // patterns in the message for the one that is.
        Type::Int | Type::Str | Type::Fixed(_) | Type::Char | Type::Float => ColumnType::Unbounded,
        Type::Adt { name, home, args } => {
            let variants = types.variants_of(home.as_ref(), name);
            if variants.is_empty() {
                ColumnType::Unknown
            } else {
                // By the declaring module, because another type of the same
                // name may be the one `adts` holds.
                let params = types.params_of_public(name, home);
                let mapping: std::collections::HashMap<&str, Type> =
                    params.iter().map(String::as_str).zip(args.iter().cloned()).collect();
                ColumnType::Finite(
                    variants
                        .iter()
                        .map(|v| Case {
                            ctor: ctor_for(types, v),
                            fields: v
                                .fields
                                .iter()
                                .map(|f| crate::unify::substitute(f, &mapping))
                                .collect(),
                        })
                        .collect(),
                )
            }
        }
        // **Listed rather than caught by `_`**, because a `_` here is how the
        // fixed-width integers were left out: a new scalar type has to be
        // placed in one group or the other on purpose.
        Type::Unit
        | Type::Ptr
        | Type::Fn { .. }
        | Type::Var(_)
        | Type::Param(_)
        | Type::Applied { .. }
        | Type::Row { .. }
        | Type::Assoc { .. }
        | Type::Const(_)
        | Type::Never
        | Type::Unknown => ColumnType::Unknown,
    }
}

/// The type a constructor belongs to, and the constructor's own name.
///
/// Always prefer this to [`variant_name`] when looking a constructor up: the
/// name alone is ambiguous across types.
pub(crate) fn variant_case(
    resolution: &khora_hir::Resolution,
) -> Option<(Option<khora_hir::ModulePath>, String, String)> {
    match resolution {
        // The module comes along. The resolver has already decided which
        // declaration this is, and dropping that here was how two `Point`s
        // became one again three lines later.
        khora_hir::Resolution::Variant { module, type_name, name } => {
            Some((Some(module.clone()), type_name.clone(), name.clone()))
        }
        _ => None,
    }
}

/// Every semantic diagnostic for one file -- name resolution and lowering
/// errors from `khora-hir`, then type errors -- in source order.
///
/// **In source order, because the order they are found in is not one.**
/// Several passes walk hash maps, and a refused program printed its errors in
/// a different order on each run of `khora check`: four runs, four outputs,
/// for one program. Sorted by position, and stably, so two errors at one
/// span keep the order of the passes below: a lowering error before the type
/// error at the same place, because a name that did not resolve makes the type
/// error that follows it noise.
#[salsa::tracked(returns(ref))]
pub fn diagnostics(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let mut all: Vec<HirError> = khora_hir::item_map(db, file).errors.clone();
    // An import that resolved to nothing is the most useful thing to say about
    // a file full of "cannot find" errors downstream of it.
    all.extend(khora_hir::file_scope(db, file).errors.iter().cloned());
    // What the `derive` clauses asked for, before what they expanded to. A
    // `derive` that cannot be honored makes everything after it about the
    // impl the compiler wrote rather than the line the reader wrote.
    all.extend(khora_hir::derive::derived(db, file).errors.iter().cloned());
    let derives = derive::derive_report(db, file);
    all.extend(derives.errors.iter().cloned());
    for (name, body) in khora_hir::body::bodies(db, file) {
        // A refused `derive`'s body says the same thing in the expander's
        // words. `checked` has always dropped what the *checker* found in one;
        // what got out was what *lowering* found, which for a trait that is
        // not in scope is a run of `cannot resolve `Ordering::Less`` about a
        // `match` nobody wrote. See `DeriveReport::unresolved`.
        if derives.refused.contains(name) {
            continue;
        }
        all.extend(body.errors.iter().cloned());
    }
    // What lowering found in each constant's initializer, at the declaration.
    // A mention finds the same things at the same spans; the de-duplication
    // below keeps one.
    for (_, body) in khora_hir::body::const_bodies(db, file) {
        all.extend(body.errors.iter().cloned());
    }
    // The same cascade, one pass further on: `traits::check` compares the
    // expansion's signature against the trait's and finds `Ordering` on one
    // side and `Ordering` on the other, because only one of the two names
    // resolved. The `derive` clause has already been told to import the trait.
    all.extend(
        trait_errors(db, file)
            .iter()
            .filter(|e| !derives.unresolved.contains(&e.range))
            .cloned(),
    );
    all.extend(crate::queries::coherence_errors(db, file).iter().cloned());
    all.extend(shadowed_name_errors(db, file));
    all.extend(malformed_with_clause_errors(db, file));
    all.extend(row_fields_must_be_effects(db, file));
    // `with { Users }` in a function that goes on to call `users.count()` has
    // been told what to write there, whole.
    let told: Vec<String> = all.iter().filter(|e| e.message.contains("without a label")).map(|e| e.message.clone()).collect();
    all.extend(row_merge_errors(db, file).into_iter().filter(|e| {
        let named = e.message.split_once(" is an effect, not a row").map(|(name, _)| name);
        !named.is_some_and(|name| told.iter().any(|t| t.contains(&format!("names the effect {name} without"))))
    }));
    all.extend(crate::unresolved::unresolved_type_errors(db, file));
    all.extend(crate::exports::export_errors(db, file));
    all.extend(crate::imports::foreign_import_errors(db, file));
    all.extend(crate::forging::forged_capability_errors(db, file));
    all.extend(crate::forging::marker_literal_errors(db, file));
    all.extend(crate::forging::denied_capability_errors(db, file));
    all.extend(crate::forging::internal_module_errors(db, file));
    all.extend(crate::preview::marker_errors(db, file));
    all.extend(crate::unimplemented::unimplemented_function_errors(db, file));
    all.extend(entry_point_shape_errors(db, file));
    all.extend(unpinned_closure_errors(db, file));
    all.extend(assert_outside_a_test_errors(db, file));
    all.extend(check_file(db, file).iter().cloned());
    all.extend(crate::mono::handoff_errors(db, file));
    all.extend(crate::lending::lending_errors(db, file));
    all.extend(crate::constants::mention_errors(db, file));
    // **Last, and only of a file with nothing else wrong with it.** A call
    // that did not resolve leaves its arguments undecided, and saying so
    // would be a second error for that mistake, about the symptom.
    if all.is_empty() {
        if let Some(root) = khora_db::source_root(db) {
            let undetermined = crate::undetermined::undetermined_types(db, root);
            all.extend(undetermined.iter().filter(|(f, _)| *f == file).map(|(_, e)| e.clone()));
        }
    }

    // **The same sentence at the same span, twice, is one mistake.** A missing
    // `!` on a fallible call whose result is method-chained reached the
    // reporting path down two routes -- the call itself and the receiver of
    // the chain -- and printed identically twice, under `2 error(s)`. A record
    // literal did the same. Nobody can act on the second copy, and a count
    // that is not the number of things wrong is a count people stop reading.
    //
    // Here rather than in the renderer because the count is taken from this
    // list: de-duplicating at the last moment would print once and still say
    // two. Message *and* span both, so two genuinely different places that
    // deserve the same words each keep theirs.
    //
    // Order is preserved -- the passes above run in the order a reader wants
    // to read them, and the first copy is the one in the right place.
    let mut seen: std::collections::HashSet<(String, TextRange)> =
        std::collections::HashSet::new();
    all.retain(|e| seen.insert((e.message.clone(), e.range)));
    // Then by position; see the doc comment. Ties keep the passes' order.
    all.sort_by_key(|e| (e.range.start(), e.range.end()));
    all
}

/// A closure whose parameter or result type nothing decided.
///
/// **What this prevents: `khora check` passing `let f = fn x => x;` and
/// `khora build` refusing it.** Inference leaves `x` a variable when nothing
/// uses `f`, which is no obstacle to type-checking and is to compiling: a
/// closure is a function with a machine signature, and code generation has no
/// size to give a variable. It refused the program, correctly and at the right
/// place, after `khora check` had said there was nothing wrong.
///
/// A variable left in a *generic* function's closure is a type parameter by
/// now, and specialization fills it in; only an unsolved variable is
/// reported. Cost: one pass over the expressions of each checked body.
pub(crate) fn unpinned_closure_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    use khora_hir::body::Expr;

    let checked = crate::queries::checked(db, file);
    // A closure whose own annotation names no type -- `fn (s: Show) => ..` --
    // is unsolved for that reason alone, and the name has been reported
    // where it is written.
    let unnamed = crate::unresolved::unresolved_type_errors(db, file);
    let names_nothing = |range: TextRange| unnamed.iter().any(|e| range.contains_range(e.range));
    // A closure the checker already said something about -- inside it, as
    // `fn q => { ..q, x: 9 }` is told to annotate `q`, or anywhere in a call
    // it is an argument of, as `List::map(List::range(0, 3), fn i => ..)` is
    // told `List` has no `range` -- is not told a second, vaguer thing first.
    // A callee that did not resolve always leaves its closure arguments
    // unsolved, so the closure is a symptom there and not the cause.
    let already = |range: TextRange| checked.errors.iter().any(|e| range.contains_range(e.range));
    // A closure holding a name lowering could not resolve has been told about
    // that name, and its type is unsolved *because* of it -- the name has no
    // type to give. Asked by what was lowered inside the closure rather than
    // by range, so a constant it names counts: an inlined initializer's
    // expressions point at the constant's declaration, outside the closure.
    let holds_a_hole = |body: &khora_hir::body::Body, lambda| {
        body.lambda_contents(lambda)
            .any(|(_, e)| matches!(e, Expr::Unresolved(_) | Expr::Missing))
    };
    let mut found = Vec::new();
    for (name, body) in khora_hir::body::bodies(db, file) {
        let Some((_, types)) = checked.bodies.iter().find(|(n, _)| n == name) else { continue };
        for (id, expr) in body.exprs() {
            if !matches!(expr, Expr::Lambda { .. }) {
                continue;
            }
            let Type::Fn { params, ret, .. } = types.of(id) else { continue };
            if params.iter().chain(std::iter::once(&**ret)).any(|t| matches!(t, Type::Var(_)))
                && !already(body.range(id))
                && !names_nothing(body.range(id))
                && !holds_a_hole(body, id)
                && !body.exprs().any(|(call, e)| {
                    matches!(e, Expr::Call { .. })
                        && body.range(call).contains_range(body.range(id))
                        && already(body.range(call))
                })
            {
                found.push(HirError {
                    message: "the type of this closure was never pinned down; use it somewhere \
                              that decides its argument and result types"
                        .to_string(),
                    range: body.range(id),
                });
            }
        }
    }
    found
}

/// `assert` outside a `test` block.
///
/// **This was the backend's, and so it was invisible to `khora check` and
/// reported against the wrong file.** `lower/failure.rs` refuses it, and
/// deliberately -- the comment there says the rule is "bounded here rather
/// than in the checker so that the bend is impossible to reach from ordinary
/// code", which is a good argument about where the rule is *enforced* and not
/// about where it is *reported*. The backend keeps its refusal as a backstop.
///
/// Reporting it there cost two things. `khora check` passed a program that
/// `khora build` refuses, which is the split this repository has closed twice.
/// And the error arrived pointing at `std/clock_native.kh:4`, at a `//!`
/// comment, because a `HirError` carries a range and no file and
/// `report_build_errors` renders anything without per-file diagnostics against
/// whichever input sorted first.
///
/// `scripts/backend-rules.txt` states the rule this follows: a refusal a
/// program passing `khora check` can reach belongs in `khora-types`, where the
/// editor can show it. It had never been asked, because the check that asks
/// read `.fail(` calls one line at a time and this message wraps. Roadmap 16.
///
/// **The builtin is a call code generation writes itself, and nothing else
/// named `assert` is.** Deciding by the callee's *text* refused a program's
/// own `fn assert(b: Bool) -> Int raises Oops` called from `main`, as the test
/// builtin, while the backend -- which lets a function somebody wrote win over
/// one it implements -- would have compiled the call. Both ask the same
/// question: what the call resolves to, and whether that function has a body
/// ([`is_the_builtin`]). A program's own bodiless `fn assert(condition:
/// Bool);` is the builtin, here as there.
///
/// Every named body is asked, methods included, because the backend refuses
/// the builtin in a method as it does in a function, and a constant another
/// module may use is one of its functions. A `test` or `bench` body
/// is not asked: the backend does not refuse it there.
pub(crate) fn assert_outside_a_test_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    use khora_hir::body::Expr;

    let mut found = Vec::new();
    for (owner, body) in khora_hir::body::emitted_bodies(db, file) {
        if khora_hir::is_test(owner) {
            continue;
        }
        for (call, expr) in body.exprs() {
            let Expr::Call { callee, args } = expr else { continue };
            let Expr::Path(khora_hir::Resolution::Item { module, name, kind }) = body.expr(*callee)
            else {
                continue;
            };
            let arity = match (kind, name.as_str()) {
                (khora_hir::ItemKind::Function, "assert") => 1,
                (khora_hir::ItemKind::Function, "assert_that") => 2,
                _ => continue,
            };
            if args.len() != arity || !is_the_builtin(db, file, module, name) {
                continue;
            }
            found.push(HirError {
                message: format!(
                    "`{name}` is only allowed inside a `test` block; elsewhere, \
                     `raise` says the same thing and says where it goes"
                ),
                range: body.range(call),
            });
        }
    }
    found
}

/// Whether the function `module::name`, as `file` spells it, is one code
/// generation lowers itself: one declared without a body.
///
/// The backend's test is that no Khora body defines the symbol, so a function
/// somebody wrote wins over the one it implements. This is the same test read
/// from the declaration rather than from the emitted functions. An alias is
/// followed to the name the declaring module gives it.
fn is_the_builtin(db: &dyn Db, file: SourceFile, module: &khora_hir::ModulePath, name: &str) -> bool {
    let here = khora_hir::item_map(db, file).module.as_ref() == Some(module);
    let (home, declared) = if here {
        (Some(file), name.to_string())
    } else {
        let declared = khora_hir::file_scope(db, file)
            .origin(name)
            .map_or_else(|| name.to_string(), |o| o.name.clone());
        let home = khora_db::source_root(db)
            .and_then(|root| khora_hir::module_graph(db, root).file(module));
        (home, declared)
    };
    // No file is a module that did not resolve, which has been reported.
    let Some(home) = home else { return false };
    khora_db::parse(db, home).source_file().decls().any(|decl| match decl {
        ast::Decl::Fn(f) => {
            f.body().is_none() && f.name().and_then(|n| n.ident()).is_some_and(|n| n == declared)
        }
        _ => false,
    })
}

/// What a `main` may not be.
///
/// **These were the backend's, and the backend runs after `khora check` has
/// said the program is fine.** So `fn main(x: Int) -> () {}` -- three lines --
/// checked clean and then failed to build, and the language server stayed
/// green on a program that cannot compile. That is a check/build split, which
/// this repository has closed twice before; it reopened because a `Signature`
/// carries no span, so the checks lived where the spans had already been
/// dropped and reported at offset zero of the first file in the program.
///
/// Here there is a syntax tree, so the error lands on the parameter list the
/// author wrote. Every function named `main` is checked rather than only the
/// one the backend will pick as the entry point: a `main` with parameters is
/// wrong whichever program it belongs to, and `src/bin` means a package has
/// several. Whether a package has a `main` *at all* stays with the backend,
/// because a library correctly has none. Roadmap 16.5.
pub(crate) fn entry_point_shape_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let mut found = Vec::new();
    for decl in khora_db::parse(db, file).source_file().decls() {
        let ast::Decl::Fn(f) = decl else { continue };
        let Some(name) = f.name().and_then(|n| n.ident()) else { continue };
        if name != "main" {
            continue;
        }

        // **Only a `main` that will be run.** A library's `main` -- in
        // `src/cli.kh`, say -- is an ordinary function that `misplaced-main`
        // warns about, and `khora build --lib` builds it; refusing what it
        // returns refused a library that builds.
        let entry = khora_hir::could_be_entry_point(db, file);

        // `main` is what the program runs, so a `main` with nothing to run is
        // not a signature written ahead of its body: it is a program that
        // cannot start. Reported here because code generation reports it as
        // "this package has no `main` function", which is false, against no
        // file.
        if entry && f.body().is_none() {
            found.push(HirError {
                message: "`main` is declared without a body, so there is nothing to run"
                    .to_string(),
                range: f.syntax().text_range(),
            });
        }

        // The exit status is the only thing a returned value can become, and
        // a process status is a number.
        if let Some(written) = f.return_type().filter(|_| entry) {
            let ret = crate::type_map(db, file).signatures.get("main").map(|s| s.ret.clone());
            // `Unknown` is a type that did not resolve, which is reported
            // where it is written.
            if let Some(other) = ret.filter(|t| !matches!(t, Type::Int | Type::Unit | Type::Unknown)) {
                found.push(HirError {
                    message: format!(
                        "`main` returns `{other}`, but an entry point must return `Int` or \
                         `()`: what `main` returns becomes the process's exit status"
                    ),
                    range: written.syntax().text_range(),
                });
            }
        }
        if let Some(params) = f.params() {
            if params.params().next().is_some() {
                found.push(HirError {
                    message: "`main` cannot take parameters yet; command-line arguments \
                              arrive with the standard library"
                        .to_string(),
                    range: params.syntax().text_range(),
                });
            }
        }

        // An entry point is where capabilities are installed, not asked for:
        // nothing calls `main`, so a `with` clause on it names something no
        // caller exists to supply.
        //
        // **The message names them**, which is the half worth being careful
        // about. The backend's version of this refusal has a test asserting it
        // says `ledger` rather than "a capability", because the error it
        // replaced was LLVM's "Incorrect number of arguments passed to called
        // function!" reported as a compiler bug -- a true sentence about the
        // wrong program. Moving the check earlier must not lose what made the
        // later one worth having.
        if let Some(clause) = f.with_clause() {
            let named: Vec<String> = match clause.row() {
                Some(ast::Type::Record(row)) => row
                    .fields()
                    .filter_map(|field| field.name().and_then(|n| n.ident()))
                    .map(|name| format!("`{name}`"))
                    .collect(),
                _ => Vec::new(),
            };
            let (wanted, them) = match named.len() {
                0 => ("capabilities".to_string(), "them"),
                1 => (named[0].clone(), "it"),
                n => (format!("{} and {}", named[..n - 1].join(", "), named[n - 1]), "them"),
            };
            let message = match entry {
                true => format!(
                    "`main` requires {wanted}, and nothing calls `main` to supply {them}. An \
                     entry point installs its capabilities rather than asking for them: \
                     wrap the body in a `with {{ .. }}` block"
                ),
                // A real one is refused there as well.
                false => format!("`main` requires {wanted}, and {}", khora_hir::NOT_A_PROGRAMS_MAIN),
            };
            found.push(HirError {
                message,
                range: clause.syntax().text_range(),
            });
        }
    }
    found
}

/// A `row` whose fields are not capabilities.
///
/// **This is the reason a row is its own declaration.** `type Deps = { db: Db }`
/// could have been reused in `with` position and spliced, and nothing could
/// then have asked whether `Db` was an effect -- a record's fields are ordinary
/// types and `{ db: Int }` is a perfectly good record. A row is not: every
/// entry is a capability, so `row Deps = { db: Int }` is refused here rather
/// than becoming a requirement no handler can satisfy and failing at each call
/// site with a message about `Int`.
///
/// A field whose type resolves to nothing is left alone; that is
/// [`crate::unresolved::unresolved_type_errors`]'s to report, and saying it
/// twice helps nobody.
pub(crate) fn row_fields_must_be_effects(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let items = khora_hir::item_map(db, file);
    let scope = khora_hir::file_scope(db, file);
    let kind_of = |name: &str| -> Option<khora_hir::ItemKind> {
        items
            .items
            .iter()
            .find(|i| i.name == name)
            .map(|i| i.kind)
            .or_else(|| scope.origins.iter().find(|o| o.local == name).map(|o| o.kind))
    };

    let mut found = Vec::new();
    for decl in khora_db::parse(db, file).source_file().decls() {
        let ast::Decl::Row(r) = decl else { continue };
        let Some(body) = r.definition() else { continue };
        for field in body.fields() {
            let (Some(label), Some(ast::Type::Path(p))) = (
                field.name().and_then(|n| n.ident()),
                field.ty(),
            ) else {
                continue;
            };
            let Some(name) = p.path().map(|path| path.text_path()) else { continue };
            // A builtin is declared nowhere, so `kind_of` cannot see it and
            // `row Deps = { count: Int }` would have passed in silence.
            let described = match kind_of(&name) {
                Some(khora_hir::ItemKind::Effect) => continue,
                Some(other) => other.describe(),
                None if crate::COMPILER_KNOWN.contains(&name.as_str()) => "built-in type",
                // Unresolved is somebody else's error.
                None => continue,
            };
            found.push(HirError {
                message: format!(
                    "`{label}: {name}` is not a capability: a `row` names the effects a \
                     function requires, and `{name}` is a {described}. Every field of a row \
                     is something a `with` block supplies a handler for"
                ),
                range: field.syntax().text_range(),
            });
        }
    }
    found
}

/// What is merged into a row, `{ Deps | users: Users }`, and is not a row, or
/// does not fit with the rest of it.
///
/// **Each of these was read as the row's open end**, so the function compiled
/// and every caller was told that it "expected `Mail`, found `{}`". A label
/// given twice kept the first type and dropped the other without a word.
///
/// What it leaves: a name that resolves to nothing is reported as that, and
/// `Self::Effects` is the implementing type's to say.
pub(crate) fn row_merge_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let homes = crate::type_homes(db, file);
    let parsed = khora_db::parse(db, file);
    let mut found = Vec::new();
    for record in parsed.syntax().descendants().filter_map(ast::RecordType::cast) {
        let Some(tail) = record.row_tail() else { continue };
        // Only where a row of capabilities is written. A type argument's may
        // be one of failures, and `disagreement` has the words for those.
        let place = record.syntax().parent().map(|p| p.kind());
        let of_a_row = place == Some(khora_syntax::SyntaxKind::ROW_DECL);
        let of_raises = place == Some(khora_syntax::SyntaxKind::RAISES_CLAUSE);
        if !of_a_row && !of_raises && place != Some(khora_syntax::SyntaxKind::WITH_CLAUSE) {
            continue;
        }
        // Each label with its type and the `row` it came from.
        let mut held: Vec<(String, Type, Option<String>)> = Vec::new();
        let mut open: Option<String> = None;
        for merged in tail.types() {
            let ast::Type::Path(path) = &merged else { continue };
            let range = merged.syntax().text_range();
            // Only the first is kept, so a function would promise to pass on
            // what `'b` stands for and tell its callers nothing of it.
            // `Self::Effects` is an open end too.
            let written = path.path().map(|p| p.text_path());
            let projection = || written.clone().filter(|n| n.contains("::") && homes.row(n).is_none() && homes.of(n).is_none());
            if let Some(name) = path.row_var().map(|v| v.to_string()).or_else(projection) {
                match &open {
                    Some(first) if *first != name => found.push(HirError {
                        message: format!(
                            "a row has one open end, and this one has `{first}` and `{name}`. Keep one of them"
                        ),
                        range,
                    }),
                    _ => open = Some(name),
                }
                continue;
            }
            let Some(name) = written else { continue };
            if let Some(fields) = homes.row(&name) {
                if of_raises {
                    found.push(HirError {
                        message: format!(
                            "`{name}` is a `row`, which lists capabilities, and `raises` names failures. Write it in \
                             a `with` clause"
                        ),
                        range,
                    });
                    continue;
                }
                if of_a_row {
                    let own = record.syntax().parent().and_then(ast::RowDecl::cast).and_then(|r| r.name()?.ident());
                    let own = own.unwrap_or_default();
                    found.push(HirError {
                        message: format!(
                            "a `row` lists its capabilities one by one and cannot include another. Write out what \
                             `{name}` has, or name both rows where they are needed, as `with {{ {own} | {name} }}`"
                        ),
                        range,
                    });
                    continue;
                }
                held.extend(fields.iter().map(|(label, ty)| (label.clone(), ty.clone(), Some(name.clone()))));
                continue;
            }
            let named = homes.of(&name).filter(|_| !homes.is_trait(&name) && !of_raises);
            let Some((home, declared)) = named else { continue };
            let is_effect = khora_db::source_root(db)
                .and_then(|root| khora_hir::module_graph(db, root).file(&home))
                .or_else(|| (khora_hir::item_map(db, file).module.as_ref() == Some(&home)).then_some(file))
                .and_then(|source| khora_hir::item_map(db, source).item(&declared).map(|i| i.kind))
                .is_some_and(|kind| kind == khora_hir::ItemKind::Effect);
            let message = match is_effect {
                true => format!(
                    "`{name}` is an effect, not a row: a capability is asked for under a label. Write `{}: {name}`",
                    crate::check::calls::lowercase_start(&name)
                ),
                false => format!(
                    "`{name}` is a type, not a row, so it names no capabilities. Write each one as `label: Effect`, \
                     or name a `row`"
                ),
            };
            found.push(HirError { message, range });
        }
        for field in record.fields().chain(tail.fields()) {
            let Some(label) = field.name().and_then(|n| n.ident()) else { continue };
            held.push((label, crate::type_of_syntax(field.ty().as_ref(), &[], homes), None));
        }
        for (at, (label, ty, from)) in held.iter().enumerate() {
            let first = held[..at].iter().find(|(l, t, _)| l == label && t != ty);
            let Some((_, other, first_from)) = first else { continue };
            let said = |ty: &Type, from: &Option<String>| match from {
                Some(row) => format!("`{ty}` from `{row}`"),
                None => format!("`{ty}`"),
            };
            found.push(HirError {
                message: format!(
                    "this row has `{label}` twice, as {} and as {}. Give one of them another label",
                    said(other, first_from),
                    said(ty, from)
                ),
                range: record.syntax().text_range(),
            });
        }
    }
    found
}

/// A `with` clause that names a type rather than a row.
///
/// **A capability is supplied under a label**, so a `with` clause wants
/// `{ name: Type }` or a row variable. `row_of_syntax` shares its fallback arm
/// with `raises`, and that arm labels an entry after its own type -- right for
/// `raises DbError`, and for `with` it produces an entry whose label is the
/// type as written.
///
/// When the type is a bare name that is writable: `with Ledger` becomes an
/// entry called `Ledger`, and `with { Ledger: handler }` supplies it.
/// Unconventional, since capabilities are lowercase by habit, but not wrong.
///
/// When it is a *path* it is not writable by anybody. `with Self::Effects` --
/// the shape somebody writing a `Stream` reaches for first -- becomes an entry
/// labeled `Self::Effects`, and no `with` block can name it. The call site
/// says so now (`check.rs`, `Clause::label_is_well_formed`), but only for the
/// callee; a function declaring one is the mistake itself and is reported here,
/// against the clause, whether or not anybody calls it.
///
/// **Both this and the call-site message exist, and neither is redundant.**
/// This one fires against the declaration, so it is what the author of the bad
/// clause sees. The call-site one fires in whichever file *calls* it, which is
/// where the declaration is somebody else's and this error is not in view.
///
/// `docs/design/effect-survey.md` 3.4 has how this was found.
pub(crate) fn malformed_with_clause_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let parsed = khora_db::parse(db, file);
    let homes = crate::type_homes(db, file);
    let mut found = Vec::new();
    for decl in parsed.source_file().decls() {
        // **Every type parameter anywhere in the declaration**, so that
        // `with S::Effects` is recognized as an associated item rather than a
        // two-segment path nobody declared. Deliberately an over-approximation,
        // the same one `unresolved_type_errors` makes: a method's `T` counts
        // for its sibling, which can only ever make this report less.
        let mut params: HashSet<String> = HashSet::new();
        params.insert("Self".to_string());
        for param in decl.syntax().descendants().filter(|n| n.kind() == khora_syntax::SyntaxKind::TYPE_PARAM) {
            let Some(param) = ast::TypeParam::cast(param) else { continue };
            if let Some(name) = param.name().and_then(|n| n.ident()) {
                params.insert(name);
            }
        }
        for node in decl.syntax().descendants() {
            let Some(clause) = ast::WithClause::cast(node) else { continue };
            let Some(ast::Type::Path(path_type)) = clause.row() else { continue };
            // `with 'r` is the whole row and is exactly right.
            if path_type.row_var().is_some() {
                continue;
            }
            let Some(path) = path_type.path() else { continue };
            if path.segments().count() <= 1 {
                continue;
            }
            let written = path.text_path();
            // `with Deps` where `Deps` is a `row` declaration is the whole
            // point of the feature: the fields are spliced in.
            if homes.row(&written).is_some() {
                continue;
            }
            // `Self::Effects`, or `S::Effects` for a type parameter `S`: an
            // associated item, which is how a trait says that its
            // implementations decide what it requires. Opaque, not malformed.
            let mut segments = path.segments().filter_map(|s| s.ident());
            if let (Some(first), Some(_), None) =
                (segments.next(), segments.next(), segments.next())
            {
                if params.contains(&first) {
                    continue;
                }
            }
            let segments: Vec<String> = path.segments().filter_map(|s| s.ident()).collect();
            // `with { name: Effects }` is good advice for `m::Ledger` and bad
            // advice for `Self::Effects`, where the last segment is an
            // associated type and not an effect at all.
            let fix = match segments.first().map(String::as_str) {
                Some("Self") => "Give it a label: `with { name: Type }`".to_string(),
                _ => format!(
                    "Give it a label: `with {{ name: {} }}`",
                    segments.last().cloned().unwrap_or_default()
                ),
            };
            found.push(HirError {
                message: format!(
                    "`with {written}` names a type, not a row. A capability is supplied under \
                     a label, so this asks for one called `{written}`, which no `with` block \
                     can write. {fix}"
                ),
                range: clause.syntax().text_range(),
            });
        }
    }
    found
}

/// Refuses a declaration that takes a name the compiler already means.
///
/// Reported against the declaration rather than against a use, because the use
/// is not the mistake and there may be no use at all — a `type Array` that is
/// never mentioned still produces one with the runtime's array layout the
/// moment somebody does mention it.
///
/// Refusing is the blunt answer and it is deliberately blunt. What the phase
/// asked for is that a lookalike receive no privilege, which wants a type to
/// know the declaration it came from; a `Type::Adt` knows a `String` and
/// nothing else, so there is no way to tell the two apart downstream. Between
/// a program that is refused with a reason and a program that corrupts memory,
/// the choice is not close — and the restriction lifts by itself once identity
/// is real.
pub(crate) fn shadowed_name_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let mut found = Vec::new();
    for decl in khora_db::parse(db, file).source_file().decls() {
        let ast::Decl::Type(t) = decl else { continue };
        // No right-hand side is a declaration of the builtin rather than a
        // competing definition of it. See `collides_with_a_builtin`.
        if t.definition().is_none() {
            continue;
        }
        let Some(name) = t.name().and_then(|n| n.ident()) else { continue };
        if !collides_with_a_builtin(&name) {
            continue;
        }
        found.push(HirError {
            message: format!(
                "`{name}` is a name the compiler already means, so this definition would \
                 be ignored in favor of the built-in one — and the value would still be \
                 given the built-in's layout, which is memory corruption rather than a \
                 shadowed name. Rename it, or drop the `=` to declare the built-in \
                 instead"
            ),
            range: t.syntax().text_range(),
        });
    }
    found
}

/// Whether `==` on this type has to go through an `Eq` impl.
///
/// The scalars compare with one instruction and `String` by its bytes, so those
/// are primitive. Everything with a shape needs a decision about what equality
/// *means* for it, and the type is the only thing that can make it.
///
/// A type still being inferred is not asked: whatever it turns out to be, the
/// question is answered where it is answered, and guessing here would report
/// against whichever expression happened to be visited first.
pub(crate) fn needs_an_eq_impl(ty: &Type) -> bool {
    !matches!(
        ty,
        Type::Int
            | Type::Fixed(_)
            | Type::Float
            | Type::Bool
            | Type::Str
            | Type::Unit
            | Type::Var(_)
            | Type::Never
            | Type::Unknown
    )
}

/// Whether `<` on this type has to go through an `Ord` impl.
///
/// Nearly [`needs_an_eq_impl`], and `String` is the difference. Two strings
/// compare for *equality* by their bytes, which is one runtime call and the
/// only answer anybody wants; which of them comes *first* is a different
/// question with several defensible answers — bytes, code points, a locale —
/// and the one a program means belongs in an impl it can read.
pub(crate) fn needs_an_ord_impl(ty: &Type) -> bool {
    matches!(ty, Type::Str) || needs_an_eq_impl(ty)
}

/// Whether `ty` is `std::decimal`'s `Decimal`, whose `+`, `-` and `*` are its
/// methods.
///
/// **By home, not by name.** A program's own `type Decimal` is a different
/// type with no promise of an `add`, and an operator on it is the ordinary
/// "expected `Int`" refusal, as for any other record.
pub(crate) fn is_std_decimal(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Adt { name, home: Some(home), args }
            if name == "Decimal" && args.is_empty() && home.segments() == ["std", "decimal"]
    )
}
