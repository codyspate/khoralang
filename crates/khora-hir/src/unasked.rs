//! An operation of an effect, called by a function that never asked for one.
//!
//! **What this prevents: a missing `with` line explained as a misspelling.**
//! A function that calls `users.find_name(id)` with its `with { users: Users }`
//! deleted was told ``cannot find `users` in this scope; did you mean
//! `Users`?``, and `Users.find_name(id)` does not compile either. Nothing in
//! that sentence says that `find_name` belongs to an effect, or that a
//! function gets one by asking in its signature, which is what a reader new to
//! the language is missing.
//!
//! [`crate::missing_capability`] answers the same question from the label
//! alone, so it knows only the labels some `with` clause in the program
//! already uses. Deleting the only one leaves it nothing to go on. This asks
//! about the operation, which the effect's declaration still has.
//!
//! **What it costs:** the declarations of the effects this file can name, and
//! every module's exports when none of those fits, but only for a file with a
//! receiver that did not resolve.

use khora_db::{Db, SourceFile};
use khora_syntax::ast::{self, AstNode};

use crate::capabilities::{effect_home, has_real, known_label, label_of, labels_in};
use crate::{file_scope, item_map, module_api, ItemKind, ModulePath};

/// A name that did not resolve and was written in front of a `.`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receiver {
    /// Each operation read through it, in the order written: more than one
    /// when a closure mentions one capability twice.
    pub operations: Vec<String>,
    /// Whether the first was called, and not passed somewhere as a value.
    pub called: bool,
}

/// One mention of a name that did not resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub label: String,
    /// `None` for a name used by itself, `f(users)`.
    pub receiver: Option<Receiver>,
    /// Whether a local's name is a letter or two away. The likelier mistake is
    /// then the spelling, unless the name is exactly what an effect with the
    /// operation is called: `users.find_name(user)` beside a parameter `user`.
    pub near_local: bool,
    /// Whether a constant's is. A handler is often one, and `no_user.count()`
    /// beside `no_users` is not a call for a second.
    pub near_constant: bool,
}

/// What to say about one [`Mention`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Message(String),
    /// An earlier mention of the same name has the message. One missing line
    /// is one mistake, however many calls it was for.
    Already,
    /// No effect accounts for the name, so whatever was going to be said of it
    /// stands.
    Nothing,
}

/// What to say about each of `mentions`, the names that the body `key` of
/// `file` could not resolve.
///
/// All of a body's at once, because the row a message shows is the one the
/// function should end up with: shown one label each, following either of two
/// messages would leave the other's error standing.
pub fn unasked(db: &dyn Db, file: SourceFile, key: &str, mentions: &[Mention]) -> Vec<Said> {
    let nothing = || vec![Said::Nothing; mentions.len()];
    if mentions.iter().all(|m| m.receiver.is_none()) {
        return nothing();
    }
    let Some(asker) = asker(db, file, key) else { return nothing() };

    // One answer per name, from every operation it was used for.
    let mut found: Vec<(&str, Found)> = Vec::new();
    for mention in mentions {
        if found.iter().any(|(label, _)| *label == mention.label) {
            continue;
        }
        let same = || mentions.iter().filter(|m| m.label == mention.label);
        let operations: Vec<&str> =
            same().filter_map(|m| m.receiver.as_ref()).flat_map(|r| &r.operations).map(String::as_str).collect();
        if operations.is_empty() {
            continue;
        }
        let near = same().any(|m| m.near_local || m.near_constant);
        found.push((&mention.label, find(db, file, &mention.label, &operations, near)));
    }
    let missing: Vec<(&str, &Effect)> = found
        .iter()
        .filter_map(|(label, found)| match found {
            Found::One(effect) if asker.holds(effect).is_none() => Some((*label, effect)),
            Found::One(_) | Found::Several(_) | Found::None => None,
        })
        .collect();

    let mut told: Vec<&str> = Vec::new();
    // The first mention that says which operation is the one to explain.
    let first = |label: &str| mentions.iter().position(|m| m.label == label && m.receiver.is_some());
    let mut out = Vec::with_capacity(mentions.len());
    for (index, mention) in mentions.iter().enumerate() {
        let answer = found.iter().find(|(label, _)| *label == mention.label).map(|(_, found)| found);
        let (Some(answer), Some(at)) = (answer, first(&mention.label)) else {
            out.push(Said::Nothing);
            continue;
        };
        if matches!(answer, Found::None) {
            out.push(Said::Nothing);
            continue;
        }
        if index != at || told.contains(&mention.label.as_str()) {
            out.push(Said::Already);
            continue;
        }
        told.push(&mention.label);
        let Some(receiver) = &mention.receiver else {
            out.push(Said::Nothing);
            continue;
        };
        out.push(match answer {
            Found::None => Said::Nothing,
            Found::One(effect) => Said::Message(match asker.holds(effect) {
                Some(other) => asker.under_another_label(&mention.label, effect, &other),
                None => asker.lacks(db, file, &mention.label, receiver, effect, &missing),
            }),
            Found::Several(effects) => Said::Message(asker.lacks_one_of(&mention.label, receiver, effects)),
        });
    }
    out
}

