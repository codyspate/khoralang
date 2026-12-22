//! What the standard library offers, as prose an agent can read.
//!
//! # Why the source text rather than the inferred signature
//!
//! `khora_types::Signature` holds everything: parameter types, the requirement
//! row, the failure row. Rendering it back into something readable means
//! reimplementing the syntax, in a second place, that will drift from the
//! first.
//!
//! The declaration as it was written cannot drift, and it is what a person
//! reading `std` would see. So an entry is a slice of the file: the `///` lines
//! above the item, and the declaration up to the point where the body starts.
//!
//! The cost is that this is only as good as `std`'s own formatting, which is
//! checked by `khora fmt --check` in the baseline. That is a reasonable thing
//! to depend on.

use std::collections::HashMap;

use khora_db::{Db, SourceFile};
use khora_hir::{ItemKind, ItemMap, Method, ModulePath};
use khora_syntax::ast::{AstNode, FnDecl};

/// One public item, as an agent should see it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Entry {
    /// `std::core`, as written in an `import`.
    pub module: String,
    /// What it is called, without its module.
    pub name: String,
    /// `function`, `type`, `trait`, `effect`, `constant`.
    pub kind: String,
    /// The declaration, without its body.
    pub signature: String,
    /// The `///` lines above it, joined, with the slashes removed.
    pub doc: String,
}

/// Every public item in a file.
///
/// Private items are left out on purpose: an agent that learns about one will
/// write code that does not compile, and the error it gets back — "not
/// exported" — is a worse teacher than never having seen it.
pub fn public_items(db: &dyn Db, file: SourceFile) -> Vec<Entry> {
    let map = khora_hir::item_map(db, file);
    let Some(module) = map.module.as_ref() else { return Vec::new() };
    let text = file.text(db);
    let functions = functions_of(db, file);

    let mut out = Vec::new();
    for item in map.items.iter().filter(|i| i.is_public) {
        let start = usize::from(item.range.start()).min(text.len());
        let end = usize::from(item.range.end()).min(text.len());
        out.push(Entry {
            module: spell(module),
            name: item.name.clone(),
            kind: describe(item.kind).to_string(),
            signature: match functions.get(&start) {
                Some(function) => signature_of(&text[start..function.end]),
                None => signature_of(&text[start..end]),
            },
            doc: doc_above(text, start),
        });
    }

    // **A method is what somebody searches for.** `map.items` deliberately
    // excludes the members of an `impl` block, because an impl has no name of
    // its own to index -- but `Int::of_string` is exactly what a reader types
    // when they want to parse a number, and indexing only the outer items left
    // every method in the standard library unfindable. They are listed
    // separately, so they are walked separately.
    //
    // Named `Type::method`, which is how the compiler spells it and how a
    // caller writes it, so a search for either half finds it.
    for method in map.methods.iter() {
        let start = usize::from(method.range.start()).min(text.len());
        let Some(function) = functions.get(&start).filter(|f| callable(map, method, f)) else { continue };
        out.push(Entry {
            module: spell(module),
            name: format!("{}::{}", method.type_name, method.name),
            kind: match method.trait_name.as_deref() {
                Some(trait_name) => format!("method, from {trait_name}"),
                None => "method".to_string(),
            },
            signature: signature_of(&text[start..function.end]),
            doc: doc_above(text, start),
        });
    }
    out
}

/// What the syntax tree says of one function and the item map does not.
struct Function {
    /// Where its signature ends: the start of its body, or its own end.
    end: usize,
    /// Whether it is written `pub`.
    exported: bool,
}

/// Every function in a file, methods included, by where it starts.
///
/// **From the tree and not from the text.** A signature was cut at the first
/// `{` or `=`, and the `{` of `with { clock: Clock }` comes before the body's:
/// every function whose row was written out lost it, and its `raises` with it.
fn functions_of(db: &dyn Db, file: SourceFile) -> HashMap<usize, Function> {
    khora_db::parse(db, file)
        .syntax()
        .descendants()
        .filter_map(FnDecl::cast)
        .map(|function| {
            let range = function.syntax().text_range();
            let end = function.body().map_or(range.end(), |body| body.syntax().text_range().start());
            (usize::from(range.start()), Function { end: usize::from(end), exported: function.is_exported() })
        })
        .collect()
}

/// Whether another module can call `method`.
///
/// An inherent one has to say `pub`. A trait's has no `pub` to write and is
/// as public as the trait. Neither can be reached through a type or a trait
/// that this module declares and keeps to itself.
fn callable(map: &ItemMap, method: &Method, function: &Function) -> bool {
    let kept = |name: &str| map.item(name).is_some_and(|item| !item.is_public);
    let offered = match method.trait_name.as_deref() {
        Some(trait_name) => !kept(trait_name),
        None => function.exported,
    };
    offered && !kept(&method.type_name)
}

/// `std::core`, which is how an `import` spells it.
fn spell(path: &ModulePath) -> String {
    path.segments().join("::")
}

fn describe(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Type => "type",
        ItemKind::Trait => "trait",
        ItemKind::Effect => "effect",
        ItemKind::Function => "function",
        ItemKind::Const => "constant",
        ItemKind::Context => "context",
        ItemKind::Row => "row",
    }
}

