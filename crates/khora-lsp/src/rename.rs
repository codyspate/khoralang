//! Rename: every place a name stands, or a reason and no edit.
//!
//! **A rename that misses one place breaks a file nobody was looking at**, and
//! one that captures another name breaks nothing that anybody can see: `keep
//! || open` with `keep` renamed to `open` compiles, and answers differently.
//! So a rename here is planned, and then the program it would leave is read
//! before any edit is offered.
//!
//! # The plan
//!
//! [`plan`] collects the places from [`crate::names`]. A place spelled with
//! the name that cannot be read -- the file has an error there -- refuses the
//! rename and is named, because it may be one of them. So is anything where
//! the name is not only a name:
//!
//! - a derived `Show`, `Encode` or `Decode` writes the names of fields and
//!   cases into what the program prints, sends and reads;
//! - a function with a C symbol is linked by its name, and `main` is started
//!   by its name;
//! - a module's name goes with the file it is in, and a rename edits text.
//!
//! # The check
//!
//! [`kept`] records what every place spelled with the old name or the new one
//! means, by where the thing it names is declared; the server makes the edits
//! in its own database; [`Kept::broken_by`] asks again, and the server takes
//! the edits back. A file that writes either name may not gain an error. That
//! is what finds a capture, a collision, a method that a field hides, and two
//! impls that become ambiguous, without a rule for each.
//!
//! What it costs: every file the edits reach is checked twice more, once with
//! them and once when they are taken back. What it does not see: a project
//! that depends on this one and is not open, and text that is not Khora.

use std::collections::HashMap;
use std::path::PathBuf;

use khora_db::{Db, SourceFile};
use khora_hir::ItemKind;
use khora_syntax::ast::{self, AstNode};
use khora_syntax::SyntaxKind;
use text_size::{TextRange, TextSize};

use crate::names::{each_name, Mention, Names, Owner, Reading, Shorthand, Symbol, Word};

/// One place a rename edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Site {
    /// The name.
    pub range: TextRange,
    /// Set for a `{ name }` pattern, which is written out in full.
    pub shorthand: Option<Shorthand>,
}

/// A rename that may proceed, for any new name [`Plan::refuses`] takes.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The name now.
    pub name: String,
    /// The place the cursor is on.
    pub here: TextRange,
    /// Every place to edit, by file.
    pub sites: Vec<(SourceFile, Vec<Site>)>,
    symbol: Symbol,
    /// Whether it is one file's alias that is renamed, and not what it names.
    is_alias: bool,
}

/// What a rename is planned against.
pub struct Project<'a> {
    /// The database.
    pub db: &'a dyn Db,
    /// Its names.
    pub names: Names<'a>,
    /// Every file, in order.
    pub files: Vec<SourceFile>,
    /// Why a file may not be edited: a dependency's, or the standard
    /// library's.
    pub read_only: &'a dyn Fn(SourceFile) -> Option<&'static str>,
    /// The project's files for other platforms, which nothing here compiles.
    pub elsewhere: Vec<(PathBuf, String)>,
}

/// Traits, types and effects the compiler finds by their names, wherever they
/// are declared: `==` calls whatever `Eq` is in scope.
const FOUND_BY_NAME: [&str; 14] = [
    "Decode", "Encode", "Eq", "Hash", "Iterable", "Iterator", "List", "Nursery", "Ord", "Ordering", "Raised", "Show",
    "Step", "Opaque",
];

fn is_found_by_name(name: &str) -> bool {
    FOUND_BY_NAME.contains(&name)
        || khora_types::collides_with_a_builtin(name)
        || khora_types::stays_on_its_fiber(name)
        || khora_hir::is_builtin_type(name)
}