/// What to say about `name`, which the body `key` of `file` used by itself
/// and could not resolve, when it is an operation of an effect.
///
/// **`count()` for `users.count()` was "cannot find `count`"**, and the page
/// that lists `count` under the effect does not show the label. An effect the
/// function holds answers first. Any other has to be the only one in the file
/// with the operation, and is not suggested over a function of that name that
/// some module exports.
pub fn bare_operation(db: &dyn Db, file: SourceFile, key: &str, name: &str) -> Option<String> {
    let asker = asker(db, file, key)?;
    let having: Vec<Effect> = in_scope(db, file)
        .into_iter()
        .filter(|(_, declares)| declares.iter().any(|d| d == name))
        .map(|(effect, _)| effect)
        .collect();
    let start = |effect: &Effect| {
        format!("cannot find `{name}` in this scope; it is an operation of the effect `{}`", effect.name)
    };
    if let Asker::Function { name: function, .. } = &asker {
        if let Some((effect, label)) = having.iter().find_map(|e| Some((e, asker.holds(e)?))) {
            return Some(format!(
                "{}, which `{function}` has as `{label}`: write `{label}.{name}(..)`",
                start(effect)
            ));
        }
    }
    let [effect] = having.as_slice() else { return None };
    if crate::import_from(db, file, name, crate::Position::Value).is_some() {
        return None;
    }
    // Nothing asks for it yet, so the label is the reader's to choose.
    let label = label_of(db, file, &effect.home, &effect.declared).unwrap_or_else(|| {
        let mut letters = effect.name.chars();
        letters.next().map(|first| first.to_lowercase().chain(letters).collect()).unwrap_or_default()
    });
    Some(format!("{}, called on the name that holds one, as `{label}.{name}(..)`", start(effect)))
}

/// An effect with the operation that was called.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Effect {
    /// Its name in this file, or its own where the file does not import it.
    name: String,
    /// Its name where it is declared.
    declared: String,
    /// `None` for this file's own, when the file declares no module.
    home: Option<ModulePath>,
    in_scope: bool,
    /// Whether it takes type arguments, which nothing here can choose.
    generic: bool,
}

impl Effect {
    /// As a row writes it.
    fn written(&self) -> String {
        if self.generic { format!("{}<..>", self.name) } else { self.name.clone() }
    }

    /// Whether `label` is the effect's name in lower case, or how `std` would
    /// shorten a name of two words: `http_client` for `HttpClient`.
    fn is_called(&self, label: &str) -> bool {
        let plain = |s: &str| s.chars().filter(|c| *c != '_').flat_map(char::to_lowercase).collect::<String>();
        let label = plain(label);
        label == plain(&self.name) || label == plain(&self.declared)
    }

    fn import(&self) -> Option<String> {
        let home = self.home.as_ref().filter(|_| !self.in_scope)?;
        Some(format!("`import {}::{{{}}};`", home.segments().join("::"), self.declared))
    }
}

