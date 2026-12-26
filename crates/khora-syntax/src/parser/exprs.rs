//! Expression grammar.
//!
//! Binary operators are parsed with a Pratt loop; `|>` sits at the bottom of
//! the table so a pipeline binds looser than everything it carries.
//!
//! Dotted access is deliberately *not* folded into a single path node here.
//! `Effect.map`, `report.risk` and `RiskLevel.Low` are all `FIELD_EXPR` chains
//! at the CST level, exactly as the "universal dot" rule describes; deciding
//! which is a module path, a constructor or a record projection is name
//! resolution's job during HIR lowering.

use super::decls::param_list;
use super::patterns::pattern;
use super::types::{name, name_ref, path};
use super::{CompletedMarker, Parser};
use crate::kind::SyntaxKind::{self, *};

/// Left and right binding powers. Left < right means left-associative;
/// left > right means right-associative.
fn bin_power(kind: SyntaxKind) -> Option<(u8, u8)> {
    let bp = match kind {
        // Assignment is right-associative and binds loosest, so `x = a |> b`
        // assigns the whole pipeline. `let` handles its own `=` before calling
        // in here, so there is no ambiguity with a binding.
        EQ => (2, 1),
        PIPE_GT => (3, 4),
        PIPE_PIPE => (5, 6),
        AMP_AMP => (7, 8),
        EQ_EQ | BANG_EQ | LT | GT | LT_EQ | GT_EQ => (9, 10),
        PLUS | MINUS => (11, 12),
        STAR | SLASH | PERCENT => (13, 14),
        _ => return None,
    };
    Some(bp)
}

pub(super) fn expr(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    expr_bp(p, 0)
}

fn expr_bp(p: &mut Parser, min_bp: u8) -> Option<CompletedMarker> {
    // The descent's one recursive spine. Guarded here rather than at each
    // nesting construct, because every one of them reaches an expression.
    if !p.descend() {
        return None;
    }
    let answer = expr_bp_inner(p, min_bp);
    p.leave();
    answer
}

fn expr_bp_inner(p: &mut Parser, min_bp: u8) -> Option<CompletedMarker> {
    let mut lhs = unary_expr(p)?;
    loop {
        let op = p.current();
        let Some((l_bp, r_bp)) = bin_power(op) else { break };
        if l_bp <= min_bp {
            break;
        }
        if !p.tick() {
            break;
        }
        let m = lhs.precede(p);
        p.bump(op);
        // `===` and `!==`, whose third character left "expected an expression
        // after the operator" about an expression that is there.
        if matches!(op, EQ_EQ | BANG_EQ) && p.at(EQ) && p.touches_previous() {
            let khora = if op == EQ_EQ { "==" } else { "!=" };
            let written = p.previous_range().cover(p.current_range());
            p.error_at(written, format!("Khora has no `{khora}=`: write `{khora}`, which compares two values"));
            p.bump(EQ);
        }
        let kind = match op {
            PIPE_GT => PIPE_EXPR,
            EQ => ASSIGN_EXPR,
            _ => BIN_EXPR,
        };
        if expr_bp(p, r_bp).is_none() {
            p.error("expected an expression after the operator");
        }
        lhs = m.complete(p, kind);
    }
    Some(lhs)
}

fn unary_expr(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    if p.at(PIPE_PIPE_GT) {
        return flow_expr(p);
    }
    if p.at(MINUS) || p.at(BANG) {
        let m = p.start();
        p.bump_any();
        if unary_expr(p).is_none() {
            p.error("expected an operand");
        }
        return Some(m.complete(p, PREFIX_EXPR));
    }
    postfix_expr(p)
}

