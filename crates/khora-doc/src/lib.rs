//! API documentation, read out of the syntax tree.
//!
//! Two halves, deliberately separate: [`module_of`] turns one parsed file into
//! a [`Module`], and [`markdown`] turns a `Module` into a page. Nothing here
//! reads or writes a file, which is what lets every test below be a string in
//! and a string out.
//!
//! # Why the syntax tree and not the HIR
//!
//! Because the HIR does not have the API in it. `khora_hir::collect_decl`
//! returns early on `Decl::Impl` — an impl has no name of its own, and
//! recording one would give two impls for the same type a spurious duplicate —
//! so **every method in `std` is absent from `item_map`**. `std/core.kh`
//! declares nine top-level functions and two hundred and thirty-seven methods;
//! a reference built on the HIR would document the nine.
//!
//! The syntax tree has the other thing the HIR throws away, which is the
//! comments. Rowan keeps every byte, so a `///` block is still sitting in the
//! tree as trivia in front of the declaration it belongs to.
//!
//! # What is documented
//!
//! Exported items, and the members of exported types and traits.
//!
//! **`pub` on a method is read.** A method without it may only be called by
//! the module that declares it, so it is not part of anybody's API and does not
//! belong in a reference.
//!
//! **A trait impl's methods are not filtered.** `impl Show for Decimal` is
//! reachable through `Show` wherever `Decimal` is, and what makes those public
//! is the trait rather than the keyword.

#![deny(missing_docs)]

pub mod api_diff;
mod links;
mod markdown;
mod scope;
mod signature;

pub use markdown::{markdown, GENERATED};

use std::collections::{BTreeMap, BTreeSet};

use khora_syntax::ast::{self, AstNode};
use khora_syntax::{SyntaxKind, SyntaxNode};

use crate::scope::Scope;

/// One module's public API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Module {
    /// `std::decimal`, or `None` in a file with no module declaration.
    pub path: Option<String>,
    /// The `//!` block, one entry per line, comment markers removed.
    pub doc: Vec<String>,
    /// Everything the module documents, in the order it was declared.
    pub items: Vec<Item>,
    /// What a dependent compiles against and the reference leaves out: a
    /// private `row` that an exported signature names, an implementation with
    /// nothing in it, and one in a file that declares neither its trait nor
    /// its type. For [`api_diff`] only; no page shows them.
    pub unlisted: Vec<Item>,
}

/// A documented declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// What it is called. For an impl, the type or `Trait for Type`.
    pub name: String,
    /// Which kind of declaration it is, which decides how it is headed.
    pub kind: Kind,
    /// The declaration as it should be read: a signature for a function, the
    /// whole declaration for a type. See `signature`.
    pub signature: String,
    /// The signature with every name written as the path of what it refers to,
    /// on one line and without `pub` or `unstable` in front: two declarations
    /// that agree here promise the same thing, whatever their files call it.
    pub meaning: String,
    /// The `name`, and for an impl, which has none of its own, the paths of
    /// what it names: `a::Named for m::Line`.
    pub identity: String,
    /// What the names in the signature refer to, by what is written: `Length`
    /// is `m::meters::Length`. The text alone cannot tell two types of one
    /// name apart. A name this file neither imports nor declares is absent:
    /// a type parameter, or one of the language's own types.
    pub names: BTreeMap<String, String>,
    /// Whether a function is written with a body. In a trait that is a
    /// default, which an implementor may rely on and the signature leaves out.
    pub has_body: bool,
    /// The `///` block, one entry per line, comment markers removed.
    pub doc: Vec<String>,
    /// A trait's or an impl's functions, a variant type's cases, a record's
    /// fields. Empty for everything else.
    pub members: Vec<Item>,
    /// Whether the declaration is written `pub unstable`: a preview, which
    /// its entry says before anything else.
    pub preview: bool,
}