/// The effects that account for a name.
enum Found {
    None,
    One(Effect),
    Several(Vec<Effect>),
}

/// Which effect `label` was meant to be, going by what was asked of it.
///
/// **An effect this file does not import has to be called what was written**,
/// or be what the program calls by that label. `std`'s effects have operations
/// named `start`, `run`, `send` and `read`: going by the operation alone told
/// a program with an undeclared `server` to ask for `Tracer`.
fn find(db: &dyn Db, file: SourceFile, label: &str, operations: &[&str], near: bool) -> Found {
    let labeled_here = labels_in(db, file, label)
        .and_then(|k| effect(db, file, &k.effect, k.home, true))
        .filter(|(_, declares)| fits(declares, operations));
    if let Some((effect, _)) = labeled_here {
        return Found::One(effect);
    }

    let mut here = in_scope(db, file);
    here.retain(|(_, declares)| fits(declares, operations));
    // Every operation the name was used for, when some effect has them all.
    if here.iter().any(|(_, declares)| operations.iter().all(|o| declares.iter().any(|d| d == o))) {
        here.retain(|(_, declares)| operations.iter().all(|o| declares.iter().any(|d| d == o)));
    }
    let mut here: Vec<Effect> = here.into_iter().map(|(effect, _)| effect).collect();
    if let Some(at) = here.iter().position(|e| e.is_called(label)) {
        return Found::One(here.swap_remove(at));
    }
    let conventional = known_label(db, file, label);
    if let Some(at) = conventional
        .as_ref()
        .and_then(|k| here.iter().position(|e| e.home == k.home && e.declared == k.effect))
    {
        return Found::One(here.swap_remove(at));
    }
    if !here.is_empty() {
        return match (near, here.len()) {
            (true, _) => Found::None,
            (false, 1) => Found::One(here.swap_remove(0)),
            (false, _) => Found::Several(here),
        };
    }

    if let Some(known) = conventional {
        return match effect(db, file, &known.effect, known.home, false) {
            Some((effect, declares)) if fits(&declares, operations) => Found::One(effect),
            Some(_) | None => Found::None,
        };
    }
    let mut elsewhere = exported_as(db, file, label);
    elsewhere.retain(|(_, declares)| fits(declares, operations));
    match elsewhere.len() {
        1 => Found::One(elsewhere.swap_remove(0).0),
        _ => Found::None,
    }
}

/// Whether an effect declaring `declares` has the operation the message will
/// name.
fn fits(declares: &[String], operations: &[&str]) -> bool {
    operations.first().is_some_and(|first| declares.iter().any(|d| d == first))
}

/// The effects `file` can name, with their operations, in the order declared
/// and then imported.
fn in_scope(db: &dyn Db, file: SourceFile) -> Vec<(Effect, Vec<String>)> {
    let items = item_map(db, file);
    let own = items.items.iter().filter(|i| i.kind == ItemKind::Effect).map(|i| &i.name);
    let imported = file_scope(db, file)
        .origins
        .iter()
        .filter(|o| o.kind == ItemKind::Effect && items.item(&o.local).is_none())
        .map(|o| &o.local);
    let mut out: Vec<(Effect, Vec<String>)> = Vec::new();
    for name in own.chain(imported) {
        let Some(home) = effect_home(db, file, name) else { continue };
        let Some(found) = effect(db, file, name, home, true) else { continue };
        if !out.iter().any(|(e, _)| e.home == found.0.home && e.declared == found.0.declared) {
            out.push(found);
        }
    }
    out
}