/// What renaming the name at `offset` would edit. `Ok(None)` where there is no
/// name, and an error where there is one that cannot be renamed in full.
pub fn plan(project: &Project<'_>, file: SourceFile, offset: TextSize) -> Result<Option<Plan>, String> {
    let names = &project.names;
    let Some((word, reading)) = names.at(file, offset) else { return Ok(None) };
    let text = word.text.clone();
    if text == "self" || text == "Self" {
        return Err(format!("`{text}` is part of the language and cannot be renamed."));
    }
    let mention = match reading {
        Reading::Names(mentions) => match mentions.into_iter().next() {
            Some(mention) => mention,
            None => return Ok(None),
        },
        Reading::Nothing if khora_hir::is_builtin_type(&text) => {
            return Err(format!("`{text}` is the language's own type and cannot be renamed."));
        }
        Reading::Nothing => return Ok(None),
        Reading::Unclear => {
            return Err(format!(
                "nothing says what `{text}` is here, so a rename could miss what it names.{}",
                remedy(project.db, file)
            ));
        }
    };
    let symbol = mention.symbol.clone();
    if mention.aliased {
        let sites = names.in_file(&symbol, file).into_iter().filter(|(w, m)| m.aliased && w.text == text);
        let sites = sites.map(|(w, _)| Site { range: w.range, shorthand: None }).collect();
        let sites = vec![(file, sites)];
        return Ok(Some(Plan { name: text, here: word.range, sites, symbol, is_alias: true }));
    }

    let declared = names.declared(&symbol);
    if let Some(why) = declared.iter().find_map(|d| (project.read_only)(d.file)) {
        return Err(match &symbol {
            Symbol::Member { owner, .. } => format!(
                "{why}: `{text}` is a trait member, declared by `{}` and named the same in every impl of it.",
                owner.1
            ),
            _ => format!("{why}."),
        });
    }
    if let Some(why) = refused(project, &symbol).or_else(|| two_files(project, &symbol)) {
        return Err(why);
    }

    let mut sites: Vec<(SourceFile, Vec<Site>)> = Vec::new();
    for (each, found) in names.everywhere(&symbol) {
        let found: Vec<(Word, Mention)> =
            found.into_iter().filter(|(w, m)| !m.aliased && !w.is_description()).collect();
        if found.is_empty() {
            continue;
        }
        if let Some(why) = (project.read_only)(each) {
            return Err(format!("{why}: `{text}` is written there too."));
        }
        if let Some((w, _)) = found.iter().find(|(_, m)| m.is_key) {
            return Err(format!(
                "`{text}` is also the key a `struct(..)` schema reads, at {}: renaming it would change what the \
                 program accepts. Say the key there first, with `key(\"{text}\", ..)` from `std::schema` around the \
                 field's schema.",
                place(project.db, each, w.range)
            ));
        }
        let ranges = found.iter().map(|(w, m)| Site { range: w.range, shorthand: m.shorthand }).collect();
        sites.push((each, ranges));
    }
    unclear(project, &symbol)?;
    if names.leaves_its_file(&symbol) {
        let is_label = matches!(symbol, Symbol::Local { .. });
        for (path, source) in &project.elsewhere {
            if writes(source, &text, is_label) {
                return Err(format!(
                    "`{}` is for another platform, so it is not checked here, and it writes `{text}`: renaming it \
                     could leave that file behind.",
                    path.display()
                ));
            }
        }
    }
    if sites.is_empty() {
        return Ok(None);
    }
    Ok(Some(Plan { name: text, here: word.range, sites, symbol, is_alias: false }))
}

/// Whether `source` writes `name`, or with `is_label`, writes it before a `:`.
fn writes(source: &str, name: &str, is_label: bool) -> bool {
    let mut found = false;
    each_name(source, &mut |text, labels| found |= text == name && (labels || !is_label));
    found
}

