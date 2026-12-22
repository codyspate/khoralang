//! The public API difference between two releases, from the model `khora doc`
//! already builds.
//!
//! **What this prevents: a release whose version bump is smaller than its
//! API change.** `khora publish` refuses one, so a dependent asking for
//! `"1.2"` is never handed a 1.3.0 that removed what it called.
//!
//! Syntactic, like the rest of this crate: it compares each public item's
//! signature, with every name in it replaced by the path of what it refers
//! to, so it sees a removed function, a changed parameter, a type swapped for
//! another of the same name, a new `raises` row or a new capability in a
//! signature or in a `row` one names, a case added to a variant type, a trait
//! function that lost its default, an implementation that is gone, and it does
//! not mind an import that was renamed. **It does not see a behavior change**,
//! and it reports a signature that was only re-spelled (a reordered row, a
//! renamed parameter) as a change, and a record that gained a field as
//! changed, because the declaration's text did. Every one of those errors
//! runs toward "breaking", which is the safe direction for a check that gates
//! a release: the cost is an occasional bump larger than needed, never one too
//! small.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Item, Kind, Module};

/// One difference between two APIs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Present before, gone now.
    Removed {
        /// `module::kind name[::kind member]`.
        path: String,
        /// The old signature.
        before: String,
    },
    /// Present in both, with a different signature.
    Changed {
        /// `module::kind name[::kind member]`.
        path: String,
        /// The old signature.
        before: String,
        /// The new signature.
        after: String,
    },
    /// New. Breaking only where every implementor or every `match` there is
    /// has to handle it: an operation of an effect, a function or associated
    /// type of a trait, a case of a variant type, each of one that was there
    /// before.
    Added {
        /// `module::kind name[::kind member]`.
        path: String,
        /// Whether code that compiled against the old API can stop compiling.
        breaking: bool,
    },
}

impl Change {
    /// Whether code that compiled against the old API can stop compiling.
    pub fn is_breaking(&self) -> bool {
        match self {
            Change::Removed { .. } | Change::Changed { .. } => true,
            Change::Added { breaking, .. } => *breaking,
        }
    }

    /// Where the change is, `module::kind name[::kind member]`.
    pub fn path(&self) -> &str {
        match self {
            Change::Removed { path, .. } | Change::Changed { path, .. } | Change::Added { path, .. } => path,
        }
    }
}

/// The smallest version bump a set of changes allows, as a change to the
/// version's numbers rather than a judgment about the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bump {
    /// The patch number: nothing a dependent can observe was added or broken.
    Patch,
    /// The minor number.
    Minor,
    /// The major number.
    Major,
}

/// What `changes` require of a release on a line whose major version is
/// `major`, by the caret rule a version requirement reads: from 1.0 on, a
/// breaking change is a major bump and an addition a minor one; **before 1.0
/// everything moves one place down**, so a breaking change needs `0.(y+1)`
/// (a [`Bump::Minor`]) and an addition is allowed in a patch.
pub fn required(changes: &[Change], major: u64) -> Bump {
    let breaking = changes.iter().any(Change::is_breaking);
    let added = !changes.is_empty();
    match (major, breaking, added) {
        (0, true, _) => Bump::Minor,
        (0, false, _) => Bump::Patch,
        (_, true, _) => Bump::Major,
        (_, false, true) => Bump::Minor,
        (_, false, false) => Bump::Patch,
    }
}

/// One public item or member.
struct Entry<'m> {
    item: &'m Item,
    /// The item it belongs to, if it is a member, and that item's key.
    parent: Option<(&'m Item, String)>,
    /// Whether other modules can name it, which they cannot a private `row`.
    listed: bool,
}