/// What kind of declaration an [`Item`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `type Decimal = ..`, record or variant.
    Type,
    /// `trait Show { .. }`.
    Trait,
    /// `effect Ledger { .. }`.
    Effect,
    /// `context Testing { .. }`.
    Context,
    /// `row Deps = { db: Db, .. }`: a name for a set of capabilities, which
    /// every function written `with Deps` requires.
    Row,
    /// A free function.
    Function,
    /// `const MAX: Int = ..`.
    Const,
    /// `impl Writer { .. }` -- the methods of a type.
    Methods,
    /// `impl Show for Decimal { .. }`.
    TraitImpl,
    /// One case of a variant type.
    Variant,
    /// One field of a record type.
    Field,
    /// One operation of an effect.
    ///
    /// **Its own kind rather than a `Field`**, because that is what the
    /// declaration calls it and what a reader is looking for: `nursery.adopt`
    /// is something the capability *does*, and heading the list "Fields" would
    /// describe the record it happens to be built from instead.
    Operation,
    /// `type Item;` in a trait, or `type Item = Int;` in an impl.
    AssocType,
}

impl Kind {
    /// The word a reader sees, singular.
    pub fn describe(self) -> &'static str {
        match self {
            Kind::Type => "type",
            Kind::Trait => "trait",
            Kind::Effect => "effect",
            Kind::Context => "context",
            Kind::Row => "row",
            Kind::Function => "function",
            Kind::Const => "constant",
            Kind::Methods => "methods",
            Kind::TraitImpl => "trait implementation",
            Kind::Variant => "variant",
            Kind::Field => "field",
            Kind::Operation => "operation",
            Kind::AssocType => "associated type",
        }
    }

    /// The heading a group of these sits under, plural.
    pub fn heading(self) -> &'static str {
        match self {
            Kind::Type => "Types",
            Kind::Trait => "Traits",
            Kind::Effect => "Effects",
            Kind::Context => "Contexts",
            Kind::Row => "Rows",
            Kind::Function => "Functions",
            Kind::Const => "Constants",
            Kind::Methods => "Methods",
            Kind::TraitImpl => "Trait implementations",
            Kind::Variant => "Variants",
            Kind::Field => "Fields",
            Kind::Operation => "Operations",
            Kind::AssocType => "Associated types",
        }
    }
}

/// The order sections appear on a page.
///
/// Types first because a reader looking up a function needs its argument types
/// to mean something, and constants last because they are the smallest thing
/// on the page.
pub const SECTIONS: &[Kind] = &[
    Kind::Type,
    Kind::Trait,
    Kind::Effect,
    Kind::Context,
    Kind::Row,
    Kind::Methods,
    Kind::TraitImpl,
    Kind::Function,
    Kind::Const,
];