/// `||> a |> b |> c` — the flow operator.
///
/// **Greedy over the pipes that follow it.** Every `|>` after the first stage
/// belongs to the flow, which is the only reading that makes the operator
/// worth having: it exists for multi-stage pipelines, and one that stopped at
/// the first stage would need parentheses at every use. Piping the *function*
/// somewhere else is the rare case and is what parentheses are for:
/// `(||> a) |> b`.
///
/// Each stage is parsed at `PIPE_GT`'s own left binding power, so the stage
/// grabs everything that binds tighter than a pipe and stops at the next one.
/// That is how `||> enrich(config) |> save` and `||> a + 1` both come out the
/// way they read, and it is the existing precedence rather than a second one.
fn flow_expr(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    const STAGE: u8 = 3;

    let m = p.start();
    p.bump(PIPE_PIPE_GT);

    if expr_bp(p, STAGE).is_none() {
        // Named for what was written, not for the lambda it would have become:
        // the desugaring is an implementation detail and a reader cannot act
        // on it.
        p.error("expected the first stage of the pipeline after `||>`");
        return Some(m.complete(p, FLOW_EXPR));
    }

    while p.at(PIPE_GT) {
        if !p.tick() {
            break;
        }
        p.bump(PIPE_GT);
        if expr_bp(p, STAGE).is_none() {
            p.error("expected a pipeline stage after `|>`");
            break;
        }
    }

    Some(m.complete(p, FLOW_EXPR))
}

fn postfix_expr(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let mut lhs = primary_expr(p)?;
    loop {
        if !p.tick() {
            break;
        }
        lhs = match p.current() {
            L_PAREN => {
                let m = lhs.precede(p);
                arg_list(p);
                m.complete(p, CALL_EXPR)
            }
            DOT if p.nth_at(1, IDENT) => {
                let m = lhs.precede(p);
                p.bump(DOT);
                name_ref(p);
                m.complete(p, FIELD_EXPR)
            }
            // `expr!` — this call can abort the enclosing function. Marking it
            // is a deliberate divergence from Koka; see docs/design/effects.md.
            //
            // **Not after a block-like expression**, for the reason postfix
            // `with` above gives: `if c { .. }` is a statement, and what
            // follows it on the next line starts a new one. `!` is the only
            // postfix operator that is *also* a prefix operator, so without
            // this guard `if c { 0 } else { 1 }` followed by `!x` read as one
            // expression and reported the function's own opening brace as
            // never closed -- an error four lines from the text that caused
            // it. Every other postfix token (`-`, `(`, `.`, `[`, `*`, `|>`)
            // already starts a new statement there.
            //
            // Found by the generated-input suite,
            // `khora-syntax/tests/parser_properties.rs`.
            BANG if !is_block_like(lhs.kind()) => {
                let m = lhs.precede(p);
                p.bump(BANG);
                m.complete(p, TRY_EXPR)
            }
            // `xs[0]`. Only where the bracket touches what it indexes: on a
            // line of its own a `[` begins a list, and the `;` before it is
            // what is missing.
            L_BRACK if p.touches_previous() && !is_block_like(lhs.kind()) => {
                let m = lhs.precede(p);
                index(p);
                m.complete(p, ERROR)
            }
            CATCH_KW => {
                let m = lhs.precede(p);
                p.bump(CATCH_KW);
                let brace = p.open(L_BRACE);
                p.with_record_literals(|p| {
                    while !p.at(R_BRACE) && !p.at(EOF) {
                        if !p.tick() {
                            break;
                        }
                        match_arm(p);
                    }
                });
                p.close(R_BRACE, brace);
                m.complete(p, CATCH_EXPR)
            }
            // Postfix `with` installs handlers over a *value*. A block-like
            // expression is a statement, so `with { a } { .. }` followed by
            // another `with` block is two statements, not one installed over
            // the other — the same rule that lets `if c { .. }` stand without
            // a `;`. Parenthesize to mean the other thing.
            WITH_KW if !is_block_like(lhs.kind()) => {
                let m = lhs.precede(p);
                p.bump(WITH_KW);
                context_row(p);
                m.complete(p, WITH_EXPR)
            }
            _ => break,
        };
    }
    Some(lhs)
}

