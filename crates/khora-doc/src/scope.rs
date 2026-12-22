//! Which declaration a name in a signature refers to.
//!
//! **What this prevents: two different types that read the same.** A signature
//! is compared as text, and `Length` is `m::meters::Length` or
//! `m::feet::Length` depending on an import three screens away. Beside each
//! signature goes where its names come from, so that the comparison sees the
//! import move.
//!
//! Read from the file's own imports and declarations, and no further: a name
//! imported from a module that itself changed what it declares under that name
//! is that module's change, and is reported there.

use std::collections::{BTreeMap, HashMap};

use khora_syntax::ast::{self, AstNode};
use khora_syntax::{SyntaxKind, SyntaxNode};

use crate::{is_primitive, named, signature, start};

/// The names one file can write in a signature.
pub(crate) struct Scope {
    /// By what is written, the path of what it is.
    known: HashMap<String, String>,
    /// The file's own module.
    module: String,
}

impl Scope {
    /// Reads `file`'s imports and the types, traits, effects, contexts and
    /// rows it declares.
    ///
    /// **The language's own types are left out**, imported or not: `String` is
    /// one type whether or not a file also imports `std::core`'s for its
    /// methods, and adding that import is not a change to anybody's API.
    pub(crate) fn of(file: &ast::SourceFile) -> Scope {
        let mut known = HashMap::new();
        for import in file.imports() {
            let Some(from) = import.path().map(|p| p.text_path()) else { continue };
            for item in import.items() {
                let Some(name) = named(item.name()) else { continue };
                let written = named(item.alias()).unwrap_or_else(|| name.clone());
                known.insert(written, format!("{from}::{name}"));
            }
        }
        let here = file.module().and_then(|m| m.path()).map(|p| p.text_path()).unwrap_or_default();
        for decl in file.decls() {
            let name = match &decl {
                ast::Decl::Type(d) => named(d.name()),
                ast::Decl::Trait(d) => named(d.name()),
                ast::Decl::Effect(d) => named(d.name()),
                ast::Decl::Context(d) => named(d.name()),
                ast::Decl::Row(d) => named(d.name()),
                // A signature names none of these.
                ast::Decl::Impl(_)
                | ast::Decl::Fn(_)
                | ast::Decl::Const(_)
                | ast::Decl::Test(_)
                | ast::Decl::Bench(_) => None,
            };
            if let Some(name) = name {
                known.insert(name.clone(), format!("{here}::{name}"));
            }
        }
        known.retain(|written, _| !is_primitive(written));
        Scope { known, module: here }
    }

    /// The path of the file's own declaration `name`.
    pub(crate) fn here(&self, name: &str) -> String {
        format!("{}::{name}", self.module)
    }

    /// The path of what `n` refers to, when it is a name that is looked up
    /// and this file imports or declares it.
    fn path_of(&self, n: &SyntaxNode) -> Option<(String, &str)> {
        let looked_up = match n.parent().map(|p| p.kind()) {
            Some(SyntaxKind::PATH) => n.prev_sibling().is_none(),
            Some(SyntaxKind::DERIVE_CLAUSE) => true,
            _ => false,
        };
        let written = ast::NameRef::cast(n.clone()).filter(|_| looked_up)?.ident()?;
        let path = self.known.get(&written)?;
        Some((written, path))
    }

    /// `node`'s signature with the path of each name in the name's place, up
    /// to `end`: what the declaration says, apart from how it is laid out and
    /// what its file calls the things it imports.
    ///
    /// **So that a renamed import is no change.** `import m::{Length as L}`
    /// writes `L` in every signature, and a caller sees the type it did.
    /// `pub` and `unstable` in front are left out: whether an item is exported
    /// is asked apart, and a preview that settles takes nothing away.
    pub(crate) fn meaning(&self, node: &SyntaxNode, end: Option<u32>) -> String {
        let mut out = String::new();
        for token in node.descendants_with_tokens().filter_map(|it| it.into_token()) {
            if end.is_some_and(|end| u32::from(token.text_range().start()) >= end) {
                break;
            }
            let path = token.parent().and_then(|n| self.path_of(&n));
            let is_name = token.kind() == SyntaxKind::IDENT;
            signature::push(&mut out, token.kind(), path.filter(|_| is_name).map_or(token.text(), |(_, path)| path));
        }
        let text = out.trim_end_matches([' ', ';', ',']);
        if ast::Decl::can_cast(node.kind()) {
            let text = text.strip_prefix("pub ").unwrap_or(text);
            return text.strip_prefix("unstable ").unwrap_or(text).to_string();
        }
        text.to_string()
    }

    /// What the names in `node`'s signature refer to: those before `end`,
    /// where its body starts, or all of them.
    ///
    /// Only names that are looked up. A parameter called `count` is not the
    /// `count` the file imports, and a path's later segments belong to its
    /// first.
    pub(crate) fn names_in(&self, node: &SyntaxNode, end: Option<u32>) -> BTreeMap<String, String> {
        node.descendants()
            .filter(|n| n.kind() == SyntaxKind::NAME_REF)
            .take_while(|n| end.is_none_or(|end| start(n) < end))
            .filter_map(|n| self.path_of(&n).map(|(written, path)| (written, path.to_string())))
            .collect()
    }
}
