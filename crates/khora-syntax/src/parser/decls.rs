//! Declaration grammar: modules, imports, types, functions and top-level lets.

use super::exprs::{block, expr};
use super::patterns::pattern;
use super::types::{
    bounds, effect_clauses, field, name, name_ref, path, record_type, type_, type_params,
    variant_type, FieldOwner,
};
use super::Parser;
use crate::kind::SyntaxKind::*;
use text_size::TextRange;

pub(super) fn source_file_contents(p: &mut Parser<'_>) {
    // `module` must come first, but accepting it out of order here and
    // diagnosing it later gives better editor behavior than bailing out.
    while !p.at(EOF) {
        if !p.tick() {
            break;
        }
        declaration(p);
    }
}

/// Declaration position is where `context`, `test`, `bench`, `derive`,
/// `extern` and `unstable` are keywords.
///
/// Nothing is given up by recognizing them here: no declaration may begin with
/// a bare identifier, so an `IDENT` in this position is either one of these
/// words or a syntax error either way.
fn declaration(p: &mut Parser<'_>) {
    match p.current() {
        MODULE_KW => module_decl(p),
        IMPORT_KW => import_decl(p),
        TYPE_KW => type_decl(p),
        TRAIT_KW => trait_decl(p),
        IMPL_KW => impl_decl(p),
        EFFECT_KW => effect_decl(p),
        FN_KW => fn_decl(p),
        CONST_KW => const_decl(p),
        // A `let` here is almost always a constant written with the word for a
        // local binding. Saying so beats "expected a declaration", which is
        // true and unhelpful.
        LET_KW => {
            p.error("a binding at module level is a `const`, not a `let`");
            const_decl(p);
        }
        IDENT if p.at_contextual(CONTEXT_KW) => context_decl(p),
        IDENT if p.at_contextual(ROW_KW) => row_decl(p),
        IDENT if p.at_contextual(TEST_KW) || p.at_contextual(BENCH_KW) => test_decl(p),
        IDENT if p.at_contextual(EXTERN_KW) => fn_decl(p),
        IDENT if p.at_contextual(DERIVE_KW) => type_decl(p),
        IDENT if p.at_contextual(UNSTABLE_KW) => {
            if p.nth_at(1, PUB_KW) {
                // Recovery keeps the declaration: the word is consumed as an
                // error, and the `pub ..` after it parses as written.
                p.err_and_bump(
                    "`unstable` comes after `pub`, in the place `extern` takes: write \
                     `pub unstable fn ..`",
                );
                declaration(p);
            } else {
                marked_declaration(p, 1);
            }
        }
        PUB_KW if p.nth_at_contextual(1, UNSTABLE_KW) => marked_declaration(p, 2),
        PUB_KW => match p.nth(1) {
            TYPE_KW => type_decl(p),
            TRAIT_KW => trait_decl(p),
            EFFECT_KW => effect_decl(p),
            FN_KW => fn_decl(p),
            CONST_KW => const_decl(p),
            LET_KW => {
                p.error("a binding at module level is a `const`, not a `let`");
                const_decl(p);
            }
            IDENT if p.nth_at_contextual(1, CONTEXT_KW) => context_decl(p),
            IDENT if p.nth_at_contextual(1, ROW_KW) => row_decl(p),
            IDENT if p.nth_at_contextual(1, EXTERN_KW) => fn_decl(p),
            // **The `pub` is consumed before recovering, and that is the
            // whole fix.** `err_recover` skips to the next declaration
            // start, and `PUB_KW` *is* one -- so it stopped where it stood,
            // consumed nothing, and the file loop came round on the same
            // token until `STEP_LIMIT` broke it. Every remaining token was
            // then left unconsumed, so a trailing `pub`, or a `pub impl`,
            // truncated the tree from that point on.
            //
            // Bumping first guarantees progress; recovery then lands on the
            // declaration after this one rather than on this one.
            //
            // Found by the generated-input suite,
            // `khora-syntax/tests/parser_properties.rs`.
            _ => {
                let m = p.start();
                p.error(
                    "expected `type`, `trait`, `effect`, `context`, `fn`, `extern` or \
                     `const` after `pub`",
                );
                p.bump(PUB_KW);
                while !p.at(EOF) && !p.at_decl_start() {
                    p.bump_any();
                }
                m.complete(p, ERROR);
            }
        },
        SEMICOLON => p.err_and_bump("stray `;`"),
        // The word this keyword used to be. It is an ordinary identifier now,
        // so the default error is "expected a declaration" — true, unhelpful,
        // and pointing at the one place a reader with older Khora in front of
        // them will not think to look. `docs/design/keywords.md` records the
        // rename and why it went both ways.
        IDENT if p.nth_text(0) == "export" => {
            p.error("`export` is spelled `pub`");
            p.bump_any();
            declaration(p);
        }
        // **A word from another language, in the position it would hold
        // there.** `struct Point { .. }` is not a typo -- it is somebody
        // writing the language they already know -- and "expected a
        // declaration" is true, unhelpful, and gives them nothing to search
        // for. Naming the Khora spelling turns a wall into a redirection.
        //
        // Only in declaration position, so a binding called `class` is an
        // ordinary identifier everywhere else.
        IDENT if instead_of(p.nth_text(0)).is_some() => {
            let said = instead_of(p.nth_text(0)).expect("just matched");
            p.error(said.to_string());
            p.bump_any();
            declaration(p);
        }
        _ => p.err_recover("expected a declaration", Parser::at_decl_start),
    }
}