/// The `[0]` of `xs[0]`, which Khora does not have.
///
/// **Read to its end and reported once.** Stopped at, it was "expected `;`",
/// which sent the reader to add one, and inside a call it was three errors
/// about brackets that match. The parser does not know what `xs` is, so the
/// message says which method each of `std`'s types has.
fn index(p: &mut Parser<'_>) {
    let start = p.current_range();
    p.bump(L_BRACK);
    p.with_record_literals(|p| {
        expr(p);
    });
    p.expect(R_BRACK);
    let written = start.cover(p.previous_range());
    p.error_at(
        written,
        if p.at(EQ) {
            "Khora has no `xs[0] = x`. An element is written with a method: `xs.set(0, x)` on an `Array` or a \
             `Vector`, and `xs.insert(key, x)` on a `Map`"
        } else {
            "Khora has no `xs[0]`. An element is read with a method: `xs.nth(0)` on a `List`, and `xs.get(0)` on \
             an `Array`, a `Vector` or a `Map`"
        },
    );
}

fn arg_list(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(L_PAREN);
    // Record literals are always fine inside parentheses; the suppression
    // applies only to an unparenthesized `match` scrutinee.
    p.with_record_literals(|p| {
        while !p.at(R_PAREN) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            // `name: value`. Two tokens of lookahead, the same the record
            // literal test uses; no expression starts with `IDENT :`, so this
            // takes nothing that parsed before.
            //
            // `_:` gets its own error. The generic path reads `_` as the pipe
            // placeholder, stops at the `:`, and reports `expected )` there
            // and a cascade after it, none of which says what was wrong.
            if p.at(UNDERSCORE) && p.nth_at(1, COLON) {
                let l = p.start();
                p.err_and_bump("`_` is not a label: a label is the name of the parameter it is written against");
                p.bump(COLON);
                if expr(p).is_none() {
                    p.error("expected an argument after the label");
                }
                l.complete(p, LABELED_ARG);
            } else if p.at(IDENT) && p.nth_at(1, COLON) {
                let l = p.start();
                name(p);
                p.bump(COLON);
                if expr(p).is_none() {
                    p.error("expected an argument after the label");
                }
                l.complete(p, LABELED_ARG);
            } else if expr(p).is_none() {
                p.err_and_bump("expected an argument");
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    });
    p.expect(R_PAREN);
    m.complete(p, ARG_LIST);
}

fn primary_expr(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let cm = match p.current() {
        INT_LIT | FLOAT_LIT | DECIMAL_LIT | STRING_LIT | CHAR_LIT | TRUE_KW | FALSE_KW => {
            let m = p.start();
            p.bump_any();
            m.complete(p, LITERAL_EXPR)
        }
        UNDERSCORE => {
            let m = p.start();
            p.bump(UNDERSCORE);
            m.complete(p, PLACEHOLDER_EXPR)
        }
        IDENT if at_handler_expr(p) => handler_expr(p),
        IDENT => {
            // A `::` chain is part of the path itself; `.` is handled by the
            // postfix loop as field access, so the two never blur.
            let m = p.start();
            path(p);
            m.complete(p, PATH_EXPR)
        }
        L_PAREN => paren_or_tuple_expr(p),
        L_BRACK => list_expr(p),
        L_BRACE => {
            if at_record_literal(p) {
                record_expr(p)
            } else {
                block(p)
            }
        }
        FN_KW => lambda_expr(p),
        RAISE_KW => raise_expr(p),
        WHILE_KW => while_expr(p),
        FOR_KW => for_expr(p),
        LOOP_KW => loop_expr(p),
        BREAK_KW => jump_expr(p, BREAK_KW, BREAK_EXPR),
        CONTINUE_KW => jump_expr(p, CONTINUE_KW, CONTINUE_EXPR),
        RETURN_KW => jump_expr(p, RETURN_KW, RETURN_EXPR),
        WITH_KW => with_block(p),
        IF_KW => if_expr(p),
        MATCH_KW => match_expr(p),
        _ => return None,
    };
    Some(cm)
}

/// `{` is a record literal when it is empty or starts with `name:`; otherwise
/// it opens a block. Inside a `match` scrutinee it always opens the arm list.
fn at_record_literal(p: &mut Parser<'_>) -> bool {
    p.record_literals_allowed()
        && p.at(L_BRACE)
        && (p.nth_at(1, R_BRACE)
            // `{ ..old, field: value }` — a record update, which is a record
            // literal that says where the rest of it comes from.
            || p.nth_at(1, DOT_DOT)
            || (p.nth_at(1, IDENT) && p.nth_at(2, COLON)))
}

/// `{ a: 1, b: 2 }`, and `{ ..old, b: 2 }`.
///
/// **The base comes first and only once**, which is the whole of the syntax:
/// every field it does not name comes from `old`, and a field named twice is
/// an error rather than a last-one-wins. Written this way because it is what a
/// reader of Rust or JavaScript already knows, and because three people
/// reached for it unprompted before it existed — one of them writing forty
/// lines of near-identical five-field literals where five would have done.
fn record_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let brace = p.open(L_BRACE);

    if p.at(DOT_DOT) {
        let base = p.start();
        p.bump(DOT_DOT);
        if expr(p).is_none() {
            p.error("expected the record to take the rest of the fields from");
        }
        base.complete(p, RECORD_EXPR_BASE);
        // A base with no fields after it is `{ ..old }`, which is `old`. Legal
        // and pointless, so the comma is optional rather than required.
        p.eat(COMMA);
    }

    while !p.at(R_BRACE) && !p.at(EOF) {
        if !p.tick() {
            break;
        }
        let f = p.start();
        name(p);
        p.expect(COLON);
        if expr(p).is_none() {
            p.error("expected a field value");
        }
        f.complete(p, RECORD_EXPR_FIELD);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.close(R_BRACE, brace);
    m.complete(p, RECORD_EXPR)
}

fn list_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(L_BRACK);
    p.with_record_literals(|p| {
        while !p.at(R_BRACK) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            if list_element(p).is_none() {
                p.err_and_bump("expected a list element");
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    });
    p.expect(R_BRACK);
    m.complete(p, LIST_EXPR)
}

/// One element of `[..]`: an expression, or one of the three forms that
/// stand for any number of elements -- `if c => x`, `for x in xs => e` and
/// `..xs`.
///
/// **The arrow is what tells them apart from the expressions**, and it has to
/// be something other than a block: `[if c { log() }]` and
/// `[for x in xs { () }]` are one-element `List<()>`s, and a block-bodied
/// element form would give both programs a different length without a word.
/// `=>` is the arm's and the lambda's "and then this value", and after an
/// `if` or `for` head it is a parse error everywhere else, so no program that
/// parsed without the element forms means anything new with them.
///
/// `if` and `for` go through their ordinary rules; `element_head` is how those
/// rules learn that this is the one position where `=>` may follow the head.
/// It holds a token position rather than a flag, so an `if` nested anywhere
/// inside the head or the value -- `[f(if c => 1)]` -- is not mistaken for
/// the element.
fn list_element(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    if p.at(DOT_DOT) {
        let m = p.start();
        p.bump(DOT_DOT);
        // `...xs` is Dart's and JavaScript's spelling, and the one people will
        // type. Said once, and read as `..xs` so nothing cascades from it.
        if p.at(DOT) {
            p.error("Khora spreads with two dots, as `{ ..base }` does: write `..xs`");
            p.bump(DOT);
        }
        if expr(p).is_none() {
            p.error("expected the list to spread after `..`");
        }
        return Some(m.complete(p, LIST_SPREAD));
    }
    if p.at(IF_KW) || p.at(FOR_KW) {
        let saved = p.element_head.replace(p.pos);
        let parsed = expr(p);
        p.element_head = saved;
        return parsed;
    }
    expr(p)
}

/// The element after `=>` or `else` in an element form.
fn element_body(p: &mut Parser<'_>) {
    if list_element(p).is_none() {
        p.error("expected a list element");
    }
}

/// At the `=>` of `if c =>` or `for x in xs =>`, whose head began at `start`.
/// True only when that head is a list element.
fn at_element_arrow(p: &Parser<'_>, start: usize) -> bool {
    p.at(FAT_ARROW) && p.element_head == Some(start)
}

fn paren_or_tuple_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(L_PAREN);
    if p.eat(R_PAREN) {
        return m.complete(p, UNIT_EXPR);
    }
    let mut arity = 0usize;
    let mut saw_comma = false;
    p.with_record_literals(|p| {
        while !p.at(R_PAREN) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            if expr(p).is_none() {
                p.err_and_bump("expected an expression");
            }
            arity += 1;
            if p.eat(COMMA) {
                saw_comma = true;
            } else {
                break;
            }
        }
    });
    p.expect(R_PAREN);
    if arity == 1 && !saw_comma {
        m.complete(p, PAREN_EXPR)
    } else {
        m.complete(p, TUPLE_EXPR)
    }
}