/// The public effects of other modules whose name in lower case is `label`.
fn exported_as(db: &dyn Db, file: SourceFile, label: &str) -> Vec<(Effect, Vec<String>)> {
    let Some(root) = khora_db::source_root(db) else { return Vec::new() };
    let mut out: Vec<(Effect, Vec<String>)> = Vec::new();
    for other in root.files(db) {
        let api = module_api(db, *other);
        let Some(module) = &api.module else { continue };
        for item in api.items.iter().filter(|i| i.is_public && i.kind == ItemKind::Effect) {
            let Some(found) = effect(db, file, &item.name, Some(module.clone()), false) else { continue };
            // One module may be several files, one to a platform.
            if found.0.is_called(label) && !out.iter().any(|(e, _)| *e == found.0) {
                out.push(found);
            }
        }
    }
    out
}

/// The effect `name` of the module `home`, and its operations. `name` is what
/// `file` calls it when `in_scope`, and its own name otherwise.
fn effect(
    db: &dyn Db,
    file: SourceFile,
    name: &str,
    home: Option<ModulePath>,
    in_scope: bool,
) -> Option<(Effect, Vec<String>)> {
    let own = item_map(db, file).item(name).is_some();
    let origin = file_scope(db, file).origins.iter().find(|o| match in_scope {
        true => !own && o.local == name,
        false => o.name == name && Some(&o.module) == home.as_ref(),
    });
    let declared = origin.map_or(name, |o| o.name.as_str());
    let here = item_map(db, file).module == home;
    let source = match &home {
        Some(home) if !here => crate::module_graph(db, khora_db::source_root(db)?).file(home)?,
        Some(_) | None => file,
    };
    khora_db::parse(db, source).source_file().decls().find_map(|decl| {
        let ast::Decl::Effect(e) = decl else { return None };
        if e.name().and_then(|n| n.ident()).as_deref() != Some(declared) {
            return None;
        }
        let effect = Effect {
            name: origin.map_or(name, |o| o.local.as_str()).to_string(),
            declared: declared.to_string(),
            home: home.clone(),
            in_scope: here || origin.is_some(),
            generic: e.type_params().is_some(),
        };
        Some((effect, e.operations().filter_map(|f| f.name()?.ident()).collect()))
    })
}

/// Whether `file`'s `main` is one a build runs: `src/main.kh`, a file in
/// `src/bin/`, or a file outside any `src` -- a script, run directly. The
/// same layout rule `misplaced-main` applies, so the warning and this agree
/// about which `main` is the program.
///
/// **A `src` that is only a directory's name is not a package's.** A script
/// in `~/src/notes/` has a `src` above it and no manifest beside that `src`,
/// and its `main` is a program like any script's. Asked of the disk, and only
/// for a file the layout does not already answer yes for.
pub fn could_be_entry_point(db: &dyn Db, file: SourceFile) -> bool {
    let parts: Vec<String> = file
        .path(db)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let Some(src) = parts.iter().rposition(|part| part == "src") else { return true };
    let by_layout = match &parts[src + 1..] {
        [only] => only == "main.kh",
        [folder, _file] => folder == "bin",
        _ => false,
    };
    // By the real path, so that `src/notes/x.kh` run from the home directory
    // is asked about the same `src` as when it is named in full.
    let beside_a_manifest = || match file.path(db).canonicalize() {
        Ok(real) => real
            .ancestors()
            .find(|dir| dir.file_name().is_some_and(|name| name == "src"))
            .and_then(|src| src.parent())
            .is_some_and(|package| package.join("khora.toml").is_file()),
        // Not on disk, so nothing says it is a script.
        Err(_) => true,
    };
    by_layout || !beside_a_manifest()
}

/// What to say to a `main` that no build starts and that needs a capability.
/// Neither usual remedy compiles there: a row on a `main` is refused, and so is
/// a real capability outside a program's own `main`.
pub const NOT_A_PROGRAMS_MAIN: &str = "this `main` is not a program's: a package's programs are `src/main.kh` and \
                                       each file in `src/bin`. Move `main` to one of those, or give it another \
                                       name and take the capability from the caller";