/// A declaration whose `pub? unstable` has been seen but not consumed: `n` is
/// how many tokens those are, and what follows them decides which rule runs.
///
/// Each rule then eats the marker itself, after its own `pub`, so the word
/// lands inside the declaration's node -- where a reader of the tree asks for
/// it -- and not beside it.
fn marked_declaration(p: &mut Parser<'_>, n: usize) {
    match p.nth(n) {
        TYPE_KW => type_decl(p),
        TRAIT_KW => trait_decl(p),
        EFFECT_KW => effect_decl(p),
        FN_KW => fn_decl(p),
        CONST_KW => const_decl(p),
        IDENT if p.nth_at_contextual(n, CONTEXT_KW) => context_decl(p),
        IDENT if p.nth_at_contextual(n, ROW_KW) => row_decl(p),
        IDENT if p.nth_at_contextual(n, EXTERN_KW) => fn_decl(p),
        // Consumed before recovering, for the reason the `pub` arm below
        // gives: `unstable` is a declaration start, so recovery would stop on
        // it and the file loop would come round on the same token.
        _ => {
            let m = p.start();
            p.error(
                "`unstable` marks a declaration other packages can name: a `fn`, `type`, \
                 `trait`, `effect`, `const`, `context` or `row`",
            );
            p.eat(PUB_KW);
            p.bump_contextual(UNSTABLE_KW);
            while !p.at(EOF) && !p.at_decl_start() {
                p.bump_any();
            }
            m.complete(p, ERROR);
        }
    }
}

/// The `unstable` after a declaration's `pub`, if it is there.
fn unstable_marker(p: &mut Parser<'_>) {
    if p.at_contextual(UNSTABLE_KW) {
        p.bump_contextual(UNSTABLE_KW);
    }
}

/// What to say about a declaration keyword from another language.
///
/// **One sentence each, rather than a shared template.** The template written
/// first produced *"Khora has no `async`: every function may suspend, so there
/// is no separate color for one that does, so write `fn`"* -- two `so`s, and
/// an instruction that did not follow from the reason. The reason and the
/// instruction are different shapes for different words, so each writes its
/// own.
///
/// The reason is the half worth having. Somebody who typed `struct` knows what
/// they meant; what they need is to learn that Khora declares every shape with
/// one word, so they stop looking for the other one.
fn instead_of(written: &str) -> Option<&'static str> {
    Some(match written {
        "struct" | "class" | "record" => {
            "Khora has no `struct`. One word declares every shape: a record is \
             `type Point = { x: Int }`"
        }
        "enum" | "union" => {
            "Khora has no `enum`. A variant type uses the same word as a record: \
             `type Color = | Red | Green`"
        }
        "interface" | "protocol" => {
            "Khora has no `interface`. A set of operations a type can implement is a `trait`"
        }
        "func" | "function" | "def" | "fun" => "A function is declared with `fn`",
        "var" | "val" => {
            "Khora has no `var`. A binding inside a function is `let`; at module level it is \
             `const`"
        }
        "namespace" | "package" => {
            "Khora has no `namespace`. A file says which module it is on its first line, as \
             `module app::main;`"
        }
        "async" => {
            "Khora has no `async`. Every function may suspend, so there is nothing to mark \
             and no second color of function to call it from"
        }
        _ => return None,
    })
}

fn module_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(MODULE_KW);
    path(p);
    p.expect_semicolon();
    m.complete(p, MODULE_DECL);
}