/// `fn x => e`, `fn _ => e`, `fn (a, b) => e`
fn lambda_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(FN_KW);
    if p.at(L_PAREN) {
        param_list(p);
    } else {
        let list = p.start();
        bare_lambda_param(p);
        // **`fn acc, row =>` is one mistake, and without this it is a dozen
        // diagnostics.** The comma ends the one-parameter form, so the `=>`
        // that follows is never found, the enclosing call is never closed, and
        // everything after the comma is read as a fresh declaration -- twelve
        // errors for the observed case, the first of them `expected =>` and
        // none of them naming the brackets. Absorbing the rest of the list
        // here costs a diagnostic that cannot fire for legal source (a lambda
        // body is a single expression, so a comma can never follow the one
        // parameter) and puts the parser back at the `=>` it expected.
        if p.at(COMMA) {
            p.error(
                "a lambda with more than one parameter needs parentheses around them: \
                 `fn (a, b) => ...`",
            );
            while p.eat(COMMA) {
                if !p.tick() {
                    break;
                }
                bare_lambda_param(p);
            }
        }
        list.complete(p, PARAM_LIST);
    }
    p.expect(FAT_ARROW);
    lambda_or_arm_body(p);
    m.complete(p, LAMBDA_EXPR)
}

/// One parameter of a lambda written without parentheses.
fn bare_lambda_param(p: &mut Parser<'_>) {
    let param = p.start();
    match p.current() {
        IDENT => name(p),
        UNDERSCORE => p.bump(UNDERSCORE),
        _ => p.error("expected a lambda parameter"),
    }
    param.complete(p, PARAM);
}