/// Combines modules that share a path into one.
///
/// **One module, several files.** `std::net::socket` is written three times —
/// `socket_linux.kh`, `socket_macos.kh`, `socket_windows.kh` — and exactly one
/// is compiled. They are the same module offering the same API, so documenting
/// whichever the directory walk reached last would make the reference change
/// when somebody renamed a file.
///
/// Items are keyed by name and the earliest wins. Callers pass the modules in
/// a stable order -- `doc` sorts by path -- so "earliest" is a fact about the
/// source tree and not about the filesystem. A member that only one platform
/// has still appears, which is the right answer: it is part of the API on that
/// platform and silence would be worse than a line saying so.
///
/// **Every distinct `//!` block is kept, not just the first.** Each variant's
/// block describes *that* variant -- "Sockets, on Linux", "Sockets, on
/// Windows" -- so taking one and dropping the rest would publish one platform's
/// notes as though they were the module's, and which one would depend on
/// alphabetical order. Identical blocks are not repeated, so a module whose
/// variants say the same thing reads as though it were one file.
///
/// The result is sorted by module path.
pub fn merge(modules: Vec<Module>) -> Vec<Module> {
    let mut order: Vec<String> = Vec::new();
    let mut by_path: std::collections::HashMap<String, Module> = std::collections::HashMap::new();

    for module in modules {
        let key = module.path.clone().unwrap_or_default();
        match by_path.get_mut(&key) {
            None => {
                order.push(key.clone());
                by_path.insert(key, module);
            }
            Some(into) => {
                if into.doc.is_empty() {
                    into.doc = module.doc;
                } else if !module.doc.is_empty()
                    && !into.doc.windows(module.doc.len()).any(|w| w == module.doc)
                {
                    into.doc.push(String::new());
                    into.doc.extend(module.doc);
                }
                merge_items(&mut into.items, module.items);
                merge_items(&mut into.unlisted, module.unlisted);
            }
        }
    }

    let mut out: Vec<Module> = order.into_iter().filter_map(|k| by_path.remove(&k)).collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn merge_items(into: &mut Vec<Item>, items: Vec<Item>) {
    for item in items {
        match into.iter_mut().find(|i| i.name == item.name && i.kind == item.kind) {
            None => into.push(item),
            Some(seen) => {
                if seen.doc.is_empty() {
                    seen.doc = item.doc;
                }
                for member in item.members {
                    if !seen.members.iter().any(|m| m.name == member.name) {
                        seen.members.push(member);
                    }
                }
            }
        }
    }
}

/// Reads one parsed file's public API.
pub fn module_of(file: &ast::SourceFile) -> Module {
    let path = file
        .module()
        .and_then(|m| m.path())
        .map(|p| p.syntax().text().to_string().split_whitespace().collect::<String>());

    let scope = Scope::of(file);
    let items: Vec<Item> = file.decls().filter_map(|decl| item_of(&decl, &scope)).collect();
    let unlisted = unlisted(file, &scope, &items);
    Module { path, doc: module_doc(file.syntax()), items, unlisted }
}

/// What `items`, the file's documented ones, leave out and a dependent still
/// compiles against. See [`Module::unlisted`].
///
/// **A private `row` is one, because it is spliced where it is named**: with a
/// capability added to it, every caller of an exported function written `with`
/// it has to supply one more, and that function reads as it did. A private
/// type is not: nobody outside the module can name its fields or cases.
fn unlisted(file: &ast::SourceFile, scope: &Scope, items: &[Item]) -> Vec<Item> {
    let mut named: BTreeSet<String> = items.iter().flat_map(names_under).collect();
    let mut rows: Vec<Item> = file
        .decls()
        .filter_map(|decl| match decl {
            ast::Decl::Row(r) if !r.is_exported() => row_item(&r, false, scope),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    // Until no row is added, since one row can name another.
    while let Some(at) = rows.iter().position(|row| named.contains(&scope.here(&row.name))) {
        let row = rows.remove(at);
        named.extend(names_under(&row));
        out.push(row);
    }

    for decl in file.decls() {
        let ast::Decl::Impl(i) = decl else { continue };
        let Some((item, false)) = impl_item(&i, scope) else { continue };
        // One between a private trait or type and anything else is nobody's
        // to use, unless an exported signature hands the type out.
        let out_of_reach = |ty: Option<ast::Type>| {
            ty.is_some_and(|ty| {
                let written = signature::type_text(&ty);
                let base = base_name(&written);
                private_here(file, base) && !named.contains(&scope.here(base))
            })
        };
        let empty = item.kind == Kind::Methods && item.members.is_empty();
        if !empty && !out_of_reach(i.self_type()) && !out_of_reach(i.trait_()) {
            out.push(item);
        }
    }
    out
}

/// The paths of everything `item` and its members name.
fn names_under(item: &Item) -> Vec<String> {
    let mut out: Vec<String> = item.names.values().cloned().collect();
    out.extend(item.members.iter().flat_map(names_under));
    out
}

/// Whether `file` declares a type or trait called `name` and does not export
/// it.
fn private_here(file: &ast::SourceFile, name: &str) -> bool {
    file.decls().any(|decl| match decl {
        ast::Decl::Type(d) => !d.is_exported() && named(d.name()).as_deref() == Some(name),
        ast::Decl::Trait(d) => !d.is_exported() && named(d.name()).as_deref() == Some(name),
        ast::Decl::Effect(d) => !d.is_exported() && named(d.name()).as_deref() == Some(name),
        ast::Decl::Context(d) => !d.is_exported() && named(d.name()).as_deref() == Some(name),
        ast::Decl::Row(_)
        | ast::Decl::Impl(_)
        | ast::Decl::Fn(_)
        | ast::Decl::Const(_)
        | ast::Decl::Test(_)
        | ast::Decl::Bench(_) => false,
    })
}

fn row_item(r: &ast::RowDecl, preview: bool, scope: &Scope) -> Option<Item> {
    let name = named(r.name())?;
    Some(Item {
        identity: name.clone(),
        name,
        kind: Kind::Row,
        signature: signature::declaration(r.syntax()),
        meaning: scope.meaning(r.syntax(), None),
        names: scope.names_in(r.syntax(), None),
        has_body: false,
        doc: doc_of(r.syntax()),
        members: Vec::new(),
        preview,
    })
}

fn item_of(decl: &ast::Decl, scope: &Scope) -> Option<Item> {
    match decl {
        ast::Decl::Type(t) if t.is_exported() => Some(Item {
            identity: named(t.name())?,
            name: named(t.name())?,
            kind: Kind::Type,
            signature: signature::declaration(t.syntax()),
            meaning: scope.meaning(t.syntax(), None),
            names: scope.names_in(t.syntax(), None),
            has_body: false,
            doc: doc_of(t.syntax()),
            members: definition_members(t, scope),
            preview: decl.is_unstable(),
        }),
        ast::Decl::Trait(t) if t.is_exported() => Some(Item {
            identity: named(t.name())?,
            name: named(t.name())?,
            kind: Kind::Trait,
            signature: signature::header(t.syntax()),
            meaning: scope.meaning(t.syntax(), brace(t.syntax())),
            names: scope.names_in(t.syntax(), brace(t.syntax())),
            has_body: false,
            doc: doc_of(t.syntax()),
            members: assoc_types(t.assoc_types(), scope).chain(functions(t.functions(), scope)).collect(),
            preview: decl.is_unstable(),
        }),
        ast::Decl::Effect(e) if e.is_exported() => Some(Item {
            identity: named(e.name())?,
            name: named(e.name())?,
            kind: Kind::Effect,
            signature: signature::declaration(e.syntax()),
            meaning: scope.meaning(e.syntax(), None),
            names: scope.names_in(e.syntax(), None),
            has_body: false,
            doc: doc_of(e.syntax()),
            members: operations(e.operations(), scope),
            preview: decl.is_unstable(),
        }),
        ast::Decl::Context(c) if c.is_exported() => Some(Item {
            identity: named(c.name())?,
            name: named(c.name())?,
            kind: Kind::Context,
            signature: signature::declaration(c.syntax()),
            meaning: scope.meaning(c.syntax(), None),
            names: scope.names_in(c.syntax(), None),
            has_body: false,
            doc: doc_of(c.syntax()),
            members: Vec::new(),
            preview: decl.is_unstable(),
        }),
        ast::Decl::Fn(f) if f.is_exported() => Some(Item {
            identity: named(f.name())?,
            name: named(f.name())?,
            kind: Kind::Function,
            signature: signature::function(f),
            meaning: scope.meaning(f.syntax(), f.body().map(|b| start(b.syntax()))),
            names: scope.names_in(f.syntax(), f.body().map(|b| start(b.syntax()))),
            has_body: f.body().is_some(),
            doc: doc_of(f.syntax()),
            members: Vec::new(),
            preview: decl.is_unstable(),
        }),
        ast::Decl::Const(c) if c.is_exported() => Some(Item {
            identity: const_name(c)?,
            name: const_name(c)?,
            kind: Kind::Const,
            signature: signature::declaration(c.syntax()),
            meaning: scope.meaning(c.syntax(), None),
            names: scope.names_in(c.syntax(), None),
            has_body: false,
            doc: doc_of(c.syntax()),
            members: Vec::new(),
            preview: decl.is_unstable(),
        }),
        // A row is API although nothing calls it: a capability it gains is
        // one every function written `with` it now requires, with no change
        // to that function's text.
        ast::Decl::Row(r) if r.is_exported() => row_item(r, decl.is_unstable(), scope),
        ast::Decl::Impl(i) => impl_item(i, scope).and_then(|(item, documented)| documented.then_some(item)),
        _ => None,
    }
}

/// An `impl` block, and whether the reference documents it: when its self
/// type or its trait is one this file exports, and it has something in it.
///
/// The name is the self type for an inherent impl and `Trait for Type` for a
/// trait one, because that is how a reader refers to them and neither has a
/// name of its own in the grammar.
fn impl_item(i: &ast::ImplDecl, scope: &Scope) -> Option<(Item, bool)> {
    let self_type = i.self_type()?;
    let self_name = signature::type_text(&self_type);
    let base = base_name(&self_name);
    let marked = marked_here(i.syntax(), base);

    // An impl belongs to this module when this module declares one of the two
    // things it names. An impl of somebody else's trait for somebody else's
    // type is not on this module's page. The package may still own a side in
    // another file, and then its removal is a dependent's business: it goes
    // in [`Module::unlisted`].
    //
    // **A primitive is the exception, because it belongs to nobody.** A
    // builtin has no `pub type` to be exported by, so requiring the *type* to
    // be declared dropped every `impl String`, `impl Int` and `impl Float` in
    // `std::core` — and `String`, the type with the most methods anybody will
    // look up, had no reference page at all. Its trait impls came back on
    // their own once the trait counted, since `Show` and `Ord` are declared in
    // the same file; the inherent ones needed [`is_primitive`].
    let self_path = scope.meaning(self_type.syntax(), None);
    let (name, identity, kind, ours) = match i.trait_() {
        Some(t) => {
            let trait_name = signature::type_text(&t);
            let ours = exported_here(i.syntax(), base) || exported_here(i.syntax(), base_name(&trait_name));
            let identity = format!("{} for {self_path}", scope.meaning(t.syntax(), None));
            (format!("{trait_name} for {self_name}"), identity, Kind::TraitImpl, ours)
        }
        None => {
            let ours = exported_here(i.syntax(), base) || is_primitive(base);
            (self_name.clone(), self_path, Kind::Methods, ours)
        }
    };

    // An inherent method is API only if it says so. A trait impl's methods are
    // the trait's, and are reachable wherever the trait is — see the note at
    // the head of this module.
    let inherent = kind == Kind::Methods;
    let members: Vec<Item> = assoc_types(i.assoc_types(), scope)
        .chain(functions(i.functions().filter(|f| !inherent || f.is_exported()), scope))
        .collect();
    let documented = ours && !members.is_empty();

    let item = Item {
        name,
        identity,
        kind,
        signature: signature::header(i.syntax()),
        meaning: scope.meaning(i.syntax(), brace(i.syntax())),
        names: scope.names_in(i.syntax(), brace(i.syntax())),
        has_body: false,
        doc: doc_of(i.syntax()),
        members,
        // A preview type's methods are as unsettled as the type, and the lint
        // reports them, so their section carries the badge too.
        preview: kind == Kind::Methods && marked,
    };
    Some((item, documented))
}

/// Whether the file containing `node` declares a type or effect called
/// `name` and marks it `unstable`.
fn marked_here(node: &SyntaxNode, name: &str) -> bool {
    let Some(file) = node.ancestors().last().and_then(ast::SourceFile::cast) else {
        return false;
    };
    file.decls().any(|d| {
        let declared = match &d {
            ast::Decl::Type(t) => named(t.name()),
            ast::Decl::Effect(e) => named(e.name()),
            // Only a type's or an effect's own methods are an inherent impl's.
            ast::Decl::Trait(_)
            | ast::Decl::Impl(_)
            | ast::Decl::Context(_)
            | ast::Decl::Test(_)
            | ast::Decl::Bench(_)
            | ast::Decl::Fn(_)
            | ast::Decl::Row(_)
            | ast::Decl::Const(_) => None,
        };
        d.is_unstable() && declared.as_deref() == Some(name)
    })
}

/// Whether the file containing `node` exports a type or trait called `name`.
fn exported_here(node: &SyntaxNode, name: &str) -> bool {
    let Some(file) = node.ancestors().last().and_then(ast::SourceFile::cast) else {
        return false;
    };
    file.decls().any(|d| match d {
        ast::Decl::Type(t) => t.is_exported() && named(t.name()).as_deref() == Some(name),
        ast::Decl::Trait(t) => t.is_exported() && named(t.name()).as_deref() == Some(name),
        // **Effects and contexts, without which no capability had a
        // constructor on its page.** `impl FsRead { pub fn real() -> FsRead }`
        // was dropped here: `FsRead` is a `pub effect`, so it was neither an
        // exported type nor an exported trait, and the whole `impl` went with
        // it. The same for `Clock::real`, `Env::real`, `Random::seeded` and
        // `HttpClient::real`.
        //
        // Which is every capability constructor in `std` -- the one function a
        // reader needs before they can write a program that does anything, and
        // the reference had none of them. They were findable in cookbook code
        // blocks, by somebody who already knew the name to search for.
        ast::Decl::Effect(e) => e.is_exported() && named(e.name()).as_deref() == Some(name),
        ast::Decl::Context(c) => c.is_exported() && named(c.name()).as_deref() == Some(name),
        _ => false,
    })
}

/// Whether `name` is a builtin the compiler knows without a declaration.
///
/// These have no `pub type` anywhere, so [`exported_here`] cannot see them and
/// the module that gives them their methods has to be allowed to document
/// them. `std::core` is that module for all of these and there is no other
/// candidate: an `impl String` in somebody's package is refused by coherence.
///
/// The fixed-width names mirror `khora_types::IntKind::parse`, where `I64` is
/// deliberately absent because it is a second spelling of `Int`. Written out
/// rather than depending on `khora-types` for one list — this crate reads the
/// syntax tree and nothing else, which is what keeps it fast enough to run on
/// every save.
fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "Int"
            | "Float"
            | "Bool"
            | "Char"
            | "String"
            | "I8"
            | "I16"
            | "I32"
            | "I64"
            | "U8"
            | "U16"
            | "U32"
            | "U64"
    )
}

/// `List` out of `List<A>`, which is what the declaration is called.
pub(crate) fn base_name(text: &str) -> &str {
    text.split(['<', ' ']).next().unwrap_or(text)
}

fn functions<'s>(
    decls: impl Iterator<Item = ast::FnDecl> + 's,
    scope: &'s Scope,
) -> impl Iterator<Item = Item> + 's {
    decls.filter_map(move |f| {
        Some(Item {
            identity: named(f.name())?,
            name: named(f.name())?,
            kind: Kind::Function,
            signature: signature::function(&f),
            meaning: scope.meaning(f.syntax(), f.body().map(|b| start(b.syntax()))),
            names: scope.names_in(f.syntax(), f.body().map(|b| start(b.syntax()))),
            has_body: f.body().is_some(),
            doc: doc_of(f.syntax()),
            members: Vec::new(),
            preview: f.is_unstable(),
        })
    })
}

