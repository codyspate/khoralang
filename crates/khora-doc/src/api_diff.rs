//! The public API difference between two releases, from the model `khora doc`
//! already builds.
//!
//! **What this prevents: a release whose version bump is smaller than its
//! API change.** `khora publish` refuses one, so a dependent asking for
//! `"1.2"` is never handed a 1.3.0 that removed what it called.
//!
//! Syntactic, like the rest of this crate: it compares each public item's
//! rendered signature, so it sees a removed function, a changed parameter, a
//! new `raises` row or a new capability in a signature or in a public `row`
//! one names, a case added to a variant type. **It does not see a behavior
//! change**, and it reports a
//! signature that was only re-spelled (a type alias swapped for its
//! definition, a reordered row) as a change, and a record that gained a field
//! as changed, because the declaration's text did. Every one of those errors
//! runs toward "breaking", which is the safe direction for a check that gates
//! a release: the cost is an occasional bump larger than needed, never one too
//! small.

use std::collections::BTreeMap;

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
    /// New. Breaking only where every implementor or every `match` has to
    /// handle it: an operation of an effect, a function or associated type
    /// of a trait, a case of a variant type.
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

/// One public item or member: its signature, its kind, and the kind of the
/// item it belongs to, if it is a member.
struct Entry {
    signature: String,
    kind: Kind,
    parent: Option<Kind>,
}

/// Every public item, keyed by where it is.
fn flatten(modules: &[Module]) -> BTreeMap<String, Entry> {
    let mut out = BTreeMap::new();
    for module in modules {
        let prefix = module.path.clone().unwrap_or_default();
        for item in &module.items {
            let key = format!("{prefix}::{} {}", item.kind.describe(), item.name);
            for member in &item.members {
                out.insert(
                    member_key(&key, member),
                    Entry { signature: member.signature.clone(), kind: member.kind, parent: Some(item.kind) },
                );
            }
            out.insert(key, Entry { signature: item.signature.clone(), kind: item.kind, parent: None });
        }
    }
    out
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
/// line that matters.
pub fn diff(old: &[Module], new: &[Module]) -> Vec<Change> {
    let before = flatten(old);
    let after = flatten(new);
    let mut changes = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    // An item's key is a prefix of its members' keys, so in key order every
    // removed item is recorded before any of its members is reached.
    for (path, entry) in &before {
        match after.get(path) {
            None => {
                if entry.parent.is_some() && removed.iter().any(|item| path.starts_with(&format!("{item}::"))) {
                    continue;
                }
                if entry.parent.is_none() {
                    removed.push(path.clone());
                }
                changes.push(Change::Removed { path: path.clone(), before: entry.signature.clone() });
            }
            Some(now) if now.signature != entry.signature => changes.push(Change::Changed {
                path: path.clone(),
                before: entry.signature.clone(),
                after: now.signature.clone(),
            }),
            Some(_) => {}
        }
    }
    for (path, entry) in &after {
        if !before.contains_key(path) {
            changes.push(Change::Added { path: path.clone(), breaking: addition_breaks(entry.kind, entry.parent) });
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