/// What the body that made a call is, which decides how it gets a capability.
enum Asker {
    Function {
        /// As a reader would write it: `Desk::ask` for a method.
        name: String,
        decl: ast::FnDecl,
        /// The trait whose method this is the body of: its row is the trait's
        /// to give, and one written only here is no caller's to supply.
        of_trait: Option<OfTrait>,
    },
    /// Nothing in the program calls it, so a row on it is refused and it makes
    /// what it needs.
    Entry {
        /// The subject of a sentence: `` `main` ``, or ``this `test` ``.
        subject: String,
        /// Why asking is not an answer here, up to its "so".
        place: String,
    },
    /// A `main` that no build starts: [`NOT_A_PROGRAMS_MAIN`].
    StrayMain,
}

/// The trait a method's signature belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfTrait {
    /// As this file calls it.
    pub name: String,
    /// The module of `std` that declares it, `None` for any other: `std`'s
    /// signatures are not the reader's to change.
    pub of_std: Option<ModulePath>,
}

/// The trait whose method the body `key` of `file` is, `None` for a body that
/// is no trait impl's.
pub fn trait_of(db: &dyn Db, file: SourceFile, key: &str) -> Option<OfTrait> {
    match asker(db, file, key)? {
        Asker::Function { of_trait, .. } => of_trait,
        Asker::Entry { .. } | Asker::StrayMain => None,
    }
}

/// Where a `with` clause goes in the signature of the body `key` of `file`,
/// as [`after`] says it, so that a message about a call and one about an
/// operation send the reader to one place.
pub fn clause_place(db: &dyn Db, file: SourceFile, key: &str) -> Option<String> {
    match asker(db, file, key)? {
        Asker::Function { decl, .. } => Some(after(&decl)),
        Asker::Entry { .. } | Asker::StrayMain => None,
    }
}

/// The declaration `key` was lowered from; `None` for a body the compiler
/// wrote, which has no signature to change.
fn asker(db: &dyn Db, file: SourceFile, key: &str) -> Option<Asker> {
    let block = |word: &str| Asker::Entry {
        subject: format!("this `{word}`"),
        place: format!("A `{word}` has no caller"),
    };
    let std = |m: &ModulePath| m.segments().first().is_some_and(|first| first == "std");
    let declared = |name: String| {
        let origin = file_scope(db, file).origins.iter().find(|o| o.local == name);
        let ours = item_map(db, file).item(&name).is_some() || item_map(db, file).module.as_ref().is_some_and(std);
        let of_std = origin.map(|o| o.module.clone()).filter(|home| !ours && std(home));
        OfTrait { name, of_std }
    };
    let method = |owner: &str, of_trait: Option<OfTrait>, functions: Vec<ast::FnDecl>| {
        let wanted = key.strip_prefix(owner)?.strip_prefix("::")?;
        let decl = functions.into_iter().find(|f| f.body().is_some() && f.name().and_then(|n| n.ident()).as_deref() == Some(wanted))?;
        let owner = owner.split_once('#').map_or(owner, |(_, head)| head);
        Some(Asker::Function { name: format!("{owner}::{wanted}"), decl, of_trait })
    };
    khora_db::parse(db, file).source_file().decls().enumerate().find_map(|(index, decl)| match decl {
        ast::Decl::Fn(f) => {
            let name = f.name().and_then(|n| n.ident()).filter(|n| n == key && f.body().is_some())?;
            let place = if name == "main" && !could_be_entry_point(db, file) {
                return Some(Asker::StrayMain);
            } else if name == "main" {
                "`main` is where the program starts".to_string()
            } else if f.is_extern() {
                format!("`{name}` is called from outside the program")
            } else {
                return Some(Asker::Function { name, decl: f, of_trait: None });
            };
            Some(Asker::Entry { subject: format!("`{name}`"), place })
        }
        ast::Decl::Trait(t) => method(&t.name()?.ident()?, None, t.functions().collect()),
        ast::Decl::Impl(i) => {
            let of_trait = i.trait_().as_ref().and_then(crate::body::type_head).map(declared);
            method(&crate::body::impl_key(&i), of_trait, i.functions().collect())
        }
        ast::Decl::Test(_) => (crate::test_key(index) == key).then(|| block("test")),
        ast::Decl::Bench(_) => (crate::test_key(index) == key).then(|| block("bench")),
        _ => None,
    })
}