/// Why nothing says which file declares `symbol`: two are the same module.
///
/// A symbol is known by its module's name, so both files' `helper` would be
/// one and the rename would edit a program nobody asked about.
fn two_files(project: &Project<'_>, symbol: &Symbol) -> Option<String> {
    let module = match symbol {
        Symbol::Item { module, .. } => module,
        Symbol::Case { owner, .. }
        | Symbol::Field { owner, .. }
        | Symbol::Method { owner, .. }
        | Symbol::Member { owner, .. }
        | Symbol::Capability { effect: owner, .. } => owner.0.as_ref()?,
        Symbol::Module(_) | Symbol::TypeParam { .. } | Symbol::Local { .. } => return None,
    };
    let is_it = |f: &&SourceFile| khora_hir::item_map(project.db, **f).module.as_ref() == Some(module);
    let mut files = project.files.iter().filter(is_it).map(|f| f.path(project.db).display());
    let (first, second) = (files.next()?, files.next()?);
    Some(format!(
        "`{first}` and `{second}` are both the module `{}`, so nothing says which of them `{}` is in. Give one of \
         them a module of its own first.",
        module.segments().join("::"),
        symbol.name()
    ))
}

/// A place in the project spelled like `symbol` that cannot be read.
fn unclear(project: &Project<'_>, symbol: &Symbol) -> Result<(), String> {
    let name = symbol.name();
    let within = match symbol {
        // A binding ends where its declaration does; outside it only a label
        // can be the same thing.
        Symbol::Local { file, at, .. } | Symbol::TypeParam { file, at, .. } => {
            let tree = khora_db::parse(project.db, *file).syntax();
            let around = tree.children().find(|n| n.text_range().contains_range(*at)).map(|n| n.text_range());
            Some((*file, around.unwrap_or(tree.text_range())))
        }
        _ => None,
    };
    for file in &project.files {
        if !file.text(project.db).contains(name) || (project.read_only)(*file).is_some() {
            continue;
        }
        for word in project.names.words(*file, &|text| text == name) {
            let may_be_it = within.is_none_or(|(home, around)| home == *file && around.contains_range(word.range));
            if may_be_it && project.names.read(&word) == Reading::Unclear {
                return Err(format!(
                    "nothing says what `{name}` is at {}, so a rename could leave it behind.{}",
                    place(project.db, *file, word.range),
                    remedy(project.db, *file)
                ));
            }
        }
    }
    Ok(())
}

/// What to do about a name in `file` that cannot be read. Only where the file
/// has errors: they are why, nearly always, and a file without one has nothing
/// to fix.
fn remedy(db: &dyn Db, file: SourceFile) -> &'static str {
    let is_broken = !khora_db::parse(db, file).errors().is_empty() || !khora_types::diagnostics(db, file).is_empty();
    if is_broken { " Fix the errors in that file first." } else { "" }
}

/// Why `symbol`'s name is more than a name.
fn refused(project: &Project<'_>, symbol: &Symbol) -> Option<String> {
    let name = symbol.name();
    let declared = project.names.declared(symbol).into_iter().next();
    match symbol {
        Symbol::Module(path) => Some(format!(
            "renaming a module is not supported: `{}` goes with the file it is written in, and a rename edits text \
             without moving a file. Move the file, and change its `module` line and the imports of it.",
            path.segments().join("::")
        )),
        Symbol::Item { kind: ItemKind::Function, .. } => {
            let declared = declared?;
            let function = ast::FnDecl::cast(declared.node)?;
            if function.is_extern() {
                return Some(format!(
                    "`{name}` is also the symbol C knows it by, so renaming it would link another function or none."
                ));
            }
            if function.body().is_none() {
                return Some(format!("`{name}` has no body: what it does is found by its name."));
            }
            let starts = name == "main" && khora_hir::could_be_entry_point(project.db, declared.file);
            starts.then(|| "`main` is where the program starts, and it is found by that name.".to_string())
        }
        Symbol::Item { kind: ItemKind::Type | ItemKind::Effect | ItemKind::Trait, .. } if is_found_by_name(name) => {
            Some(format!("the compiler finds `{name}` by that name, so renaming it would change what programs mean."))
        }
        Symbol::Item { module, name: of, kind: ItemKind::Type } => {
            written_out(project, &(Some(module.clone()), of.clone()), &["Show", "Decode"], name)
        }
        Symbol::Case { owner, .. } => written_out(project, owner, &["Show", "Encode", "Decode"], name),
        // A payload's names are keys on the wire, and `Show` leaves them out.
        Symbol::Field { owner, case: Some(_), .. } => written_out(project, owner, &["Encode", "Decode"], name),
        Symbol::Field { owner, case: None, .. } => written_out(project, owner, &["Show", "Encode", "Decode"], name),
        Symbol::Item { .. }
        | Symbol::Method { .. }
        | Symbol::Member { .. }
        | Symbol::TypeParam { .. }
        | Symbol::Local { .. }
        | Symbol::Capability { .. } => None,
    }
}