impl Entry<'_> {
    fn parent_kind(&self) -> Option<Kind> {
        self.parent.as_ref().map(|(parent, _)| parent.kind)
    }

    /// The header of the `impl` a method is written in. A type has as many as
    /// it likes, with different bounds, so the header is compared with each
    /// method rather than once for the type.
    fn block(&self) -> Option<&Item> {
        self.parent.as_ref().map(|(parent, _)| *parent).filter(|parent| parent.kind == Kind::Methods)
    }

    /// Whether code written against this can stop compiling against `now`:
    /// it says something else, a trait's function lost the default its
    /// implementors may have relied on, or what was settled is a preview.
    fn differs(&self, now: &Entry<'_>) -> bool {
        let says = |entry: &Entry<'_>| match entry.item.kind {
            Kind::Methods => None,
            _ => Some((entry.item.meaning.clone(), entry.block().map(|block| block.meaning.clone()))),
        };
        says(self) != says(now) || self.lost_default(now) || (now.item.preview && !self.item.preview)
    }

    fn lost_default(&self, now: &Entry<'_>) -> bool {
        self.parent_kind() == Some(Kind::Trait) && self.item.has_body && !now.item.has_body
    }

    /// The signature, with what tells it from `other`'s where the two read
    /// the same: a reader shown one line twice learns nothing.
    fn beside(&self, other: &Entry<'_>) -> String {
        let mut text = self.item.signature.clone();
        if text != other.item.signature {
            return text;
        }
        if self.lost_default(other) {
            text.push_str(" { .. }");
        }
        let moved: Vec<String> = self
            .item
            .names
            .iter()
            .filter(|(name, path)| other.item.names.get(*name) != Some(path))
            .map(|(name, path)| format!("`{name}` is `{path}`"))
            .collect();
        if !moved.is_empty() {
            text.push_str(&format!("   ({})", moved.join(", ")));
        }
        if let (Some(here), Some(there)) = (self.block(), other.block()) {
            if here.meaning != there.meaning {
                text.push_str(&format!("   (in `{}`)", here.beside(there)));
            }
        }
        text
    }
}

impl Item {
    /// The signature, or the paths in it where `other`'s reads the same.
    fn beside(&self, other: &Item) -> &str {
        if self.signature == other.signature { &self.meaning } else { &self.signature }
    }
}

/// Every public item, keyed by where it is.
fn flatten(modules: &[Module]) -> BTreeMap<String, Entry<'_>> {
    let mut out = BTreeMap::new();
    for module in modules {
        let prefix = module.path.clone().unwrap_or_default();
        let listed = module.items.iter().map(|item| (item, true));
        for (item, listed) in listed.chain(module.unlisted.iter().map(|item| (item, item.kind != Kind::Row))) {
            let key = item_key(&prefix, item);
            for member in &item.members {
                out.insert(member_key(&key, member), Entry { item: member, parent: Some((item, key.clone())), listed });
            }
            out.insert(key, Entry { item, parent: None, listed });
        }
    }
    out
}

/// **An impl is not in a module**: it applies wherever its trait and type
/// are, so moving one to another file changes nothing for anybody. Methods
/// are found at their type, and an implementation by the two paths it names.
fn item_key(module: &str, item: &Item) -> String {
    let kind = item.kind.describe();
    match item.kind {
        Kind::TraitImpl => format!("{kind} {}", item.identity),
        Kind::Methods => {
            let base = crate::base_name(&item.identity);
            match base.rsplit_once("::") {
                Some((module, _)) => format!("{module}::{kind} {}", &item.identity[module.len() + 2..]),
                None => format!("{module}::{kind} {}", item.identity),
            }
        }
        Kind::Type
        | Kind::Trait
        | Kind::Effect
        | Kind::Context
        | Kind::Row
        | Kind::Function
        | Kind::Const
        | Kind::Variant
        | Kind::Field
        | Kind::Operation
        | Kind::AssocType => format!("{module}::{kind} {}", item.name),
    }
}

fn member_key(parent: &str, member: &Item) -> String {
    format!("{parent}::{} {}", member.kind.describe(), member.name)
}