/// After `=>` a `{` means a block unless it looks like a record literal.
fn lambda_or_arm_body(p: &mut Parser<'_>) {
    p.with_record_literals(|p| {
        if p.at(L_BRACE) && !at_record_literal(p) {
            block(p);
        } else if expr(p).is_none() {
            p.err_and_bump("expected an expression");
        }
    });
}

/// The row supplied to a handler installation: a record literal, a named
/// context, or a named context with overrides.
///
/// Because contexts are rows, `Production { ai: stub }` is row update — the
/// same operation the type system already performs on capability rows.
fn context_row(p: &mut Parser<'_>) {
    p.with_record_literals(|p| {
        let mut found = false;
        // Several, comma-separated: `with MyDatabase, SystemClock { .. }`.
        // Each is a whole capability rather than a field of one, which is why
        // they are paths in a list and not a row.
        while p.at(IDENT) {
            let m = p.start();
            path(p);
            m.complete(p, PATH_EXPR);
            found = true;
            if !p.eat(COMMA) {
                break;
            }
        }
        // A named context may stand alone (`expr with Mock`), carry overrides
        // (`expr with Mock { ai: stub }`), or be replaced by a bare row.
        if at_record_literal(p) {
            record_expr(p);
            found = true;
        }
        if !found {
            p.error("expected a handler row or a named context");
        }
    });
}