/// The derived trait of `owner` that writes `name` where the program's output
/// or input shows it.
fn written_out(project: &Project<'_>, owner: &Owner, writes: &[&str], name: &str) -> Option<String> {
    let symbol = Symbol::Item { module: owner.0.clone()?, name: owner.1.clone(), kind: ItemKind::Type };
    let declared = project.names.declared(&symbol).into_iter().next()?;
    let derives = ast::TypeDecl::cast(declared.node)?.derive_clause()?;
    let derived = derives.traits().filter_map(|t| t.ident()).find(|t| writes.contains(&t.as_str()))?;
    let what = match derived.as_str() {
        "Show" => "prints",
        "Encode" => "sends",
        _ => "reads",
    };
    Some(format!(
        "`{}` derives `{derived}`, which writes `{name}` into what the program {what}, so renaming it would change \
         that. Write the `impl {derived} for {}` out first, with the text it should keep.",
        owner.1, owner.1
    ))
}

impl Plan {
    /// Why `new_name` cannot be written here, before anything is read again.
    pub fn refuses(&self, project: &Project<'_>, new_name: &str) -> Option<String> {
        if let Some(why) = not_a_name(new_name, self.name.starts_with('\'')) {
            return Some(why);
        }
        if new_name == self.name {
            return None;
        }
        match &self.symbol {
            Symbol::Local { file, at, .. } => already_bound(project, *file, *at, new_name),
            Symbol::Item { kind, module, .. } => {
                let is_type = matches!(kind, ItemKind::Type | ItemKind::Effect | ItemKind::Trait);
                if is_type && is_found_by_name(new_name) {
                    return Some(format!(
                        "the compiler finds `{new_name}` by that name, so what is called that means something of its \
                         own. Choose another name."
                    ));
                }
                if *kind == ItemKind::Function && new_name == "main" {
                    return Some("`main` is where a program starts. Choose another name.".to_string());
                }
                let same = Symbol::Item { module: module.clone(), name: new_name.to_string(), kind: *kind };
                let taken = !self.is_alias && !project.names.declared(&same).is_empty();
                taken.then(|| format!("`{new_name}` is already declared in `{}`.", module.segments().join("::")))
            }
            // Two labels made one: a function that asks for both would be
            // handed one of them twice. The project's own files, because `std`
            // has a label for each of its effects, and calling a clock `clock`
            // as `std` does is what makes its functions callable.
            Symbol::Capability { .. } => project.files.iter().find_map(|file| {
                if (project.read_only)(*file).is_some() {
                    return None;
                }
                let words = project.names.words(*file, &|text| text == new_name);
                let taken = words.iter().find(|w| match project.names.read(w) {
                    Reading::Names(found) => found.iter().any(|m| matches!(m.symbol, Symbol::Capability { .. })),
                    Reading::Nothing | Reading::Unclear => false,
                })?;
                Some(format!(
                    "`{new_name}` is already the label of a capability, at {}. Choose another name.",
                    place(project.db, *file, taken.range)
                ))
            }),
            Symbol::Module(_)
            | Symbol::Case { .. }
            | Symbol::Field { .. }
            | Symbol::Method { .. }
            | Symbol::Member { .. }
            | Symbol::TypeParam { .. } => None,
        }
    }