/// Whether adding a member of kind `kind` to an item of kind `parent` can
/// break code that compiled before.
///
/// **Exhaustive on purpose**: a new [`Kind`] has to be decided here, rather
/// than defaulting to "harmless" and letting a release that breaks its users
/// through.
fn addition_breaks(kind: Kind, parent: Option<Kind>) -> bool {
    let by_kind = match kind {
        // Every handler of the effect has to supply it.
        Kind::Operation => true,
        // Every `match` over the type without a catch-all stops being
        // exhaustive.
        Kind::Variant => true,
        Kind::Type
        | Kind::Trait
        | Kind::Effect
        | Kind::Context
        | Kind::Row
        | Kind::Function
        | Kind::Const
        | Kind::Methods
        | Kind::TraitImpl
        | Kind::Field
        | Kind::AssocType => false,
    };
    let by_parent = match parent {
        // Every implementor has to write the new function or associated type.
        Some(Kind::Trait) => true,
        Some(
            Kind::Type
            | Kind::Effect
            | Kind::Context
            | Kind::Row
            | Kind::Function
            | Kind::Const
            | Kind::Methods
            | Kind::TraitImpl
            | Kind::Variant
            | Kind::Field
            | Kind::Operation
            | Kind::AssocType,
        )
        | None => false,
    };
    by_kind || by_parent
}