/// `import a::b::{X, Y as Z};`
///
/// **`import a::b::*;` is refused**, with the braced form to write instead,
/// because a glob was the one import whose collisions nothing in the source
/// spells: two modules exporting one name could only be seen by reading both.
/// It is still parsed into an `IMPORT_GLOB` node, so the error is one
/// diagnostic and the rest of the file parses as written.
fn import_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(IMPORT_KW);
    let from = p.current_range().start();
    path(p);
    if p.at(COLON_COLON) && p.nth_at(1, L_BRACE) {
        p.bump(COLON_COLON);
        import_list(p);
    } else if p.at(COLON_COLON) && p.nth_at(1, STAR) {
        let module = p.slice(TextRange::new(from, p.current_range().start()));
        let glob = p.start();
        let at = p.current_range();
        p.bump(COLON_COLON);
        let at = at.cover(p.current_range());
        p.bump(STAR);
        glob.complete(p, IMPORT_GLOB);
        p.error_at(
            at,
            format!(
                "glob imports are not part of Khora. Name what this file uses: \
                 `import {}::{{A, B}};`",
                module.trim()
            ),
        );
    } else {
        p.error("expected `::{...}` after the module path");
    }
    p.expect_semicolon();
    m.complete(p, IMPORT_DECL);
}

fn import_list(p: &mut Parser<'_>) {
    let m = p.start();
    let brace = p.open(L_BRACE);
    while !p.at(R_BRACE) && !p.at(EOF) {
        if !p.tick() {
            break;
        }
        let item = p.start();
        name(p);
        if p.eat(AS_KW) {
            name(p);
        }
        item.complete(p, IMPORT_ITEM);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.close(R_BRACE, brace);
    m.complete(p, IMPORT_LIST);
}

/// `DeriveClause? export? type Name<Params>? ( "=" TypeDef )? ";"`
///
/// The right-hand side is optional: the standard library declares opaque types
/// such as `pub type Effect<+A, -R, +E>;` whose representation is compiler
/// internal.
///
/// The `derive` clause lives *inside* the `TYPE_DECL` rather than beside it.
/// It has no meaning apart from the type it introduces, and a reader of the
/// tree that asks a type what it derives should not have to look at what came
/// before it in the file.
fn type_decl(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_contextual(DERIVE_KW) {
        derive_clause(p);
    }
    p.eat(PUB_KW);
    unstable_marker(p);
    // Reached only through the `derive` arm above: every other caller checked
    // for `type` first. A `derive` in front of anything else is the mistake
    // worth naming, and naming it here — rather than letting the clause be
    // parsed as a call expression somewhere downstream — is the difference
    // between one sentence and a cascade.
    if !p.at(TYPE_KW) {
        p.err_recover(
            "`derive(..)` introduces a `type` declaration; write it on the line \
             directly above `type`, or delete it",
            Parser::at_decl_start,
        );
        m.complete(p, TYPE_DECL);
        return;
    }
    p.bump(TYPE_KW);
    name(p);
    if p.at(LT) {
        type_params(p);
    }
    if p.eat(EQ) {
        // `type Port = pub Int;` opens a newtype's one field to other modules.
        // A record opens its fields one at a time and a variant's payloads are
        // always public, so on either of those the word would do nothing.
        if p.at(PUB_KW) && p.nth_at(1, L_BRACE) {
            p.err_and_bump(
                "a record's fields are opened one at a time: write `pub` before each \
                 field that other modules may use, as in `{ pub x: Int }`",
            );
        } else if p.at(PUB_KW) && p.nth_at(1, PIPE) {
            p.err_and_bump(
                "a case's payload is always public, because matching on it is how a \
                 variant is used. Delete the `pub`",
            );
        } else {
            p.eat(PUB_KW);
        }
        if p.at(PIPE) {
            variant_type(p);
        } else {
            p.declaring_record = p.at(L_BRACE);
            type_(p);
            p.declaring_record = false;
        }
    }
    p.expect_semicolon();
    m.complete(p, TYPE_DECL);
}

/// `derive "(" Name ( "," Name )* ","? ")"`
///
/// Rust's word and Rust's argument list, minus the `#[..]` around it: Khora has
/// no attribute syntax, and inventing one so that a single feature could be
/// spelled the way Rust spells it would be a whole grammar for one word. What
/// is left is the part a Rust reader actually recognizes — `derive(Eq, Ord)`
/// sitting on its own line above the declaration.
///
/// Which traits may appear is not a grammar question. `derive(Frobnicate)`
/// parses; it is refused later, by the pass that knows what can be derived and
/// can say so in a sentence.
fn derive_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump_contextual(DERIVE_KW);
    let paren = p.open(L_PAREN);
    if paren.is_some() {
        while !p.at(R_PAREN) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            if !p.at(IDENT) {
                p.error("expected the name of a trait to derive, as `derive(Eq, Ord)`");
                break;
            }
            name_ref(p);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.close(R_PAREN, paren);
    }
    m.complete(p, DERIVE_CLAUSE);
}