    /// The edits, by file and in source order.
    pub fn edits(&self, new_name: &str) -> Vec<(SourceFile, Vec<(TextRange, String)>)> {
        let old = &self.name;
        let written = |site: &Site| match site.shorthand {
            None => new_name.to_string(),
            Some(Shorthand::Field) => format!("{new_name}: {old}"),
            Some(Shorthand::Binding) => format!("{old}: {new_name}"),
        };
        self.sites
            .iter()
            .map(|(file, sites)| {
                let mut edits: Vec<_> = sites.iter().map(|s| (s.range, written(s))).collect();
                edits.sort_by_key(|(range, _)| range.start());
                edits.dedup();
                (*file, edits)
            })
            .collect()
    }
}

/// Why `text` cannot be written where a name goes, or `None` when it can.
/// `is_row` for a row variable, `'e`, which is a name of another kind.
fn not_a_name(text: &str, is_row: bool) -> Option<String> {
    let lexed = khora_syntax::LexedStr::new(text);
    let wanted = if is_row { SyntaxKind::ROW_VAR } else { SyntaxKind::IDENT };
    if lexed.len() != 1 || lexed.kind(0) != wanted || lexed.text(0) != text {
        return Some(match is_row {
            true => format!("`{text}` is not a row variable: write a quote and one name, as `'e`."),
            false => format!("`{text}` is not a name: a rename needs one identifier, and not a keyword."),
        });
    }
    // `self` lexes as an `IDENT` and cannot be a binding's name: it is the
    // receiver, and a `self:` label is refused. (`_` is its own token, and
    // was refused above.)
    if text == "self" || text == "Self" {
        return Some(format!("`{text}` cannot be the name of a binding or a label: it is part of the language."));
    }
    if khora_syntax::is_reserved_word(text) {
        return Some(format!("`{text}` is a reserved word, held for a future feature, and cannot be a name."));
    }
    None
}

/// Whether the function that binds the name at `at` binds `new_name` too.
///
/// **Asked of the whole function and not of the scope**, so a name bound only
/// in a sibling `match` arm is refused though nothing would capture it. The
/// check that follows would let it through; this one says which name is taken,
/// and choosing another is the whole remedy.
fn already_bound(project: &Project<'_>, file: SourceFile, at: TextRange, new_name: &str) -> Option<String> {
    let tree = khora_db::parse(project.db, file).syntax();
    // Read from the declaration, because a trait's method has no body and its
    // parameters are still one namespace.
    let param = tree.token_at_offset(at.start()).right_biased().and_then(|t| t.parent_ancestors().nth(1));
    let list = param.filter(|p| p.kind() == SyntaxKind::PARAM).and_then(|p| p.parent()).and_then(ast::ParamList::cast);
    if list.is_some_and(|l| l.params().any(|p| p.name().and_then(|n| n.ident()).as_deref() == Some(new_name))) {
        return Some(format!(
            "`{new_name}` is already a parameter of this function, and two parameters cannot share a name. Choose a \
             name the function does not use."
        ));
    }
    let mut bodies = khora_hir::body::bodies(project.db, file).iter();
    let (_, body) = bodies.find(|(_, b)| b.locals().any(|(_, l)| l.range.contains_range(at)))?;
    body.locals().any(|(_, l)| l.name == new_name).then(|| {
        format!(
            "`{new_name}` is already bound in this function, so the renamed uses could read that binding instead and \
             the program would still compile. Choose a name the function does not use."
        )
    })
}