/// The operations an effect declares.
///
/// **This was `Vec::new()`**, and it is the whole of why an effect's page was a
/// signature block with nothing under it. Every other kind that has members
/// collects them; effects were the one that did not, and they are the kind
/// whose members carry the most documentation -- an operation is where the
/// decision about what a capability may do is written down. Twelve effects and
/// 155 lines of it never reached the site.
fn operations(fields: impl Iterator<Item = ast::Field>, scope: &Scope) -> Vec<Item> {
    fields
        .filter_map(|field| {
            Some(Item {
                identity: named(field.name())?,
                name: named(field.name())?,
                kind: Kind::Operation,
                signature: signature::one_line(field.syntax()),
                meaning: scope.meaning(field.syntax(), None),
                names: scope.names_in(field.syntax(), None),
                has_body: false,
                doc: doc_of(field.syntax()),
                members: Vec::new(),
                preview: false,
            })
        })
        .collect()
}

fn assoc_types<'s>(
    decls: impl Iterator<Item = ast::AssocTypeDecl> + 's,
    scope: &'s Scope,
) -> impl Iterator<Item = Item> + 's {
    decls.filter_map(move |a| {
        Some(Item {
            identity: named(a.name())?,
            name: named(a.name())?,
            kind: Kind::AssocType,
            signature: signature::declaration(a.syntax()),
            meaning: scope.meaning(a.syntax(), None),
            names: scope.names_in(a.syntax(), None),
            has_body: false,
            doc: doc_of(a.syntax()),
            members: Vec::new(),
            preview: false,
        })
    })
}