/// A `with` clause, taken apart.
#[derive(Default)]
struct Row {
    /// `label: Type`, as written.
    fields: Vec<(String, String)>,
    /// `'r`, and any whole row merged in.
    rest: Vec<String>,
    /// A `row` named by itself, `with Deps`, which has no braces to add to.
    named: Option<String>,
}

/// Source text on one line, for a message.
fn text_of(node: &impl AstNode) -> String {
    node.syntax().text().to_string().split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Row {
    fn of(decl: &ast::FnDecl) -> Row {
        let mut row = Row::default();
        match decl.with_clause().and_then(|c| c.row()) {
            Some(ast::Type::Record(record)) => {
                let tail = record.row_tail();
                let nested: Vec<ast::Field> = tail.iter().flat_map(|t| t.fields().collect::<Vec<_>>()).collect();
                for field in record.fields().chain(nested) {
                    let (Some(label), Some(ty)) = (field.name().and_then(|n| n.ident()), field.ty()) else { continue };
                    row.fields.push((label, text_of(&ty)));
                }
                row.rest = tail.iter().flat_map(|t| t.types().map(|ty| text_of(&ty)).collect::<Vec<_>>()).collect();
            }
            Some(ast::Type::Path(path)) if path.row_var().is_none() => row.named = Some(text_of(&path)),
            Some(other) => row.rest.push(text_of(&other)),
            None => {}
        }
        row
    }

    /// Whether the clause names `effect` and no label for it: `with Users`,
    /// or `with { Users }`. Both parse, as a row called `Users`.
    fn names_bare(&self, effect: &Effect) -> bool {
        self.named.iter().chain(&self.rest).any(|written| *written == effect.name)
    }

    /// The row with `missing` added, and without the effects of it that were
    /// named bare.
    fn with(&self, missing: &[(&str, &Effect)]) -> String {
        let bare = |written: &&String| missing.iter().any(|(_, e)| e.name == **written);
        let mut out: Vec<String> = self.rest.iter().filter(|r| !bare(r)).cloned().collect();
        let own = self.fields.iter().map(|(label, ty)| format!("{label}: {ty}"));
        let added = missing.iter().map(|(label, effect)| format!("{label}: {}", effect.written()));
        out.push(own.chain(added).collect::<Vec<_>>().join(", "));
        format!("with {{ {} }}", out.join(" | "))
    }
}

impl Asker {
    /// The label this function already has `effect` under, from its row or its
    /// parameters.
    fn holds(&self, effect: &Effect) -> Option<String> {
        let Asker::Function { decl, .. } = self else { return None };
        let is = |ty: &str| ty.split('<').next().is_some_and(|head| head.trim() == effect.name);
        let from_row = Row::of(decl).fields.into_iter().find(|(_, ty)| is(ty)).map(|(label, _)| label);
        let mut params = decl.params().into_iter().flat_map(|p| p.params().collect::<Vec<_>>());
        from_row.or_else(|| {
            params.find(|p| p.ty().is_some_and(|ty| is(&text_of(&ty)))).and_then(|p| p.name()?.ident())
        })
    }

    /// The effect is here, called something else. Ends as a misspelling does,
    /// so that the editor offers the same edit.
    fn under_another_label(&self, label: &str, effect: &Effect, other: &str) -> String {
        let name = match self {
            Asker::Function { name, .. } => format!("`{name}`"),
            Asker::Entry { subject, .. } => subject.clone(),
            Asker::StrayMain => "`main`".to_string(),
        };
        format!(
            "cannot find `{label}` in this scope; {name} has the effect `{}` as `{other}`; did you mean `{other}`?",
            effect.name
        )
    }

    /// The effect is nowhere in the function, and one fits.
    fn lacks(
        &self,
        db: &dyn Db,
        file: SourceFile,
        label: &str,
        receiver: &Receiver,
        effect: &Effect,
        missing: &[(&str, &Effect)],
    ) -> String {
        let does = uses(label, receiver);
        let imports: Vec<String> = missing.iter().filter_map(|(_, e)| e.import()).collect();
        let import = at_the_top(&imports);
        match self {
            Asker::Function { name, decl, of_trait } => {
                let row = Row::of(decl);
                let bare = row.names_bare(effect);
                let problem = if bare {
                    format!("its `with` names the effect `{}` without a label", effect.name)
                } else {
                    format!("its signature does not ask for the effect `{}`", effect.name)
                };
                let remedy = match (of_trait, &row.named, decl.with_clause()) {
                    (Some(OfTrait { name, of_std: Some(home) }), ..) => format!(
                        "Its signature is the trait `{name}`'s, which `{}` declares without it: make the call in \
                         a function that has `{}`, and give this method the result",
                        home.segments().join("::"),
                        row.with(missing)
                    ),
                    (Some(OfTrait { name, of_std: None }), ..) => format!(
                        "Its signature is the trait `{name}`'s, so write `{}` {} in both",
                        row.with(missing),
                        after(decl)
                    ),
                    (None, Some(named), _) if !bare => {
                        format!("Add `{label}: {}` to the row `{named}`", effect.written())
                    }
                    (None, _, Some(_)) => format!("Make its row `{}`", row.with(missing)),
                    (None, _, None) => format!("Add `{}` {}", row.with(missing), after(decl)),
                };
                format!("`{name}` {does}, but {problem}. {remedy}{import}")
            }
            Asker::StrayMain => format!(
                "`main` {does}, but nothing here provides `{label}: {}`, and {NOT_A_PROGRAMS_MAIN}",
                effect.written()
            ),
            Asker::Entry { subject, place } => {
                let mut unmade: Vec<String> = Vec::new();
                let mut lending = String::new();
                let mut bindings: Vec<String> = Vec::new();
                let mut imports: Vec<String> = Vec::new();
                for (label, effect) in missing {
                    if let Some(lent) = lent(db, file, &effect.home, &effect.declared) {
                        lending.push_str(&lent);
                        continue;
                    }
                    imports.extend(effect.import());
                    let handler = handler_for(db, file, &effect.home, &effect.declared, &effect.name);
                    bindings.push(format!("{label}: {}", handler.unwrap_or_else(|| {
                        unmade.push(format!("a `handler for {} {{ .. }}`", effect.name));
                        "..".to_string()
                    })));
                }
                let start = format!(
                    "{subject} {does}, but nothing here provides `{label}: {}`. {place}, so",
                    effect.written()
                );
                if bindings.is_empty() {
                    return format!("{start} no row can supply it{lending}");
                }
                let handlers = match unmade.as_slice() {
                    [] => String::new(),
                    all => format!(", giving it {}", all.join(" and ")),
                };
                format!(
                    "{start} it makes its own: `with {{ {} }} {{ .. }}` around the call{handlers}{}{lending}",
                    bindings.join(", "),
                    at_the_top(&imports)
                )
            }
        }
    }

    /// Several effects this file can name have the operation, and nothing
    /// about the label says which was meant.
    fn lacks_one_of(&self, label: &str, receiver: &Receiver, effects: &[Effect]) -> String {
        let does = uses(label, receiver);
        let operation = receiver.operations.first().map_or("", String::as_str);
        let quoted: Vec<String> = effects.iter().map(|e| format!("`{}`", e.name)).collect();
        let have = match quoted.as_slice() {
            [first, second] => format!("{first} and {second} both have it"),
            [init @ .., last] => format!("{} and {last} all have it", init.join(", ")),
            [] => String::new(),
        };
        match self {
            // As in `lacks`: a row on the impl's method alone is refused.
            Asker::Function { name, of_trait: Some(of), .. } => {
                let problem = format!(
                    "`{name}` {does}, but its signature does not ask for an effect that has `{operation}`. {have}. \
                     Its signature is the trait `{}`'s",
                    of.name
                );
                match &of.of_std {
                    Some(home) => format!(
                        "{problem}, which `{}` declares without one: make the call in a function that asks for \
                         the one you mean, and give this method the result",
                        home.segments().join("::")
                    ),
                    None => format!("{problem}, so write `{label}: ..` in the `with` of both, with the one you mean"),
                }
            }
            Asker::Function { name, decl, of_trait: None } => {
                let rows: Vec<String> = effects
                    .iter()
                    .map(|e| match decl.with_clause() {
                        Some(_) => format!("`{label}: {}`", e.written()),
                        None => format!("`with {{ {label}: {} }}`", e.written()),
                    })
                    .collect();
                let place = match decl.with_clause() {
                    Some(_) => "to its `with`".to_string(),
                    None => after(decl),
                };
                format!(
                    "`{name}` {does}, but its signature does not ask for an effect that has `{operation}`. \
                     {have}: add {} {place}",
                    rows.join(" or ")
                )
            }
            Asker::StrayMain => {
                format!("`main` {does}, but nothing here provides `{label}`, and {NOT_A_PROGRAMS_MAIN}. {have}")
            }
            Asker::Entry { subject, place } => format!(
                "{subject} {does}, but nothing here provides `{label}`. {have}. {place}, so it makes its own: \
                 `with {{ {label}: .. }} {{ .. }}` around the call, giving it a handler for the one you mean"
            ),
        }
    }
}

/// The end of a message that adds `imports`, each a line in backticks.
fn at_the_top(imports: &[String]) -> String {
    match imports {
        [] => String::new(),
        lines => format!(", with {} at the top of the file", lines.join(" and ")),
    }
}

/// How an entry point gets a `Scope` or a `Nursery`, `None` for any other
/// effect.
///
/// **Neither has a real one to make.** `scoped` and `nursery` lend it to the
/// function they are given, so those are what a message shows; `with { scope:
/// .. }` leaves the reader nothing to write.
pub fn lent(db: &dyn Db, file: SourceFile, home: &Option<ModulePath>, effect: &str) -> Option<String> {
    if home.as_ref()?.segments().join("::") != "std::core" {
        return None;
    }
    let function = match effect {
        "Scope" => "scoped",
        "Nursery" => "nursery",
        _ => return None,
    };
    let import = match file_scope(db, file).names.iter().any(|(name, _)| name == function) {
        true => String::new(),
        false => format!(" (`import std::core::{{{function}}};`)"),
    };
    Some(format!(". `{function}(fn () => ..)`{import} around the call lends it a `{effect}`"))
}

/// `` calls `users.find_name` ``.
fn uses(label: &str, receiver: &Receiver) -> String {
    let verb = if receiver.called { "calls" } else { "uses" };
    let operation = receiver.operations.first().map_or("", String::as_str);
    format!("{verb} `{label}.{operation}`")
}

/// Where a `with` clause goes in a signature that has none.
fn after(decl: &ast::FnDecl) -> String {
    match decl.return_type() {
        None => "after its parameters".to_string(),
        // Unbracketed, the row is read as the returned function's own.
        Some(ty @ ast::Type::Fn(_)) => format!("after its return type in brackets, `-> ({})`", text_of(&ty)),
        Some(_) => "after its return type".to_string(),
    }
}

/// What to install for the effect that `home` declares as `declared` and `file`
/// calls `name`: the real one, or a handler this file already has. `None` when
/// there is neither, and the reader has to write one.
pub fn handler_for(
    db: &dyn Db,
    file: SourceFile,
    home: &Option<ModulePath>,
    declared: &str,
    name: &str,
) -> Option<String> {
    if has_real(db, file, home, declared) {
        return Some(format!("{name}::real()"));
    }
    khora_db::parse(db, file).source_file().decls().find_map(|decl| {
        let ast::Decl::Const(constant) = decl else { return None };
        let Some(ast::Expr::Handler(handler)) = constant.initializer() else { return None };
        if handler.effect()?.text_path() != name {
            return None;
        }
        match constant.pat()? {
            ast::Pat::Ident(name) => name.name()?.ident(),
            _ => None,
        }
    })
}