/// Expressions that end in a block, and so stand as statements without a
/// trailing `;` — the same rule Rust uses. Without this, `if c { .. }` in the
/// middle of a block would be read as the block's tail expression and
/// everything after it would be orphaned.
fn is_block_like(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        IF_EXPR | MATCH_EXPR | WHILE_EXPR | FOR_EXPR | LOOP_EXPR | WITH_BLOCK | BLOCK
    )
}

/// Whether a declaration that starts with a contextual keyword starts here.
///
/// Such a word is an ordinary name, and a declaration only with what one has
/// next: `test "adds" {`, `row Deps =`. No expression is written that way.
/// `derive(..)` is not among them, because a call is.
fn at_contextual_decl(p: &Parser<'_>) -> bool {
    (p.nth_at(1, STRING_LIT) && (p.at_contextual(TEST_KW) || p.at_contextual(BENCH_KW)))
        || (p.nth_at(1, IDENT) && (p.at_contextual(CONTEXT_KW) || p.at_contextual(ROW_KW)))
        || (p.at_contextual(UNSTABLE_KW) && p.nth(1).is_decl_start())
}

/// Whether a statement could start here.
///
/// **Not where a declaration does.** `fn g() { f()` followed by `pub fn h()`
/// is missing a `}`, and calling that a missing `;` would send the reader to
/// add one. `fn` begins a closure too, but a closure as a whole statement does
/// nothing, so it is read as the declaration, and `derive(` after a statement
/// with no `;` likewise.
pub(super) fn at_statement(p: &Parser<'_>) -> bool {
    !at_contextual_decl(p)
        && !(p.nth_at(1, L_PAREN) && p.at_contextual(DERIVE_KW))
        && p.at_any(&[
            LET_KW, INT_LIT, FLOAT_LIT, DECIMAL_LIT, STRING_LIT, CHAR_LIT, TRUE_KW, FALSE_KW,
            UNDERSCORE, IDENT, L_PAREN, L_BRACK, L_BRACE, RAISE_KW, WHILE_KW, FOR_KW, LOOP_KW,
            BREAK_KW, CONTINUE_KW, RETURN_KW, WITH_KW, IF_KW, MATCH_KW,
        ])
}

/// True where an expression cannot continue, so `break`, `continue` and
/// `return` know whether a value follows them.
fn at_expr_end(p: &Parser<'_>) -> bool {
    p.at_any(&[SEMICOLON, R_BRACE, R_PAREN, R_BRACK, COMMA, EOF])
}

/// `while cond { .. }`
/// `for x in xs { .. }`
///
/// The iterable is parsed with record literals suppressed, exactly as a `while`
/// condition is: otherwise the `{` opening the body would be read as the start
/// of a record.
fn for_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let head = p.pos;
    p.bump(FOR_KW);
    pattern(p);
    if p.at_contextual(IN_KW) {
        p.bump_contextual(IN_KW);
    } else {
        p.error("expected `in` after the loop variable, as `for x in xs { .. }`");
    }
    p.without_record_literals(|p| {
        if expr(p).is_none() {
            p.error("expected something to iterate over");
        }
    });
    // `for x in xs => e`, the list element. See `list_element`.
    if at_element_arrow(p, head) {
        p.bump(FAT_ARROW);
        element_body(p);
        return m.complete(p, LIST_FOR);
    }
    if p.at(L_BRACE) {
        block(p);
    } else if p.at(FAT_ARROW) {
        // Consumed with its value, so the one mistake is one error rather
        // than three about the tokens after it.
        p.error(
            "`for x in xs => e` is a list element and means something only inside `[..]`; \
             here write `for x in xs { .. }`",
        );
        p.bump(FAT_ARROW);
        expr(p);
    } else {
        p.error("expected `{` with the loop body");
    }
    m.complete(p, FOR_EXPR)
}