/// The cases of a variant type, or the fields of a record.
fn definition_members(t: &ast::TypeDecl, scope: &Scope) -> Vec<Item> {
    let mut out = Vec::new();
    let Some(definition) = t.definition() else { return out };
    match definition {
        ast::Type::Variant(v) => {
            for case in v.cases() {
                let Some(name) = named(case.name()) else { continue };
                out.push(Item {
                    identity: name.clone(),
                    name,
                    kind: Kind::Variant,
                    signature: signature::one_line(case.syntax()),
                    meaning: scope.meaning(case.syntax(), None),
                    names: scope.names_in(case.syntax(), None),
                    has_body: false,
                    doc: doc_of(case.syntax()),
                    members: Vec::new(),
                    preview: false,
                });
            }
        }
        ast::Type::Record(r) => {
            for field in r.fields() {
                let Some(name) = named(field.name()) else { continue };
                out.push(Item {
                    identity: name.clone(),
                    name,
                    kind: Kind::Field,
                    signature: signature::one_line(field.syntax()),
                    meaning: scope.meaning(field.syntax(), None),
                    names: scope.names_in(field.syntax(), None),
                    has_body: false,
                    doc: doc_of(field.syntax()),
                    members: Vec::new(),
                    preview: false,
                });
            }
        }
        _ => {}
    }
    out
}