/// `pub? trait Name<Params>? (":" Bounds)? "{" TraitItem* "}"`
///
/// Rust's spelling, per `docs/design/typeclasses.md`: the concept is Rust's
/// trait, so it gets Rust's word rather than Haskell's `class`, which means
/// something else entirely in two of the three languages the audience arrives
/// from.
fn trait_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.eat(PUB_KW);
    unstable_marker(p);
    p.bump(TRAIT_KW);
    name(p);
    if p.at(LT) {
        type_params(p);
    }
    // Supertraits: `trait Ord: Eq`.
    if p.eat(COLON) {
        bounds(p);
    }
    trait_body(p);
    m.complete(p, TRAIT_DECL);
}

/// `impl Trait for Type "{" .. "}"`, or `impl Type "{" .. "}"`.
///
/// Without `for` the block declares the type's *own* methods, needing no trait.
/// That is the ordinary first thing a developer does in Go, TypeScript and Rust
/// alike, and requiring an abstraction for it was a behavioral surprise on a
/// daily action — see `docs/design/keywords.md`.
fn impl_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(IMPL_KW);
    if p.at(LT) {
        type_params(p);
    }
    type_(p);
    if p.at(FOR_KW) {
        p.bump(FOR_KW);
        type_(p);
    } else if !p.at(L_BRACE) && !p.at(EOF) {
        // Two types with nothing between them: `impl Eq Int { .. }`. The
        // inherent form makes this parse far enough to produce a confusing
        // "expected `{`", so name the actual mistake instead.
        p.error("expected `for` between the trait and the type, as `impl Eq for Int`");
        type_(p);
    }
    trait_body(p);
    m.complete(p, IMPL_DECL);
}

/// The braced item list shared by `trait` and `impl`.
///
/// Both hold the same two things — associated types and functions — and a
/// function with a body is exactly how a trait states a default and how an impl
/// supplies one, so there is nothing to distinguish here. What is *allowed*
/// (an impl may not leave a function without a body) is a rule the checker
/// states with a real diagnostic, not one the grammar enforces by shape.
fn trait_body(p: &mut Parser<'_>) {
    let brace = p.open(L_BRACE);
    if brace.is_none() {
        return;
    }
    while !p.at(R_BRACE) && !p.at(EOF) {
        if !p.tick() {
            break;
        }
        match p.current() {
            TYPE_KW => assoc_type_decl(p),
            FN_KW | PUB_KW => fn_decl(p),
            // A type's own method may be marked, as `Channel::claim` is.
            // The reverse order is named as it is at the top level; the
            // `pub fn ..` after the word then parses as written.
            IDENT if p.at_contextual(UNSTABLE_KW) && p.nth_at(1, PUB_KW) => p.err_and_bump(
                "`unstable` comes after `pub`, in the place `extern` takes: write \
                 `pub unstable fn ..`",
            ),
            IDENT if p.at_contextual(UNSTABLE_KW) => fn_decl(p),
            _ => {
                p.err_recover("expected `fn` or `type`", |p| {
                    p.at_any(&[R_BRACE, FN_KW, TYPE_KW]) || p.at_decl_start()
                });
                if !p.at_any(&[R_BRACE, FN_KW, TYPE_KW]) {
                    break;
                }
            }
        }
    }
    p.close(R_BRACE, brace);
}

/// `type Item;` in a trait, `type Item = Int;` in an impl.
fn assoc_type_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(TYPE_KW);
    name(p);
    if p.eat(COLON) {
        bounds(p);
    }
    if p.eat(EQ) {
        type_(p);
    }
    p.expect_semicolon();
    m.complete(p, ASSOC_TYPE_DECL);
}