/// The declaration without whatever follows it.
///
/// A function's body is not the interface, and `text` arrives without it: see
/// [`functions_of`]. A type or a trait keeps everything: its cases and its
/// methods *are* the interface, and they are short. Anything long is truncated
/// rather than dumped, since an agent reading a hundred-line record learns
/// nothing it did not learn in the first ten.
fn signature_of(text: &str) -> String {
    let trimmed = text.trim();

    const LIMIT: usize = 40;
    let lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() <= LIMIT {
        return trimmed.to_string();
    }
    let mut out = lines[..LIMIT].join("\n");
    out.push_str(&format!("\n  // ... {} more lines", lines.len() - LIMIT));
    out
}

/// The `///` lines immediately above `start`, with the slashes taken off.
///
/// Contiguous only: a blank line ends the comment, because a doc comment that
/// is separated from its item by a blank line is documenting something else.
fn doc_above(text: &str, start: usize) -> String {
    let mut before = &text[..start];

    // If the item is indented, `before` ends mid-line with that indentation.
    // Drop it — but only when it really is a partial line, because a blank
    // line is a separator and must end the comment rather than be skipped.
    if !before.ends_with('\n') {
        before = &before[..before.rfind('\n').map_or(0, |i| i + 1)];
    }

    let mut lines: Vec<&str> = Vec::new();
    for line in before.lines().rev() {
        let trimmed = line.trim();
        match trimmed.strip_prefix("///") {
            Some(rest) => lines.push(rest.trim()),
            // An attribute or a `derive` sits between the comment and the item
            // and does not end it.
            None if trimmed.starts_with("derive(") => continue,
            None => break,
        }
    }
    lines.reverse();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_doc_comment_above_an_item_is_found() {
        let text = "module m;\n\n/// One.\n/// Two.\npub fn f() -> Int { 1 }\n";
        let at = text.find("pub").expect("the item");
        assert_eq!(doc_above(text, at), "One.\nTwo.");
    }

    /// A blank line means the comment belongs to whatever was above it.
    #[test]
    fn a_blank_line_ends_a_doc_comment() {
        let text = "module m;\n\n/// Not mine.\n\npub fn f() -> Int { 1 }\n";
        let at = text.find("pub").expect("the item");
        assert_eq!(doc_above(text, at), "");
    }

    #[test]
    fn an_item_with_no_doc_comment_has_none() {
        let text = "module m;\n\npub fn f() -> Int { 1 }\n";
        let at = text.find("pub").expect("the item");
        assert_eq!(doc_above(text, at), "");
    }

    /// Each public item of `text`, as `name: signature`.
    fn offered(text: &str) -> Vec<String> {
        let db = khora_db::KhoraDatabase::new();
        let file = SourceFile::new(&db, std::path::PathBuf::from("m.kh"), text.to_string());
        khora_db::SourceRoot::new(&db, vec![file]);
        public_items(&db, file).into_iter().map(|e| format!("{}: {}", e.name, e.signature)).collect()
    }

    /// The body is not the interface.
    #[test]
    fn a_function_is_cut_at_its_body() {
        assert_eq!(
            offered("module m;\n\npub fn add(a: Int, b: Int) -> Int {\n  a + b\n}\n"),
            ["add: pub fn add(a: Int, b: Int) -> Int"]
        );
    }

    #[test]
    fn a_declaration_with_no_body_survives_whole() {
        assert_eq!(
            offered("module m;\n\npub fn opaque(a: Int) -> Int;\n"),
            ["opaque: pub fn opaque(a: Int) -> Int;"]
        );
    }

    /// The row's `{` is not the body's.
    #[test]
    fn a_written_out_row_and_what_follows_it_are_kept() {
        assert_eq!(
            offered("module m;\n\npub fn save(p: String) -> () with { w: Disk } raises Full {\n  w.put(p)!\n}\n"),
            ["save: pub fn save(p: String) -> () with { w: Disk } raises Full"]
        );
    }

    /// What another module cannot call is not offered: a method without
    /// `pub`, and any method of a type or a trait the module keeps to itself.
    #[test]
    fn only_methods_another_module_can_call_are_offered() {
        let names: Vec<String> = offered(
            "module m;\n\npub type Box = { n: Int };\ntype Hidden = { n: Int };\n\
             pub trait Size { fn size(self) -> Int; }\ntrait Inner { fn inner(self) -> Int; }\n\
             impl Box {\n  pub fn open(self) -> Int { self.n }\n  fn helper(self) -> Int { 1 }\n}\n\
             impl Hidden {\n  pub fn peek(self) -> Int { self.n }\n}\n\
             impl Size for Box {\n  fn size(self) -> Int { 1 }\n}\n\
             impl Inner for Box {\n  fn inner(self) -> Int { 1 }\n}\n",
        )
        .into_iter()
        .filter(|line| line.contains("::"))
        .map(|line| line.split(": ").next().unwrap_or_default().to_string())
        .collect();
        assert_eq!(names, ["Box::open", "Box::size"]);
    }

    /// A type's cases *are* its interface, so they stay.
    #[test]
    fn a_type_keeps_its_cases() {
        let decl = "pub type Option<A> = | Some(value: A) | None;";
        assert_eq!(signature_of(decl), decl);
    }

    #[test]
    fn something_enormous_is_truncated_rather_than_dumped() {
        let decl = "  x: Int,\n".repeat(200);
        let out = signature_of(&decl);
        assert!(out.lines().count() < 50, "{} lines", out.lines().count());
        assert!(out.contains("more lines"), "{out}");
    }
}
