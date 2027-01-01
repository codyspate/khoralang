//! `unused-mark`: a `!` on something that cannot raise.
//!
//! **What it prevents: a check that checks nothing.** `!` passes on what a
//! call *raises*, and is the identity on what it returns. So
//!
//! ```khora
//! let _port = Schema::decode_or_stop(port, input)!;
//! ```
//!
//! reads as "stop here if the port is wrong" and goes on whatever it was: the
//! function answers a `Result` and raises nothing. Four pages of the
//! documentation taught that line, and nothing said otherwise, because a `!`
//! with nothing to mark was accepted without a word -- even on `(1 + 1)!`.
//!
//! # Why a lint and not an error
//!
//! A `!` with nothing to pass on is not wrong about the program, only about
//! what somebody believed of it. As an error it would also make "this function
//! cannot fail any more" a change that breaks every caller. `khora new` denies
//! it, so a new project's build refuses one.
//!
//! # What it does not see
//!
//! - **A callee whose row is a variable**, even where this call makes it
//!   nothing: `List::map(xs, f)!` is how that function is called, and the next
//!   `f` may fail. The same for a field declared over a row parameter.
//! - **A function bound by a `let` or by a closure's parameter.** Its type is
//!   the one it was given, and no longer says whether a row in it was a
//!   variable.
//! - **A statement that `discarded-result` reports.** It says the same of the
//!   same `!`, so a `Result` dropped with a `!` on it is one finding. The cost:
//!   with that lint at `allow`, that statement is reported by neither.
//!
//! # What deleting one changes
//!
//! A `!` is also a place where a canceled fiber stops. One kept for that alone
//! takes a `// @klint allow unused-mark`, which says why it is there.

use khora_hir::body::{Body, Expr, Stmt};
use khora_types::{BodyTypes, Type};

use crate::Finding;

/// A `!` on something that cannot raise.
pub const UNUSED_MARK: &str = "unused-mark";

/// Every unused mark in `bodies`.
///
/// A constant is lowered again at each mention, so one `!` in its initializer
/// is met once per body that names it; it is reported once.
pub(crate) fn unused_marks(bodies: &[(&Body, Option<&BodyTypes>)], out: &mut Vec<Finding>) {
    let mut seen = std::collections::BTreeSet::new();
    for (body, types) in bodies {
        let Some(types) = types else { continue };
        for id in types.unused_marks() {
            let range = body.range(id);
            if discarded(body, types, id) || !seen.insert((range.start(), range.end())) {
                continue;
            }
            let message = match types.of(id) {
                Type::Adt { name, args, .. } if name == "Result" => {
                    let how = if crate::error_can_be_raised(args) {
                        "Delete it and `match` the `Result` -- in a function that raises the error type, \
                         `Result::Err(e) => raise e` passes the failure on"
                    } else {
                        "Delete it and `match` the `Result`"
                    };
                    format!(
                        "`!` does not open a `Result`: it passes on what a call raises, and this raises \
                         nothing, so an `Err` here is a value like any other. {how}"
                    )
                }
                _ => "`!` passes on what a call raises, and this is not a call that can raise. Delete it".to_string(),
            };
            out.push(Finding { lint: UNUSED_MARK, message, range, fix: None });
        }
    }
}

/// Whether `id` is a statement `discarded-result` reports.
fn discarded(body: &Body, types: &BodyTypes, id: khora_hir::body::ExprId) -> bool {
    matches!(types.of(id), Type::Adt { name, .. } if name == "Result")
        && body.exprs().any(|(_, expr)| match expr {
            Expr::Block { stmts, .. } => stmts.iter().any(|stmt| matches!(stmt, Stmt::Expr(at) if *at == id)),
            _ => false,
        })
}