/// `pub? effect Name<Params>? "{" ( Field "," )* "}"`
///
/// An effect is a named set of operations, shaped exactly like the record of
/// functions a capability already was under the monadic design — which is why
/// the dependency-injection model survived decision A8 unchanged.
fn effect_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.eat(PUB_KW);
    unstable_marker(p);
    p.bump(EFFECT_KW);
    name(p);
    if p.at(LT) {
        type_params(p);
    }
    let brace = p.open(L_BRACE);
    if brace.is_some() {
        while !p.at(R_BRACE) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            field(p, FieldOwner::Operation);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.close(R_BRACE, brace);
    }
    m.complete(p, EFFECT_DECL);
}

/// `pub? context Name "{" ( Ident ":" Expr "," )* "}"`
///
/// A named bundle of handlers. Bindings are sequential: each may use the ones
/// above it, which is what keeps service composition flat instead of nesting
/// one `with` per layer.
fn context_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.eat(PUB_KW);
    unstable_marker(p);
    p.bump_contextual(CONTEXT_KW);
    name(p);
    let brace = p.open(L_BRACE);
    if brace.is_some() {
        while !p.at(R_BRACE) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            let f = p.start();
            name(p);
            p.expect(COLON);
            if expr(p).is_none() {
                p.error("expected a handler expression");
            }
            f.complete(p, RECORD_EXPR_FIELD);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.close(R_BRACE, brace);
    }
    m.complete(p, CONTEXT_DECL);
}

/// `pub? row Name "=" "{" ( Ident ":" Type "," )* "}" ";"`
///
/// A name for a set of capabilities, so a service that needs six of them says
/// so once. The type-level counterpart of `context`, which names a bundle of
/// the handlers that *supply* them.
///
/// **A row is structural and a `type` is not**, which is why this is its own
/// declaration rather than a record type reused in `with` position. `type Deps
/// = { db: Db }` declares a newtype that wraps a record -- a value somebody can
/// construct, nominally distinct from every other record with those fields.
/// Splicing its fields into an effect row would be reading a nominal
/// declaration structurally, in one position only. Naming the row outright says
/// what is meant, and lets the checker insist every field is an effect, which a
/// record type cannot be asked.
fn row_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.eat(PUB_KW);
    unstable_marker(p);
    p.bump_contextual(ROW_KW);
    name(p);
    if p.expect(EQ) {
        // The body is a record type and nothing else: a row has labels, and
        // `row Deps = Db;` would be asking for the shorthand this exists to
        // replace.
        if p.at(L_BRACE) {
            record_type(p);
        } else {
            p.error("a `row` is a set of labeled capabilities: `row Deps = { db: Db };`");
        }
    }
    p.expect_semicolon();
    m.complete(p, ROW_DECL);
}

/// `pub? fn name<Params>?(params) ("->" Type)? ("with" Row)? ("raises" Type)? ( Block | ";" )`
///
/// No `=` before the body, and no semicolon after it. The rule is simply:
/// `{` introduces a definition, `;` declares a signature only — which is how
/// `std` describes intrinsics and FFI entry points.
fn fn_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.eat(PUB_KW);
    unstable_marker(p);
    // `extern fn` says the body is a C symbol found at link time. Without it a
    // function with no body is a declaration nobody has kept yet, which the
    // checker allows — a signature ahead of its implementation is a useful
    // thing to write — and the code generator refuses to call.
    if p.at_contextual(EXTERN_KW) {
        p.bump_contextual(EXTERN_KW);
    }
    // **`expect` and not `bump`.** `bump` asserts, and this is reached with
    // whatever follows `extern` or `pub` -- including nothing at all. A file
    // holding just the word `extern` is not a strange input, it is what a
    // buffer looks like halfway through typing one, and it panicked the
    // parser: `assertion `left == right` failed: expected to bump FN_KW`, in a
    // function documented never to panic on malformed input. The same
    // assertion fired for `pub type X;` inside a trait body.
    //
    // Found by the generated-input suite, `khora-syntax/tests/parser_properties.rs`.
    if !p.expect(FN_KW) {
        m.abandon(p);
        return;
    }
    name(p);
    if p.at(LT) {
        type_params(p);
    }
    if p.at(L_PAREN) {
        param_list(p);
    } else {
        p.error("expected a parameter list");
    }
    if p.eat(THIN_ARROW) {
        type_(p);
    }
    effect_clauses(p);
    if p.at(L_BRACE) {
        block(p);
    } else if p.at(EQ) {
        // The published grammar used `= body;`. Point at it specifically rather
        // than emitting a bare "expected `;`" that hides the real problem.
        p.error("a function body is a block: write `fn f() { .. }`, not `fn f() = { .. };`");
        p.bump(EQ);
        if p.at(L_BRACE) {
            block(p);
        }
        p.eat(SEMICOLON);
    } else {
        p.expect_semicolon();
    }
    m.complete(p, FN_DECL);
}

