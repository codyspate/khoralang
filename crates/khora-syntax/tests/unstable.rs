//! `pub unstable fn ..`: the marker for an item that is not settled yet.
//!
//! A modifier in the slot `extern` already holds, after `pub` and before the
//! declaration's own keyword, because that is where every language with
//! modifiers puts one (`pub unsafe fn`, `public static`). Contextual, as
//! `derive` and `extern` are: the word is a keyword in that slot only.

use khora_syntax::ast::{AstNode, Decl};
use khora_syntax::{parse, CONTEXTUAL_KEYWORDS, KEYWORDS, RESERVED_WORDS};

fn tree(source: &str) -> String {
    let parsed = parse(source);
    assert_eq!(parsed.syntax().text().to_string(), source, "did not round-trip");
    assert!(parsed.errors().is_empty(), "{source}\n{:?}", parsed.errors());
    parsed.debug_tree()
}

fn errors(source: &str) -> Vec<String> {
    parse(source).errors().iter().map(|e| e.message.clone()).collect()
}

/// The marked declarations of `source`, by kind, in order.
fn marked(source: &str) -> Vec<String> {
    parse(source)
        .source_file()
        .decls()
        .filter(Decl::is_unstable)
        .map(|d| format!("{:?}", d.syntax().kind()))
        .collect()
}

/// Every declaration that has a name another package can use takes it.
#[test]
fn every_exported_declaration_takes_the_marker() {
    let source = "module m;\n\
                  pub unstable fn f() -> Int { 1 }\n\
                  pub unstable type P = { x: Int };\n\
                  pub unstable trait T { fn t(self) -> Int; }\n\
                  pub unstable effect E { e: () -> Int }\n\
                  pub unstable const C = 1;\n\
                  pub unstable row R = { e: E };\n\
                  pub unstable context K { e: 1 }\n\
                  pub unstable extern fn khora_x() -> Int;\n";
    let out = tree(source);
    assert!(out.contains("UNSTABLE_KW"), "the word is remapped from IDENT\n{out}");
    assert_eq!(
        marked(source),
        vec!["FN_DECL", "TYPE_DECL", "TRAIT_DECL", "EFFECT_DECL", "CONST_DECL", "ROW_DECL", "CONTEXT_DECL", "FN_DECL"]
    );
}

/// A type's own method is where `Channel::claim` lives, so it takes the
/// marker too, inside the impl.
#[test]
fn a_method_takes_the_marker() {
    let source = "module m;\nimpl P {\n  pub unstable fn m(self) -> Int { 1 }\n  pub fn n(self) -> Int { 2 }\n}\n";
    tree(source);
    let Some(Decl::Impl(block)) = parse(source).source_file().decls().next() else {
        panic!("no impl");
    };
    let marks: Vec<bool> = block.functions().map(|f| f.is_unstable()).collect();
    assert_eq!(marks, vec![true, false]);
}

/// `derive(..)` stays first, on its own line, as it is on any other type.
#[test]
fn a_derive_clause_comes_before_the_marker() {
    let source = "module m;\nderive(Eq)\npub unstable type P = { x: Int };\n";
    let out = tree(source);
    assert!(out.contains("DERIVE_CLAUSE") && out.contains("UNSTABLE_KW"), "{out}");
    assert_eq!(marked(source), vec!["TYPE_DECL"]);
}

/// Without `pub` the marker still parses; whether a private item may carry it
/// is the checker's question, and it says no in a sentence.
#[test]
fn the_marker_parses_without_pub() {
    assert_eq!(marked("module m;\nunstable fn f() -> Int { 1 }\n"), vec!["FN_DECL"]);
}

/// The other order is the mistake worth naming: `pub` is always first.
#[test]
fn the_marker_before_pub_is_named() {
    let found = errors("module m;\nunstable pub fn f() -> Int { 1 }\n");
    assert!(found.iter().any(|e| e.contains("pub unstable")), "got {found:?}");
}

/// The same mistake on a method is named the same way, not as "expected `fn`".
#[test]
fn the_marker_before_pub_on_a_method_is_named() {
    let found = errors("module m;\nimpl P {\n  unstable pub fn m(self) -> Int { 1 }\n}\n");
    assert!(found.iter().any(|e| e.contains("pub unstable")), "got {found:?}");
    assert!(!found.iter().any(|e| e.contains("expected `fn`")), "got {found:?}");
}

/// A marker on something that cannot carry one is a sentence, not a cascade.
#[test]
fn the_marker_on_an_impl_is_named() {
    let found = errors("module m;\nunstable impl P { }\n");
    assert!(found.iter().any(|e| e.contains("`unstable`")), "got {found:?}");
}

/// The word is a keyword in that slot only, so it stays available as a name.
#[test]
fn unstable_is_an_ordinary_identifier_everywhere_else() {
    let out = tree(
        "module m;\n\
         type Flags = { unstable: Bool };\n\
         fn unstable(unstable: Int) -> Int { unstable }\n\
         fn f() -> Int { let unstable = 1; unstable(unstable) }\n",
    );
    assert!(!out.contains("UNSTABLE_KW"), "none of these is a keyword\n{out}");
    assert!(!KEYWORDS.contains(&"unstable"), "`unstable` must not be a hard keyword");
    assert!(CONTEXTUAL_KEYWORDS.contains(&"unstable"), "`unstable` must be listed as contextual");
    assert!(!RESERVED_WORDS.contains(&"unstable"), "a word with a meaning is not held for a later one");
}