fn while_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(WHILE_KW);
    p.without_record_literals(|p| {
        if expr(p).is_none() {
            p.error("expected a condition");
        }
    });
    if p.at(L_BRACE) {
        block(p);
    } else {
        p.error("expected `{` after the condition");
    }
    m.complete(p, WHILE_EXPR)
}

/// `loop { .. }` — exited with `break`, which may carry the loop's value.
fn loop_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(LOOP_KW);
    if p.at(L_BRACE) {
        block(p);
    } else {
        p.error("expected `{` after `loop`");
    }
    m.complete(p, LOOP_EXPR)
}

/// `break`, `break expr`, `continue`, `return`, `return expr`.
///
/// These transfer control non-locally, so crossing a handler boundary has to
/// unwind and run finalizers exactly as a raise does — see D1.
fn jump_expr(p: &mut Parser, keyword: SyntaxKind, kind: SyntaxKind) -> CompletedMarker {
    let m = p.start();
    p.bump(keyword);
    if !at_expr_end(p) && keyword != CONTINUE_KW && expr(p).is_none() {
        p.error("expected a value");
    }
    m.complete(p, kind)
}

/// `raise expr` — performs an operation of the error row. Its type is `Never`,
/// so it may appear wherever an expression may.
fn raise_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(RAISE_KW);
    if expr(p).is_none() {
        p.error("expected an error value to raise");
    }
    m.complete(p, RAISE_EXPR)
}

/// True at the `handler` of `handler for E { .. }`.
///
/// Both words are contextual, so the test is "the identifier `handler`,
/// followed by another identifier". Two adjacent identifiers are never an
/// expression otherwise — Khora has no juxtaposition — so this cannot capture a
/// variable called `handler`, and looking past `for` rather than requiring it
/// keeps the "expected `for`" diagnostic for `handler Ledger { .. }`.
fn at_handler_expr(p: &Parser<'_>) -> bool {
    // `for` became a hard keyword when the `for` loop landed, so it is no
    // longer an IDENT and has to be looked for by name.
    p.at_contextual(HANDLER_KW) && (p.nth_at(1, IDENT) || p.nth_at(1, FOR_KW))
}

/// `handler for Ledger { get_history: fn id => .., .. }`
fn handler_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump_contextual(HANDLER_KW);
    if p.at(FOR_KW) {
        p.bump(FOR_KW);
    } else {
        p.error("expected `for` after `handler`");
    }
    path(p);
    if at_record_literal(p) || p.at(L_BRACE) {
        record_expr(p);
    } else {
        p.error("expected `{` with the effect's operations");
    }
    m.complete(p, HANDLER_EXPR)
}

/// `with { ledger: live_ledger } { .. }` — installs handlers over a region.
///
/// Handlers must lexically enclose the computation they serve: in direct style
/// a call evaluates immediately, so a `|> provide(h)` pipeline cannot work.
fn with_block(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(WITH_KW);
    context_row(p);
    if p.at(L_BRACE) {
        block(p);
    } else {
        p.error("expected a block after the handler row");
    }
    m.complete(p, WITH_BLOCK)
}