/// What changed from `old` to `new`, in path order.
///
/// A removed item is one change, not one per member: the members of
/// something that is gone are gone with it, and listing each would bury the
/// line that matters. The same for one that is new, and there it is also what
/// decides whether the addition breaks anything: nobody has implemented a
/// trait, or matched on a type, that was not there.
pub fn diff(old: &[Module], new: &[Module]) -> Vec<Change> {
    let before = flatten(old);
    let after = flatten(new);
    let mut changes = Vec::new();
    let mut removed: BTreeSet<String> = BTreeSet::new();
    // An item's key is a prefix of its members' keys, so in key order every
    // removed item is recorded before any of its members is reached.
    for (path, entry) in &before {
        match after.get(path).filter(|now| now.listed || !entry.listed) {
            // A private row that is gone took nothing with it that a signature
            // does not show.
            None if !entry.listed => {}
            None => {
                if entry.parent.as_ref().is_some_and(|(_, item)| removed.contains(item)) {
                    continue;
                }
                if entry.parent.is_none() {
                    removed.insert(path.clone());
                }
                changes.push(Change::Removed { path: path.clone(), before: entry.item.signature.clone() });
            }
            Some(now) if entry.differs(now) => changes.push(Change::Changed {
                path: path.clone(),
                before: entry.beside(now),
                after: now.beside(entry),
            }),
            Some(_) => {}
        }
    }
    for (path, entry) in &after {
        let known = |key: &String| before.contains_key(key);
        let of_a_new_one = entry.parent.as_ref().is_some_and(|(_, item)| !known(item));
        // A private row reaches a dependent through signatures alone, and one
        // of those has changed if this is news to anybody.
        if entry.listed && !known(path) && !of_a_new_one {
            let breaking = addition_breaks(entry.item.kind, entry.parent_kind());
            changes.push(Change::Added { path: path.clone(), breaking });
        }
    }
    changes.sort_by(|a, b| a.path().cmp(b.path()));
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(source: &str) -> Vec<Module> {
        let parsed = khora_syntax::parse(source);
        assert!(parsed.ok(), "the fixture should parse: {:?}", parsed.errors());
        vec![crate::module_of(&parsed.source_file())]
    }

    const V1: &str = "module shapes;\n\n\
        pub type Shape = | Circle(Int) | Square(Int);\n\n\
        pub fn area(s: Shape) -> Int { 0 }\n\n\
        pub fn name(s: Shape) -> String { \"\" }\n\n\
        fn helper() -> Int { 1 }\n";

    #[test]
    fn an_addition_is_a_minor_change() {
        let v2 = format!("{V1}\npub fn perimeter(s: Shape) -> Int {{ 0 }}\n");
        let changes = diff(&api(V1), &api(&v2));
        assert_eq!(changes.len(), 1, "{changes:?}");
        assert!(!changes[0].is_breaking(), "{changes:?}");
        assert_eq!(required(&changes, 1), Bump::Minor);
        assert_eq!(required(&changes, 0), Bump::Patch);
        assert_eq!(required(&[], 1), Bump::Patch, "nothing public changed");
    }

    #[test]
    fn a_removal_or_a_new_parameter_is_breaking() {
        let removed = V1.replace("pub fn name(s: Shape) -> String { \"\" }\n", "");
        let changes = diff(&api(V1), &api(&removed));
        assert!(matches!(&changes[..], [Change::Removed { path, .. }] if path.contains("name")), "{changes:?}");
        assert_eq!(required(&changes, 1), Bump::Major);
        assert_eq!(required(&changes, 0), Bump::Minor);

        let widened = V1.replace("pub fn area(s: Shape) -> Int", "pub fn area(s: Shape, scale: Int) -> Int");
        let changes = diff(&api(V1), &api(&widened));
        assert!(matches!(&changes[..], [Change::Changed { .. }]), "{changes:?}");
        assert_eq!(required(&changes, 1), Bump::Major, "a changed signature is breaking");
    }

    #[test]
    fn a_new_trait_function_is_breaking_for_implementors() {
        let before = "module m;\n\npub trait Named {\n  fn name(self) -> String;\n}\n";
        let after = "module m;\n\npub trait Named {\n  fn name(self) -> String;\n  fn short(self) -> String;\n}\n";
        let changes = diff(&api(before), &api(after));
        assert!(
            changes.iter().any(|c| matches!(c, Change::Added { path, breaking: true } if path.contains("short"))),
            "{changes:?}"
        );
    }

    #[test]
    fn a_new_variant_is_breaking_and_a_private_change_is_nothing() {
        let more = V1.replace("| Square(Int);", "| Square(Int) | Triangle(Int);");
        let changes = diff(&api(V1), &api(&more));
        assert!(changes.iter().any(Change::is_breaking), "{changes:?}");
        assert!(
            changes.iter().any(|c| matches!(c, Change::Added { path, breaking: true } if path.contains("Triangle"))),
            "the new case itself is breaking, not only the type's text: {changes:?}"
        );

        let private = V1.replace("fn helper() -> Int { 1 }", "fn helper() -> Int { 2 }\n\nfn other() -> Int { 3 }");
        assert!(diff(&api(V1), &api(&private)).is_empty());
    }

    /// **A capability a public row gains is a capability every function
    /// written `with` that row now requires**, though no function's text
    /// changed: a row is spliced where it is named. So the row is API, and
    /// one removed is a removal.
    #[test]
    fn a_capability_added_to_a_public_row_is_breaking() {
        let before = "module m;\n\npub effect Db { query: (String) -> Int }\n\npub effect Ticks { now: () -> Int }\n\n\
                      pub row Deps = { db: Db };\n\npub fn work() -> Int with Deps { db.query(\"x\") }\n";
        let more = before.replace("{ db: Db };", "{ db: Db, ticks: Ticks };");
        let changes = diff(&api(before), &api(&more));
        assert!(
            changes.iter().any(|c| matches!(c, Change::Changed { path, .. } if path.contains("Deps"))),
            "{changes:?}"
        );
        assert_eq!(required(&changes, 0), Bump::Minor);

        let gone = before.replace("pub row Deps = { db: Db };\n\n", "").replace("with Deps", "with { db: Db }");
        let changes = diff(&api(before), &api(&gone));
        assert!(
            changes.iter().any(|c| matches!(c, Change::Removed { path, .. } if path.contains("Deps"))),
            "{changes:?}"
        );
    }

    /// **The same words, another type.** An import moved to a module with a
    /// type of the same name changes what the signature takes and none of its
    /// text, and went out as a patch that no caller compiled against.
    #[test]
    fn a_name_imported_from_another_module_is_breaking() {
        let of = |import: &str| {
            api(&format!(
                "module m;\n\n{import}\n\npub fn double(length: Length) -> Length {{ length }}\n\n\
                 pub type Line = {{ pub at: Length }};\n\npub trait Drawn {{ fn draw(self) -> Length; }}\n\n\
                 impl Line {{ pub fn end(self) -> Length {{ self.at }} }}\n"
            ))
        };
        let before = of("import m::meters::{Length};");
        let changes = diff(&before, &of("import m::feet::{Length};"));
        let paths: Vec<&str> = changes.iter().map(Change::path).collect();
        assert_eq!(
            paths,
            ["m::function double", "m::methods Line::function end", "m::trait Drawn::function draw", "m::type Line", "m::type Line::field at"]
        );
        assert_eq!(required(&changes, 1), Bump::Major);
        let Change::Changed { before: was, after: now, .. } = &changes[0] else { panic!("{changes:?}") };
        assert!(was.contains("m::meters::Length") && now.contains("m::feet::Length"), "tells them apart: {was} / {now}");

        // How the import is laid out, and what else it brings, is nobody's API.
        let same = diff(&before, &of("import std::core::{String};\nimport m::meters::{\n  Foot,\n  Length,\n};"));
        assert!(same.is_empty(), "{same:?}");
    }

    /// A type declared here and one imported are two types, and an `impl` or
    /// a derive names a trait the same way a signature names a type.
    #[test]
    fn a_name_that_moves_between_here_and_an_import_is_breaking() {
        let here = "module m;\n\ntype Unit = Int;\n\npub fn f(u: Unit) -> Int { 0 }\n";
        let there = "module m;\n\nimport m::units::{Unit};\n\npub fn f(u: Unit) -> Int { 0 }\n";
        assert_eq!(required(&diff(&api(here), &api(there)), 1), Bump::Major);

        let of = |module: &str| {
            api(&format!(
                "module m;\n\nimport {module}::{{Named}};\n\npub type P = {{ x: Int }};\n\n\
                 impl Named for P {{ fn name(self) -> Int {{ 1 }} }}\n"
            ))
        };
        assert_eq!(required(&diff(&of("a"), &of("b")), 1), Bump::Major, "an implementation of another trait");
    }

    /// `String` is the language's own whether or not `std::core`'s is
    /// imported for its methods, and a parameter is not a type.
    #[test]
    fn a_name_that_is_not_looked_up_changes_nothing() {
        let plain = "module m;\n\npub fn f<A>(count: A, s: String) -> String { s }\n";
        let imports = "module m;\n\nimport std::core::{String};\nimport m::count::{count};\n\n\
                       pub fn f<A>(count: A, s: String) -> String { s }\n";
        let changes = diff(&api(plain), &api(imports));
        assert!(changes.is_empty(), "{changes:?}");
    }

    /// **A default is part of the trait's promise**: an implementor that left
    /// the function out stops compiling when the body goes, and the signature
    /// reads the same. Gaining one breaks nobody.
    #[test]
    fn a_trait_function_that_loses_its_default_is_breaking() {
        let with = "module m;\n\npub trait Named {\n  fn name(self) -> String;\n  fn loud(self) -> String { \"\" }\n}\n";
        let without = with.replace(" { \"\" }", ";");
        let changes = diff(&api(with), &api(&without));
        assert!(
            matches!(&changes[..], [Change::Changed { path, before, after }]
                if path.contains("loud") && before != after),
            "{changes:?}"
        );
        assert_eq!(required(&changes, 1), Bump::Major);
        assert!(diff(&api(&without), &api(with)).is_empty(), "a default gained");
    }

    /// **A name is what it refers to, not how it is written.** An import
    /// renamed with `as` is the author's business, in a function, a type, an
    /// implementation and a method alike; the same rename onto another type
    /// is not.
    #[test]
    fn a_renamed_import_changes_nothing() {
        let of = |import: &str, length: &str, named: &str| {
            api(&format!(
                "module m;\n\n{import}\n\npub fn double(length: {length}) -> {length} {{ length }}\n\n\
                 pub type Line = {{\n  pub at: {length},\n}};\n\n\
                 impl {named} for Line {{ fn name(self) -> {length} {{ self.at }} }}\n\n\
                 impl Line {{ pub fn end(self) -> {length} {{ self.at }} }}\n"
            ))
        };
        let before = of("import a::{Length, Named};", "Length", "Named");
        let same = diff(&before, &of("import a::{Length as L, Named as N};", "L", "N"));
        assert!(same.is_empty(), "{same:?}");
        let other = diff(&before, &of("import a::{Width as Length, Named};", "Length", "Named"));
        assert_eq!(required(&other, 1), Bump::Major, "{other:?}");
    }

    /// Nobody has matched on a type, implemented a trait or handled an effect
    /// that was not there, so a new one is an addition and one line, cases
    /// and all.
    #[test]
    fn a_new_type_trait_or_effect_is_an_addition() {
        let more = format!(
            "{V1}\npub type Color = | Red | Green;\n\npub trait Named {{ fn name(self) -> Int; }}\n\n\
             pub effect Db {{ query: (String) -> Int }}\n"
        );
        let changes = diff(&api(V1), &api(&more));
        let paths: Vec<&str> = changes.iter().map(Change::path).collect();
        assert_eq!(paths, ["shapes::effect Db", "shapes::trait Named", "shapes::type Color"]);
        assert_eq!(required(&changes, 1), Bump::Minor);
    }

    /// `unstable` promises nothing, so taking the word away takes nothing
    /// away. Putting it on something settled does.
    #[test]
    fn a_preview_that_settles_is_not_breaking() {
        let settled = "module m;\n\npub fn f() -> Int { 1 }\n";
        let preview = settled.replace("pub fn", "pub unstable fn");
        assert!(diff(&api(&preview), &api(settled)).is_empty());
        assert_eq!(required(&diff(&api(settled), &api(&preview)), 1), Bump::Major);
    }

    /// **An implementation with nothing in it is still one**: the trait has
    /// defaults for everything, or no functions, and code that needed it
    /// stops compiling when it goes. The reference has nothing to show for it.
    #[test]
    fn a_removed_empty_implementation_is_breaking() {
        let with = "module m;\n\npub trait Marker {}\n\npub type Blank = { pub x: Int };\n\nimpl Marker for Blank {}\n";
        let without = with.replace("impl Marker for Blank {}\n", "");
        let changes = diff(&api(with), &api(&without));
        assert!(
            matches!(&changes[..], [Change::Removed { path, .. }] if path == "trait implementation m::Marker for m::Blank"),
            "{changes:?}"
        );
        assert_eq!(required(&diff(&api(&without), &api(with)), 1), Bump::Minor, "one more is an addition");
        assert!(!crate::markdown(&api(with)[0]).contains("implementation"), "and the page is as it was");
    }

    /// An `impl` may be in a file that declares neither its trait nor its
    /// type, so one that is removed there counts, and one that moves there
    /// does not. What only this module can use never counts.
    #[test]
    fn an_implementation_counts_wherever_it_is_written() {
        let read = |sources: &[&str]| crate::merge(sources.iter().flat_map(|source| api(source)).collect());
        let types = "module m;\n\npub type P = { pub x: Int };\n";
        let traits = "module m::t;\n\npub trait Named { fn name(self) -> Int; }\n";
        let body = "impl Named for P { fn name(self) -> Int { 1 } }\n\nimpl P { pub fn twice(self) -> Int { 2 } }\n";
        let apart = format!("module m::i;\n\nimport m::{{P}};\nimport m::t::{{Named}};\n\n{body}");
        let beside = format!("module m;\n\nimport m::t::{{Named}};\n\npub type P = {{ pub x: Int }};\n\n{body}");
        let before = read(&[types, traits, &apart]);
        let gone = diff(&before, &read(&[types, traits]));
        let paths: Vec<&str> = gone.iter().map(Change::path).collect();
        assert_eq!(paths, ["m::methods P", "trait implementation m::t::Named for m::P"]);
        let moved = diff(&before, &read(&[&beside, traits]));
        assert!(moved.is_empty(), "{moved:?}");

        let private = "module m;\n\nimport a::{Named};\n\ntype Own = { x: Int };\n\nimpl Named for Own { fn name(self) -> Int { 1 } }\n";
        assert!(diff(&api(private), &api("module m;\n")).is_empty(), "nobody else could use it");
    }

    /// The bounds are on the `impl`, and the method reads the same.
    #[test]
    fn a_methods_bounds_are_part_of_it() {
        let of = |bound: &str| {
            api(&format!(
                "module m;\n\npub type Cell<A> = {{ pub at: A }};\n\nimpl<A: {bound}> Cell<A> {{ pub fn get(self) -> Int {{ 1 }} }}\n\n\
                 impl<A> Cell<A> {{ pub fn set(self) -> Int {{ 1 }} }}\n"
            ))
        };
        let changes = diff(&of("Show"), &of("Ord"));
        assert!(
            matches!(&changes[..], [Change::Changed { path, before, after }]
                if path == "m::methods Cell<A>::function get" && before != after),
            "{changes:?}"
        );
    }

    /// **A row is spliced where it is named, exported or not**, so a private
    /// one that a public function is written `with` is as much a part of its
    /// signature. Exporting it changes nothing for its callers.
    #[test]
    fn a_private_row_a_signature_names_is_part_of_it() {
        let before = "module m;\n\npub effect Db { query: (String) -> Int }\n\npub effect Ticks { now: () -> Int }\n\n\
                      row Deps = { db: Db };\n\nrow Own = { db: Db };\n\n\
                      pub fn work() -> Int with Deps { db.query(\"x\") }\n\nfn own() -> Int with Own { 1 }\n";
        let more = |row: &str| before.replace(&format!("row {row} = {{ db: Db }}"), &format!("row {row} = {{ db: Db, ticks: Ticks }}"));
        let changes = diff(&api(before), &api(&more("Deps")));
        assert_eq!(changes.iter().map(Change::path).collect::<Vec<_>>(), ["m::row Deps"]);
        assert_eq!(required(&changes, 1), Bump::Major);
        assert!(diff(&api(before), &api(&more("Own"))).is_empty(), "no exported signature names it");
        let exported = diff(&api(before), &api(&before.replace("row Deps", "pub row Deps")));
        assert!(!exported.iter().any(Change::is_breaking), "{exported:?}");
        let private = diff(&api(&before.replace("row Deps", "pub row Deps")), &api(before));
        assert_eq!(required(&private, 1), Bump::Major, "nobody else can name it now");
    }

    /// The members of a removed type are not listed one by one: the type
    /// going is the line somebody needs to read.
    #[test]
    fn a_removed_type_is_one_change() {
        let gone = V1
            .replace("pub type Shape = | Circle(Int) | Square(Int);\n\n", "")
            .replace("(s: Shape)", "(s: Int)");
        let changes = diff(&api(V1), &api(&gone));
        let removed: Vec<&str> = changes
            .iter()
            .filter_map(|c| match c {
                Change::Removed { path, .. } => Some(path.as_str()),
                Change::Changed { .. } | Change::Added { .. } => None,
            })
            .collect();
        assert_eq!(removed, ["shapes::type Shape"], "{changes:?}");
    }
}