/// `test "name" { .. }` and `bench "name" { .. }`
///
/// Tests are declarations rather than a convention over function names, per
/// section 6.4, so the runner does not have to guess what is a test.
fn test_decl(p: &mut Parser<'_>) {
    let m = p.start();
    let (keyword, kind) =
        if p.at_contextual(TEST_KW) { (TEST_KW, TEST_DECL) } else { (BENCH_KW, BENCH_DECL) };
    p.bump_contextual(keyword);
    if !p.eat(STRING_LIT) {
        p.error("expected a name string");
    }
    if p.at(L_BRACE) {
        block(p);
    } else {
        p.error("expected a block");
    }
    m.complete(p, kind);
}

pub(super) fn param_list(p: &mut Parser<'_>) {
    let m = p.start();
    p.expect(L_PAREN);
    while !p.at(R_PAREN) && !p.at(EOF) {
        if !p.tick() {
            break;
        }
        param(p);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN);
    m.complete(p, PARAM_LIST);
}

fn param(p: &mut Parser<'_>) {
    let m = p.start();
    match p.current() {
        IDENT => name(p),
        UNDERSCORE => p.bump(UNDERSCORE),
        _ => {
            m.abandon(p);
            p.err_recover("expected a parameter name", |p| p.at_any(&[COMMA, R_PAREN]));
            return;
        }
    }
    if p.eat(COLON) {
        type_(p);
    }
    m.complete(p, PARAM);
}

/// At `var n =` or `val n:`, a `let` in another language's words.
///
/// All three tokens, because `var` is an ordinary name here: `var = 1` assigns
/// to a binding called that.
pub(super) fn at_foreign_let(p: &Parser<'_>) -> bool {
    p.at(IDENT) && matches!(p.nth_text(0), "var" | "val") && p.nth_at(1, IDENT) && (p.nth_at(2, EQ) || p.nth_at(2, COLON))
}

/// `let mut? Pattern (":" Type)? "=" Expr ";"`
pub(super) fn let_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.eat(PUB_KW);
    if at_foreign_let(p) {
        let (word, name) = (p.nth_text(0), p.nth_text(1));
        p.error(if word == "var" {
            format!("Khora has no `var`: write `let mut {name}`, or `let {name}` if it is never assigned again")
        } else {
            format!("Khora has no `val`: write `let {name}`")
        });
        p.bump(IDENT);
    } else {
        p.bump(LET_KW);
    }
    p.eat(MUT_KW);
    pattern(p);
    if p.eat(COLON) {
        type_(p);
    }
    if p.expect(EQ) && expr(p).is_none() {
        p.error("expected an initializer expression");
    }
    p.expect_semicolon();
    m.complete(p, LET_DECL);
}

/// `export? const Pattern (":" Type)? "=" Expr ";"`
///
/// The same shape as a `let` and a different word, because it is a different
/// thing: a constant is a named expression lowered wherever it is mentioned,
/// which is why there is no initialization order to get wrong and nothing to
/// release when the program ends. Spelling both `let` made the two look like
/// one feature that happened to work at two levels.
///
/// `const` is already reserved for a const-generic parameter — `<const N: Int>`
/// — and reading it here is unambiguous for the reason it is in Rust: the two
/// positions cannot be confused.
pub(super) fn const_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.eat(PUB_KW);
    unstable_marker(p);
    // Whichever word got us here. A `let` only reaches this from the recovery
    // path in `declaration`, which has already said what the right one is.
    p.bump_any();
    if p.at(MUT_KW) {
        // Worth its own message rather than a parse error: somebody writing it
        // wants a mutable global, and the answer is that Khora does not have
        // one, not that the word is in the wrong place.
        p.err_and_bump(
            "a `const` cannot be `mut` — it is a named expression rather than a place, and \
             there is no mutable global to make it one. A value that changes and is reached \
             from more than one fiber is a `Shared`",
        );
    }
    pattern(p);
    if p.eat(COLON) {
        type_(p);
    }
    if p.expect(EQ) && expr(p).is_none() {
        p.error("expected an initializer expression");
    }
    p.expect_semicolon();
    m.complete(p, CONST_DECL);
}