/// `src/main.kh:9`, for a message.
fn place(db: &dyn Db, file: SourceFile, range: TextRange) -> String {
    let text = file.text(db);
    let line = text.get(..usize::from(range.start())).map_or(0, |t| t.matches('\n').count()) + 1;
    let path = file.path(db);
    let parts: Vec<_> = path.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let short = parts.iter().rposition(|p| p == "src").unwrap_or(parts.len().saturating_sub(1));
    format!("{}:{line}", parts[short..].join("/"))
}

/// Where a thing is declared, which a rename moves and does not change.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Anchor {
    Module(String),
    At(SourceFile, u32),
    /// A capability's label, and where its effect is declared.
    Label(String, SourceFile, u32),
}

/// Finds and remembers anchors.
struct Anchors<'a, 'b> {
    project: &'b Project<'a>,
    seen: Vec<(Symbol, Option<Anchor>)>,
}

impl Anchors<'_, '_> {
    fn of(&mut self, symbol: &Symbol) -> Option<Anchor> {
        if let Some((_, anchor)) = self.seen.iter().find(|(s, _)| s == symbol) {
            return anchor.clone();
        }
        let anchor = match symbol {
            Symbol::Module(module) => Some(Anchor::Module(module.to_string())),
            Symbol::Capability { label, effect } => {
                let kind = ItemKind::Effect;
                let effect = effect.0.clone().map(|module| Symbol::Item { module, name: effect.1.clone(), kind });
                match effect.and_then(|e| self.of(&e)) {
                    Some(Anchor::At(file, at)) => Some(Anchor::Label(label.clone(), file, at)),
                    _ => None,
                }
            }
            Symbol::Local { file, at, .. } | Symbol::TypeParam { file, at, .. } => {
                Some(Anchor::At(*file, u32::from(at.start())))
            }
            Symbol::Item { .. }
            | Symbol::Case { .. }
            | Symbol::Field { .. }
            | Symbol::Method { .. }
            | Symbol::Member { .. } => {
                let declared = self.project.names.declared(symbol).into_iter().next();
                declared.map(|d| Anchor::At(d.file, u32::from(d.name.start())))
            }
        };
        self.seen.push((symbol.clone(), anchor.clone()));
        anchor
    }
}

/// What a rename has to leave as it was, taken before its edits are made.
pub struct Kept {
    old: String,
    new: String,
    files: Vec<KeptFile>,
}

struct KeptFile {
    file: SourceFile,
    names: Vec<KeptName>,
    /// The errors it already has, with the two names taken out.
    errors: Vec<String>,
}

/// One name: where it will be, and where what it names will be.
struct KeptName {
    text: String,
    at: u32,
    anchor: Option<Anchor>,
    /// Where it is now, for the message.
    place: String,
}

