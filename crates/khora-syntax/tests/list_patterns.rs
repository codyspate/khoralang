//! `[a, b]` in a pattern's place is one mistake, and gets one error.

use khora_syntax::parse;

/// Every error for `f` given as the body of a function over `xs`.
fn errors(body: &str) -> Vec<String> {
    let text = format!("module m;\nfn f(xs: List<Int>) -> Int {{ {body} }}\nfn g() -> Int {{ 0 }}\n");
    parse(&text).errors().iter().map(|e| e.message.clone()).collect()
}

/// **One `[a, b]` arm was six errors**, none of which said that lists are
/// matched some other way.
#[test]
fn a_list_pattern_is_one_error_that_shows_the_form_that_works() {
    for pattern in ["[]", "[a]", "[a, b]", "[a, ..rest]", "[[a], [b, c]]", "[(a, 1), Point { x }]"] {
        for body in [
            format!("match xs {{ {pattern} => 1, _ => 0 }}"),
            format!("match xs {{ Option::Some({pattern}) if true => 1, _ => 0 }}"),
            format!("match xs {{ (_, {pattern}) => 1, _ => 0 }}"),
            format!("let {pattern} = xs; 0"),
            format!("for {pattern} in xs {{ }} 0"),
        ] {
            let found = errors(&body);
            assert_eq!(found.len(), 1, "{body}: {found:#?}");
            assert!(found[0].contains("there are no list patterns"), "{found:?}");
            assert!(found[0].contains("`List::Cons(a, rest)`"), "{found:?}");
        }
    }
}

/// One each, for one mistake each.
#[test]
fn every_list_pattern_is_reported() {
    assert_eq!(errors("match xs { [] => 0, [a] => 1, [a, b] => 2, _ => 3 }").len(), 3);
}

/// An open one does not take the arms and the function after it with it.
#[test]
fn a_list_pattern_left_open_stops_at_its_arrow() {
    assert_eq!(errors("match xs { [a, b => 1, _ => 0 }").len(), 1);
}
