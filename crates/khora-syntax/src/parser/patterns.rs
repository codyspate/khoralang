//! Pattern grammar for `match` arms, `let` bindings and function parameters.

use super::types::{name, path};
use super::Parser;
use crate::kind::SyntaxKind::*;

pub(super) fn pattern(p: &mut Parser<'_>) {
    match p.current() {
        UNDERSCORE => {
            let m = p.start();
            p.bump(UNDERSCORE);
            m.complete(p, WILDCARD_PAT);
        }
        INT_LIT | FLOAT_LIT | STRING_LIT | CHAR_LIT | TRUE_KW | FALSE_KW => {
            let m = p.start();
            p.bump_any();
            m.complete(p, LITERAL_PAT);
        }
        // **A negative integer is a literal pattern**, `-` and its digits in
        // one node. Without it `-128 =>` was "expected a pattern", and the
        // smallest value of every signed type could only be matched by a
        // guard. Integers only: no other literal has a sign worth matching on
        // (a `-0.0` pattern would read as a promise about the sign of zero
        // that `==` does not keep).
        MINUS if p.nth_at(1, INT_LIT) => {
            let m = p.start();
            p.bump(MINUS);
            p.bump(INT_LIT);
            m.complete(p, LITERAL_PAT);
        }
        L_PAREN => tuple_pattern(p),
        L_BRACK => list_pattern(p),
        IDENT => path_like_pattern(p),
        _ => p.err_recover("expected a pattern", |p| {
            p.at_any(&[FAT_ARROW, EQ, COMMA, R_PAREN, SEMICOLON])
        }),
    }
}

/// `[a, b]`, which is not a pattern, taken whole and answered once.
///
/// **What this prevents: six errors for one mistake.** `[a, b]` builds a list,
/// so it is what anybody tries first to take one apart, and recovering at the
/// `,` inside it reported each piece as a missing pattern, arrow or
/// expression. None of them said that there is no such pattern.
///
/// Stops early at a `=>`, a `;` or a declaration, which a list left open
/// would otherwise swallow along with the arm after it.
fn list_pattern(p: &mut Parser<'_>) {
    let m = p.start();
    p.error(
        "there are no list patterns; match a `List` by its cases: `List::Nil` is an empty one, \
         and `List::Cons(a, rest)` takes the first element and the rest",
    );
    let mut open = 0usize;
    while !p.at_any(&[FAT_ARROW, SEMICOLON, EOF]) && !p.at_decl_start() && p.tick() {
        match p.current() {
            L_BRACK => open += 1,
            R_BRACK => open -= 1,
            _ => {}
        }
        p.bump_any();
        if open == 0 {
            break;
        }
    }
    m.complete(p, ERROR);
}

/// A bare identifier binds; a `::` path or a payload makes it a constructor.
/// `Red` alone is a binding, like `red`. A bare
/// name that happens to be a case of the value's type is refused later, by
/// the type checker, which is the first place that knows the value's type.
fn path_like_pattern(p: &mut Parser<'_>) {
    if !p.nth_at(1, COLON_COLON) && !p.nth_at(1, L_PAREN) && !p.nth_at(1, L_BRACE) {
        let m = p.start();
        name(p);
        m.complete(p, IDENT_PAT);
        return;
    }

    let m = p.start();
    path(p);
    match p.current() {
        L_PAREN => {
            p.bump(L_PAREN);
            while !p.at(R_PAREN) && !p.at(EOF) {
                if !p.tick() {
                    break;
                }
                pattern(p);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.expect(R_PAREN);
            m.complete(p, TUPLE_STRUCT_PAT);
        }
        L_BRACE => {
            let brace = p.open(L_BRACE);
            while !p.at(R_BRACE) && !p.at(EOF) {
                if !p.tick() {
                    break;
                }
                record_pat_field(p);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.close(R_BRACE, brace);
            m.complete(p, RECORD_PAT);
        }
        _ => {
            m.complete(p, PATH_PAT);
        }
    }
}

/// `name` (shorthand) or `name: Pattern`.
fn record_pat_field(p: &mut Parser<'_>) {
    let m = p.start();
    name(p);
    if p.eat(COLON) {
        pattern(p);
    }
    m.complete(p, RECORD_PAT_FIELD);
}

fn tuple_pattern(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(L_PAREN);
    while !p.at(R_PAREN) && !p.at(EOF) {
        if !p.tick() {
            break;
        }
        pattern(p);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN);
    m.complete(p, TUPLE_PAT);
}