/// What every place spelled with the old name or the new one means, in terms
/// of where things will be once `plan`'s edits are made.
pub fn kept(project: &Project<'_>, plan: &Plan, new_name: &str) -> Kept {
    let edits = plan.edits(new_name);
    let old = plan.name.as_str();
    let edited: HashMap<SourceFile, &Vec<(TextRange, String)>> = edits.iter().map(|(f, e)| (*f, e)).collect();
    // Where an offset of a file goes.
    let moved = |file: SourceFile, at: u32| -> u32 {
        let edits = edited.get(&file).map_or(&[][..], |e| e.as_slice());
        let before = edits.iter().filter(|(r, _)| u32::from(r.end()) <= at);
        before.fold(at, |at, (r, with)| (at + with.len() as u32) - u32::from(r.len()))
    };
    // A `{ name }` that is written out is two places, the binding the second.
    let binding = |file: SourceFile, at: TextRange| -> u32 {
        let sites = plan.sites.iter().find(|(f, _)| *f == file).map_or(&[][..], |(_, s)| s.as_slice());
        match sites.iter().find(|s| s.range == at).and_then(|s| s.shorthand) {
            Some(Shorthand::Field) => new_name.len() as u32 + 2,
            Some(Shorthand::Binding) => old.len() as u32 + 2,
            None => 0,
        }
    };

    let mut anchors = Anchors { project, seen: Vec::new() };
    let mut files = Vec::new();
    for file in &project.files {
        let text = file.text(project.db);
        let writes = text.contains(old) || text.contains(new_name);
        if !writes || (project.read_only)(*file).is_some() {
            continue;
        }
        let mut names = Vec::new();
        for word in project.names.words(*file, &|text| text == old || text == new_name) {
            let Reading::Names(mentions) = project.names.read(&word) else { continue };
            for mention in mentions {
                let anchor = anchors.of(&mention.symbol).map(|anchor| match (anchor, &mention.symbol) {
                    (Anchor::At(home, start), Symbol::Local { at, .. } | Symbol::TypeParam { at, .. }) => {
                        Anchor::At(home, moved(home, start) + binding(home, *at))
                    }
                    (Anchor::At(home, start), _) => Anchor::At(home, moved(home, start)),
                    (Anchor::Label(label, home, start), symbol) => {
                        let label = if *symbol == plan.symbol { new_name.to_string() } else { label };
                        Anchor::Label(label, home, moved(home, start))
                    }
                    (Anchor::Module(module), _) => Anchor::Module(module),
                });
                let is_binding = matches!(mention.symbol, Symbol::Local { .. });
                let within = if is_binding { binding(*file, word.range) } else { 0 };
                names.push(KeptName {
                    text: word.text.clone(),
                    at: moved(*file, u32::from(word.range.start())) + within,
                    anchor,
                    place: place(project.db, *file, word.range),
                });
            }
        }
        let errors = khora_types::diagnostics(project.db, *file).iter();
        let errors = errors.map(|e| plainly(&e.message, old, new_name)).collect();
        files.push(KeptFile { file: *file, names, errors });
    }
    Kept { old: old.to_string(), new: new_name.to_string(), files }
}

impl Kept {
    /// Why `project`, which has the edits made, is not the same program under
    /// another name.
    pub fn broken_by(&self, project: &Project<'_>) -> Option<String> {
        let (old, new) = (self.old.as_str(), self.new.as_str());
        let mut anchors = Anchors { project, seen: Vec::new() };
        for kept in &self.files {
            let mut found: HashMap<u32, Vec<Mention>> = HashMap::new();
            for word in project.names.words(kept.file, &|text| text == old || text == new) {
                if let Reading::Names(mentions) = project.names.read(&word) {
                    found.entry(u32::from(word.range.start())).or_default().extend(mentions);
                }
            }
            for name in &kept.names {
                let now = found.get(&name.at).map_or(&[][..], |m| m.as_slice());
                if !now.iter().any(|m| anchors.of(&m.symbol) == name.anchor) {
                    return Some(format!(
                        "`{}` at {} would mean something else if `{old}` were called `{new}`. Choose another name.",
                        name.text, name.place
                    ));
                }
            }
            let mut known = kept.errors.clone();
            for error in khora_types::diagnostics(project.db, kept.file) {
                let message = plainly(&error.message, old, new);
                match known.iter().position(|k| *k == message) {
                    Some(at) => {
                        known.swap_remove(at);
                    }
                    None => {
                        return Some(format!(
                            "the program would not check with `{old}` called `{new}`: {} ({})",
                            error.message,
                            place(project.db, kept.file, error.range)
                        ));
                    }
                }
            }
        }
        None
    }
}

/// A message with both names, and every number, taken out: what is left is
/// the same before and after a rename that changed nothing.
fn plainly(message: &str, old: &str, new: &str) -> String {
    let mut out = String::new();
    let mut word = String::new();
    for c in message.chars().chain(std::iter::once(' ')) {
        if c == '_' || c == '\'' || c.is_alphanumeric() {
            word.push(c);
            continue;
        }
        let known = word == old || word == new || (!word.is_empty() && word.chars().all(|c| c.is_ascii_digit()));
        out.push_str(if known { "_" } else { &word });
        word.clear();
        out.push(c);
    }
    out
}