fn named(name: Option<ast::Name>) -> Option<String> {
    name.and_then(|n| n.ident())
}

/// Where `node` starts in its file.
fn start(node: &SyntaxNode) -> u32 {
    node.text_range().start().into()
}

/// Where the `{` of a trait or an impl is: the end of its header.
fn brace(node: &SyntaxNode) -> Option<u32> {
    node.children_with_tokens()
        .filter_map(|it| it.into_token())
        .find(|t| t.kind() == SyntaxKind::L_BRACE)
        .map(|t| t.text_range().start().into())
}

fn const_name(c: &ast::ConstDecl) -> Option<String> {
    match c.pat() {
        Some(ast::Pat::Ident(p)) => named(p.name()),
        _ => None,
    }
}

// --- comments ---------------------------------------------------------------

/// The `///` block immediately above a declaration.
///
/// The walk lives in `khora_syntax::doc`, because `derive(Decode)` reads the
/// same block into a field's schema description: one reader, so the rendered
/// page and the schema cannot disagree about where a comment ends.
fn doc_of(node: &SyntaxNode) -> Vec<String> {
    khora_syntax::doc::doc_comment(node)
}

/// Every `//!` line before the first declaration.
///
/// Position within that is not fixed on purpose: `std` writes its module
/// narration after the imports and a reader would reasonably write it before
/// them. What ends the block is the first declaration, because a `//!` after
/// one is describing something narrower than the module and there is no sense
/// in which it could be the module's own text.
fn module_doc(file: &SyntaxNode) -> Vec<String> {
    let mut lines = Vec::new();
    for element in file.children_with_tokens() {
        match element {
            khora_syntax::SyntaxElement::Node(node) => {
                if ast::Decl::cast(node).is_some() {
                    break;
                }
            }
            khora_syntax::SyntaxElement::Token(token) => {
                if token.kind() == SyntaxKind::LINE_COMMENT {
                    if let Some(text) = strip(token.text(), "//!") {
                        lines.push(text);
                    }
                }
            }
        }
    }
    lines
}

/// The text of a doc line, or `None` if the comment is not one.
///
/// One leading space after the marker is removed and no more, so an indented
/// code block keeps its indentation.
fn strip(text: &str, marker: &str) -> Option<String> {
    let rest = text.trim_end_matches(['\r', '\n']).strip_prefix(marker)?;
    // `////` is a divider somebody drew, not four slashes of documentation.
    if marker == "///" && rest.starts_with('/') {
        return None;
    }
    Some(rest.strip_prefix(' ').unwrap_or(rest).to_string())
}

#[cfg(test)]
mod tests;