/// `if cond { … } else if cond { … } else { … }`
///
/// The condition is parsed with record literals suppressed, for the same reason
/// as a `match` scrutinee: the `{` that follows opens the branch, not a record.
fn if_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let head = p.pos;
    p.bump(IF_KW);
    p.without_record_literals(|p| {
        if expr(p).is_none() {
            p.error("expected a condition");
        }
    });

    // `if c => x`, the list element. See `list_element`. The `else` binds to
    // the nearest `if`, so `[if a => if b => x else y]` gives `y` to `b`.
    if at_element_arrow(p, head) {
        p.bump(FAT_ARROW);
        element_body(p);
        if p.eat(ELSE_KW) {
            element_body(p);
        }
        return m.complete(p, LIST_IF);
    }

    if p.at(L_BRACE) {
        block(p);
    } else if p.at(FAT_ARROW) {
        p.error(
            "`if c => x` is a list element and means something only inside `[..]`; \
             here write `if c { x }`",
        );
        p.bump(FAT_ARROW);
        expr(p);
    } else {
        p.error("expected `{` after the condition");
    }

    if p.eat(ELSE_KW) {
        match p.current() {
            IF_KW => {
                if_expr(p);
            }
            L_BRACE => {
                block(p);
            }
            _ => p.error("expected `{` or `if` after `else`"),
        }
    }
    m.complete(p, IF_EXPR)
}

fn match_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(MATCH_KW);
    p.without_record_literals(|p| {
        if expr(p).is_none() {
            p.error("expected a scrutinee expression");
        }
    });
    let brace = p.open(L_BRACE);
    p.with_record_literals(|p| {
        while !p.at(R_BRACE) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            match_arm(p);
        }
    });
    p.close(R_BRACE, brace);
    m.complete(p, MATCH_EXPR)
}

pub(super) fn match_arm(p: &mut Parser<'_>) {
    let m = p.start();
    pattern(p);
    if p.at(IF_KW) {
        let g = p.start();
        p.bump(IF_KW);
        p.without_record_literals(|p| {
            if expr(p).is_none() {
                p.error("expected a guard expression");
            }
        });
        g.complete(p, MATCH_GUARD);
    }
    p.expect(FAT_ARROW);
    lambda_or_arm_body(p);
    p.eat(COMMA);
    m.complete(p, MATCH_ARM);
}

/// `BlockExpr ::= "{" Statement* Expr? "}"` — the trailing expression, if any,
/// is the block's value.
pub(super) fn block(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let brace = p.open(L_BRACE);
    p.with_record_literals(|p| {
        loop {
            // The next declaration, so this block's `}` is what is missing.
            // Read as an expression, `test "adds" { .. }` was three statements
            // that each lacked a `;`, and so was every test after it.
            if p.at(R_BRACE) || p.at(EOF) || at_contextual_decl(p) || !p.tick() {
                break;
            }
            if p.at(LET_KW) || super::decls::at_foreign_let(p) {
                super::decls::let_decl(p);
                continue;
            }
            let stmt = p.start();
            let Some(parsed) = expr(p) else {
                stmt.abandon(p);
                p.err_and_bump("expected a statement or expression");
                continue;
            };
            if p.eat(SEMICOLON) {
                stmt.complete(p, EXPR_STMT);
            } else if is_block_like(parsed.kind()) && !p.at(R_BRACE) {
                // A block-like expression followed by more code is a statement.
                stmt.complete(p, EXPR_STMT);
            } else if at_statement(p) {
                // Another statement, so this was one too and lacks its `;`.
                // Read as the block's value it ended the block here, and what
                // was reported was a `{` that is closed: "never closed", about
                // a brace, and "expected a declaration" about the next line.
                //
                // Not said where something else already was: after `f(a b)`,
                // stopped at `b` with "expected `)`", a `;` is not what is
                // missing.
                if !p.reported_here() {
                    p.expect_semicolon();
                }
                stmt.complete(p, EXPR_STMT);
            } else {
                // Otherwise this is the block's tail expression.
                stmt.abandon(p);
                break;
            }
        }
    });
    p.close(R_BRACE, brace);
    m.complete(p, BLOCK)
}
