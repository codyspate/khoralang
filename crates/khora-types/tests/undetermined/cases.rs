//! Programs that leave a type undecided, and whether a build can live with it.
//!
//! **One table for two suites**, because the claim is that they agree:
//! `khora-types/tests/undetermined.rs` asks what `khora check` says of each,
//! and `khora-codegen-llvm/tests/undetermined.rs` builds each one it passes. A
//! case in only one of them is how the two came to answer differently.
//!
//! A program here is the body of module `main`, after [`LIB`] is imported.

/// The library the programs call: a generic that binds an element, one that
/// binds nothing, one that only hands its argument on, and one that only fails.
pub const LIB: &str = "module lib;
pub type Option<A> = | Some(value: A) | None;
pub type List<A> = | Cons(head: A, tail: List<A>) | Nil;
pub type Result<A, E> = | Ok(value: A) | Err(error: E);
pub fn length<A>(xs: List<A>) -> Int {
  match xs { List::Nil => 0, List::Cons(_head, tail) => 1 + length(tail) }
}
pub fn is_some<A>(o: Option<A>) -> Bool {
  match o { Option::Some(_) => true, Option::None => false }
}
pub fn forwards<A>(xs: List<A>) -> Int { length(xs) }
pub fn phantom<A>() -> Int { 3 }
pub fn stop<A>() -> A { loop { } }
pub type Pair<A> = { pub a: A, pub n: Int };
pub fn number<A>(p: Pair<A>) -> Int { p.n }
pub type Bad = | Boom;
pub fn fail<A>() -> A raises Bad { raise Bad::Boom }
pub fn once<A, 'e>(f: () -> A raises 'e) -> Int raises 'e { f()!; 1 }
pub fn forever<A, 'e>(f: () -> () raises 'e) -> A raises 'e { loop { f()! } }
";

/// What every program starts with.
pub const HEAD: &str = "module main;
import lib::{Option, List, Result, Pair, length, is_some, forwards, phantom, stop, number};
import lib::{Bad, fail, once, forever};
";

/// Programs with a variable left over that nothing needs. Each builds.
pub const BUILDS: &[(&str, &str)] = &[
    ("an_empty_list_nobody_reads", "fn main() -> Int { let xs = List::Nil; 0 }"),
    ("a_generic_that_binds_no_element", "fn main() -> Int { is_some(Option::None); 0 }"),
    ("a_type_parameter_nothing_mentions", "fn main() -> Int { phantom() - 3 }"),
    (
        "the_error_type_of_a_result_with_no_error",
        "fn main() -> Int { let r = Result::Ok(0); match r { Result::Ok(n) => n, Result::Err(_) => 1 } }",
    ),
    (
        "a_list_of_undecided_lists",
        "fn main() -> Int { length(List::Cons(List::Nil, List::Nil)) - 1 }",
    ),
    ("a_field_nobody_reads", "fn main() -> Int { number({ a: Option::None, n: 0 }) }"),
    ("a_generic_nobody_calls", "fn unused<A>(a: A) -> List<A> { List::Cons(a, List::Nil) }\nfn main() -> Int { 0 }"),
    ("an_annotated_list", "fn main() -> Int { let xs: List<Int> = List::Nil; length(xs) }"),
    (
        "a_list_decided_by_a_later_use",
        "fn total(xs: List<Int>) -> Int { length(xs) }\nfn main() -> Int { let xs = List::Nil; length(xs); total(xs) }",
    ),
    // A fallible function answers with a tag and a word, whatever it returns.
    (
        "a_call_that_only_fails",
        "fn need(n: Int) -> () raises Bad { if n > 0 { fail()!; } }\nfn main() -> Int { { need(1)!; 1 } catch { Bad::Boom => 0 } }",
    ),
    ("a_failure_discarded", "fn main() -> Int { { let _ = fail()!; 1 } catch { Bad::Boom => 0 } }"),
    (
        "a_function_that_fails_after_one_that_does",
        "fn relay<A>() -> A raises Bad { fail()!; raise Bad::Boom }\nfn main() -> Int { { relay()!; 1 } catch { Bad::Boom => 0 } }",
    ),
    ("a_failing_function_handed_over", "fn main() -> Int { once(fail)! catch { Bad::Boom => 0 } }"),
    (
        "a_method_that_only_fails",
        "type S = { n: Int };\nimpl S { fn refuse<A>(self) -> A raises Bad { raise Bad::Boom } }\nfn main() -> Int { let s: S = { n: 1 }; { s.refuse()!; 1 } catch { Bad::Boom => 0 } }",
    ),
    (
        "a_closure_that_only_fails",
        "fn g<A>(_o: Option<A>) -> Int raises Bad { let f: () -> A raises Bad = fn () => raise Bad::Boom; once(f)! }\nfn main() -> Int { g(Option::None)! catch { Bad::Boom => 0 } }",
    ),
    (
        "a_loop_only_a_failure_leaves",
        "fn boom() -> () raises Bad { raise Bad::Boom }\nfn main() -> Int { { forever(fn () => boom()!)!; 1 } catch { Bad::Boom => 0 } }",
    ),
];

/// Programs a build refuses: the source underlined, the annotation offered
/// (or a word of the message, where there is no binding to write one on).
pub const REFUSED: &[(&str, &str, &str, &str)] = &[
    (
        "the_binding_is_named",
        "fn main() -> Int { let xs = List::Nil; length(xs) }",
        "xs",
        "`let xs: List<TheType> = ..`",
    ),
    (
        "the_argument_when_there_is_no_binding",
        "fn main() -> Int { length(List::Nil) }",
        "List::Nil",
        "`length` cannot be compiled without the rest",
    ),
    (
        "through_a_function_that_hands_it_on",
        "fn main() -> Int { forwards(List::Nil) }",
        "List::Nil",
        "`forwards` cannot be compiled without the rest",
    ),
    (
        "a_pattern_that_binds_it",
        "fn main() -> Int { match Option::None { Option::Some(x) => 1, Option::None => 0 } }",
        "Option::None",
        "`let value: Option<TheType> = ..`",
    ),
    (
        "a_result_nothing_decides",
        "fn main() -> Int { stop(); 0 }",
        "stop()",
        "`stop` cannot be compiled without it",
    ),
    (
        "a_function_taken_as_a_value",
        "fn main() -> Int { let f = length; 0 }",
        "f",
        "`let f: (List<TheType>) -> Int = ..`",
    ),
    (
        "a_closure_that_makes_one",
        "fn main() -> Int { let f = fn () => List::Nil; length(f()) }",
        "f",
        "`let f: () -> List<TheType> = ..`",
    ),
    (
        "inside_a_generic_where_no_caller_can_decide_it",
        "fn g<A>(a: A) -> Int { let xs = List::Nil; length(xs) }\nfn main() -> Int { g(1) }",
        "xs",
        "`let xs: List<TheType> = ..`",
    ),
    (
        "a_failure_that_is_bound",
        "fn main() -> Int { { let x = fail()!; 1 } catch { Bad::Boom => 0 } }",
        "x",
        "`let x: TheType = ..`",
    ),
    (
        "a_failure_handed_back_as_the_answer",
        "fn relay<A>() -> A raises Bad { fail()! }\nfn main() -> Int { { relay()!; 1 } catch { Bad::Boom => 0 } }",
        "relay()",
        "`relay` cannot be compiled without it",
    ),
    (
        "a_call_whose_row_is_empty_here",
        "fn main() -> Int { forever(fn () => ()); 0 }",
        "forever(fn () => ())",
        "Give it a binding with a type",
    ),
];
