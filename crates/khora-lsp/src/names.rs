//! What a name in the source is, wherever it stands.
//!
//! **One answer, for every request that asks.** Rename, find-references,
//! go-to-definition and hover each looked a name up their own way, in the
//! places somebody had thought of: a constant was renamed at its uses and not
//! where it is declared, a function everywhere but inside `"${..}"`, and a
//! record's field nowhere. Here a name is one token, [`Names::at`] says which
//! [`Symbol`] it is, and [`Names::everywhere`] finds the tokens that are the
//! same one. What cannot be told is [`Reading::Unclear`] rather than skipped,
//! so that a rename can refuse instead of leaving it behind.
//!
//! # Where the answers come from
//!
//! | written as | decided by |
//! | --- | --- |
//! | a declaration, an import, a type, a pattern | the tree and the file's scope |
//! | a bare name in an expression | what lowering resolved it to |
//! | `x.name`, a record literal's field, a label | the checker's types |
//! | a name in a `///` comment's code | the scope, as a path; see [`doc`] |
//!
//! A string's holes are parsed as lowering parses them, and a token in one
//! carries the range it has in the file.
//!
//! # What it costs
//!
//! Each token looked at scans its file's lowered bodies, and nothing is
//! cached. The searches look only at tokens spelled the way the symbol is, in
//! files whose text holds that spelling.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use khora_db::{Db, SourceFile, SourceRoot};
use khora_hir::body::{Body, Expr, ExprId, LocalId, Pat, Stmt};
use khora_hir::{ItemKind, ModulePath, Resolution};
use khora_syntax::ast::{self, AstNode};
use khora_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};
use khora_types::{BodyTypes, Type};
use text_size::{TextRange, TextSize};

mod declared;
mod doc;

/// A type, a trait or an effect: the module that declares it and the name it
/// is declared under. `None` for the language's own, `Int`, which no module
/// declares.
pub type Owner = (Option<ModulePath>, String);

/// The thing a name stands for, by identity rather than by spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Symbol {
    /// A module, or the front part of one's path.
    Module(ModulePath),
    /// A function, type, trait, effect, context, row or constant. A newtype's
    /// constructor is its type: they are one name.
    Item { module: ModulePath, name: String, kind: ItemKind },
    /// One case of a variant type.
    Case { owner: Owner, name: String },
    /// A record's field, an effect's operation, or, with `case`, a field of a
    /// case's payload.
    Field { owner: Owner, case: Option<String>, name: String },
    /// A function of an `impl Type { .. }`.
    Method { owner: Owner, name: String },
    /// A trait's function or associated type, in the trait and in every impl.
    Member { owner: Owner, name: String },
    /// `A` in `fn f<A>`, or `'e`, by where it is declared.
    TypeParam { file: SourceFile, at: TextRange, name: String },
    /// A binding, by the range of its name. A parameter is one, and so is the
    /// label written against it at a call.
    Local { file: SourceFile, at: TextRange, name: String },
    /// The label a capability goes by. One name across a program: a function
    /// asks for `db: Db` and its caller supplies `db`.
    Capability { label: String, effect: Owner },
}

impl Symbol {
    /// The name as declared.
    pub fn name(&self) -> &str {
        match self {
            Symbol::Module(path) => path.segments().last().map_or("", String::as_str),
            Symbol::Item { name, .. }
            | Symbol::Case { name, .. }
            | Symbol::Field { name, .. }
            | Symbol::Method { name, .. }
            | Symbol::Member { name, .. }
            | Symbol::TypeParam { name, .. }
            | Symbol::Local { name, .. } => name,
            Symbol::Capability { label, .. } => label,
        }
    }
}

/// Which half of a `{ name }` pattern a mention is.
///
/// It is the field and the binding at once, so renaming either writes both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shorthand {
    /// The field: renamed, `{ name }` becomes `{ new: name }`.
    Field,
    /// The binding: renamed, it becomes `{ name: new }`.
    Binding,
}

/// One name, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    /// What it stands for.
    pub symbol: Symbol,
    /// Whether this is where the symbol is declared.
    pub declares: bool,
    /// Whether it is written under this file's own alias, or as `Self`.
    pub aliased: bool,
    /// Set for a `{ name }` pattern.
    pub shorthand: Option<Shorthand>,
    /// The type a trait's function is reached through, where one is known, so
    /// that go-to-definition can land in its impl.
    pub through: Option<Owner>,
    /// Whether the spelling is also a key the program reads or writes: the
    /// `host` of `struct({ host: string() })`.
    pub is_key: bool,
}

impl Mention {
    fn of(symbol: Symbol) -> Mention {
        Mention { symbol, declares: false, aliased: false, shorthand: None, through: None, is_key: false }
    }

    fn declaring(symbol: Symbol) -> Mention {
        Mention { declares: true, ..Mention::of(symbol) }
    }
}

/// What came of reading a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// What it is; two things for a `{ name }` pattern, the binding first.
    Names(Vec<Mention>),
    /// Not a name a program declares: `Int`, a word in a comment that means
    /// nothing there, a label no parameter has.
    Nothing,
    /// A name, and there is no telling whose: the file has an error there.
    Unclear,
}

impl Reading {
    fn one(mention: Option<Mention>) -> Reading {
        mention.map_or(Reading::Unclear, |m| Reading::Names(vec![m]))
    }
}

/// A token that may be a name, with where it is in the file.
#[derive(Debug, Clone)]
pub struct Word {
    /// The file it is in.
    pub file: SourceFile,
    /// Its range in that file, inside a string as well.
    pub range: TextRange,
    /// Its text.
    pub text: String,
    place: Place,
}

#[derive(Debug, Clone)]
enum Place {
    /// In the tree, or in the tree of a string's hole.
    Code { token: SyntaxToken, shift: u32, outer: Option<Rc<Word>> },
    /// In the code of a `///` comment.
    Doc(doc::DocName),
    /// In a string's hole that does not parse, which has no tree. The word's
    /// range is the hole's.
    Broken,
}

impl Word {
    /// The nodes around it, innermost first, each with its range in the file.
    /// A hole's end where the string they are in begins.
    fn ancestors(&self) -> Vec<(SyntaxNode, TextRange)> {
        match &self.place {
            Place::Code { token, shift, outer } => {
                let mut out: Vec<_> = token
                    .parent_ancestors()
                    // The constant a hole is parsed as is nobody's code.
                    .take_while(|n| outer.is_none() || n.kind() != SyntaxKind::CONST_DECL)
                    .map(|n| {
                        let at = moved(n.text_range(), *shift);
                        (n, at)
                    })
                    .collect();
                if let Some(outer) = outer {
                    out.extend(outer.ancestors());
                }
                out
            }
            Place::Doc(doc) => doc.around.iter().map(|n| (n.clone(), n.text_range())).collect(),
            Place::Broken => Vec::new(),
        }
    }

    /// Whether it is in a comment rather than in code.
    pub fn is_doc(&self) -> bool {
        matches!(self.place, Place::Doc(_))
    }

    /// Whether it is written in the comment of a type that derives `Decode`,
    /// which is that type's description when the program runs.
    pub fn is_description(&self) -> bool {
        self.is_doc()
            && self.ancestors().into_iter().filter_map(|(n, _)| ast::TypeDecl::cast(n)).any(|t| {
                t.derive_clause().is_some_and(|d| d.traits().any(|t| t.ident().as_deref() == Some("Decode")))
            })
    }
}

/// Says every name written in `source`, inside its strings' holes as well, and
/// whether a `:` follows it. By spelling alone: for text that has no tree.
pub fn each_name(source: &str, say: &mut dyn FnMut(&str, bool)) {
    let lexed = khora_syntax::LexedStr::new(source);
    for i in 0..lexed.len() {
        match lexed.kind(i) {
            kind if may_name(kind) => {
                let next = (i + 1..lexed.len()).map(|n| lexed.kind(n)).find(|k| !k.is_trivia());
                say(lexed.text(i), next == Some(SyntaxKind::COLON));
            }
            SyntaxKind::STRING_LIT => {
                for hole in khora_hir::body::interpolation_holes(lexed.text(i)) {
                    each_name(&hole, say);
                }
            }
            _ => {}
        }
    }
}

fn moved(range: TextRange, shift: u32) -> TextRange {
    let at = |offset: TextSize| TextSize::from(u32::from(offset).wrapping_add(shift));
    TextRange::new(at(range.start()), at(range.end()))
}

/// Whether a token of this kind can be a name.
fn may_name(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::IDENT | SyntaxKind::ROW_VAR)
}

/// The names of one compilation.
pub struct Names<'a> {
    db: &'a dyn Db,
    root: SourceRoot,
    /// Each file's lowered bodies beside their types. Every word read scans
    /// them, and pairing them up again per word was most of a rename.
    bodies: RefCell<HashMap<SourceFile, Rc<Vec<Checked<'a>>>>>,
}

/// A lowered body, and what the checker made of it.
type Checked<'a> = (&'a Body, Option<&'a BodyTypes>);

impl<'a> Names<'a> {
    /// The names of the files in `root`.
    pub fn new(db: &'a dyn Db, root: SourceRoot) -> Names<'a> {
        Names { db, root, bodies: RefCell::default() }
    }

    /// The word at `offset`, looking inside strings and comments. Between two
    /// tokens the name wins, so a cursor just after one is on it.
    pub fn word_at(&self, file: SourceFile, offset: TextSize) -> Option<Word> {
        let tree = khora_db::parse(self.db, file).syntax();
        self.word_in(file, &tree, offset, 0, None)
    }

    fn word_in(
        &self,
        file: SourceFile,
        tree: &SyntaxNode,
        offset: TextSize,
        shift: u32,
        outer: Option<Rc<Word>>,
    ) -> Option<Word> {
        let token = match tree.token_at_offset(offset) {
            rowan::TokenAtOffset::None => return None,
            rowan::TokenAtOffset::Single(token) => token,
            rowan::TokenAtOffset::Between(left, right) if may_name(right.kind()) && !may_name(left.kind()) => right,
            rowan::TokenAtOffset::Between(left, right) if may_name(left.kind()) || right.kind().is_trivia() => left,
            rowan::TokenAtOffset::Between(_, right) => right,
        };
        let at = moved(TextRange::empty(offset), shift).start();
        let word = Word {
            file,
            range: moved(token.text_range(), shift),
            text: token.text().to_string(),
            place: Place::Code { token: token.clone(), shift, outer },
        };
        match token.kind() {
            kind if may_name(kind) => Some(word),
            SyntaxKind::STRING_LIT => {
                let (expr, shift) = khora_hir::body::holes(token.text(), word.range.start())
                    .into_iter()
                    .filter_map(|h| Some((h.expr?, h.shift)))
                    .find(|(expr, shift)| moved(expr.syntax().text_range(), *shift).contains_inclusive(at))?;
                let inside = TextSize::from(u32::from(at).wrapping_sub(shift));
                let whole = expr.syntax().ancestors().last()?;
                self.word_in(file, &whole, inside, shift, Some(Rc::new(word)))
            }
            SyntaxKind::LINE_COMMENT => {
                doc::names_on(&token).into_iter().find(|n| n.range.contains_inclusive(at)).map(|n| Word {
                    file,
                    range: n.range,
                    text: n.text().to_string(),
                    place: Place::Doc(n),
                })
            }
            _ => None,
        }
    }

    /// Every word of `file` spelled the way `wanted` says, in source order.
    pub fn words(&self, file: SourceFile, wanted: &dyn Fn(&str) -> bool) -> Vec<Word> {
        let mut out = Vec::new();
        let tree = khora_db::parse(self.db, file).syntax();
        self.words_in(file, &tree, 0, None, wanted, &mut out);
        out.sort_by_key(|w| w.range.start());
        out
    }

    fn words_in(
        &self,
        file: SourceFile,
        node: &SyntaxNode,
        shift: u32,
        outer: Option<Rc<Word>>,
        wanted: &dyn Fn(&str) -> bool,
        out: &mut Vec<Word>,
    ) {
        for token in node.descendants_with_tokens().filter_map(|e| e.into_token()) {
            let word = |token: &SyntaxToken| Word {
                file,
                range: moved(token.text_range(), shift),
                text: token.text().to_string(),
                place: Place::Code { token: token.clone(), shift, outer: outer.clone() },
            };
            match token.kind() {
                kind if may_name(kind) => {
                    if wanted(token.text()) {
                        out.push(word(&token));
                    }
                }
                SyntaxKind::STRING_LIT => {
                    let literal = Rc::new(word(&token));
                    for hole in khora_hir::body::holes(token.text(), literal.range.start()) {
                        if let Some(expr) = &hole.expr {
                            self.words_in(file, expr.syntax(), hole.shift, Some(literal.clone()), wanted, out);
                            continue;
                        }
                        each_name(&hole.text, &mut |text, _| {
                            if wanted(text) {
                                let place = Place::Broken;
                                out.push(Word { file, range: hole.range, text: text.to_string(), place });
                            }
                        });
                    }
                }
                // A string's hole holds no comment anybody documents with.
                SyntaxKind::LINE_COMMENT if outer.is_none() => {
                    let named = doc::names_on(&token).into_iter().filter(|n| wanted(n.text()));
                    out.extend(named.map(|n| Word {
                        file,
                        range: n.range,
                        text: n.text().to_string(),
                        place: Place::Doc(n),
                    }));
                }
                _ => {}
            }
        }
    }

    /// What the name at `offset` is, with the word itself.
    pub fn at(&self, file: SourceFile, offset: TextSize) -> Option<(Word, Reading)> {
        let word = self.word_at(file, offset)?;
        let reading = self.read(&word);
        Some((word, reading))
    }

    /// Every mention of `symbol` in `file`, under its own name or an alias.
    pub fn in_file(&self, symbol: &Symbol, file: SourceFile) -> Vec<(Word, Mention)> {
        let mut spellings = vec![symbol.name().to_string()];
        if let Symbol::Item { module, name, .. } = symbol {
            let origins = &khora_hir::file_scope(self.db, file).origins;
            spellings.extend(origins.iter().filter(|o| o.module == *module && o.name == *name).map(|o| o.local.clone()));
        }
        if !spellings.iter().any(|s| file.text(self.db).contains(s.as_str())) {
            return Vec::new();
        }
        let words = self.words(file, &|text| spellings.iter().any(|s| s == text));
        let mut out = Vec::new();
        for word in words {
            let Reading::Names(mentions) = self.read(&word) else { continue };
            out.extend(mentions.into_iter().filter(|m| m.symbol == *symbol).map(|m| (word.clone(), m)));
        }
        out
    }

    /// Whether a mention of `symbol` can be in another file than its own.
    pub fn leaves_its_file(&self, symbol: &Symbol) -> bool {
        match symbol {
            Symbol::TypeParam { .. } => false,
            // A function's parameter is a label at its callers.
            Symbol::Local { file, at, .. } => self
                .node_named_at(*file, *at)
                .and_then(ast::Param::cast)
                .is_some_and(|p| p.syntax().ancestors().any(|n| n.kind() == SyntaxKind::FN_DECL)),
            _ => true,
        }
    }

    /// Every mention of `symbol`, by file.
    pub fn everywhere(&self, symbol: &Symbol) -> Vec<(SourceFile, Vec<(Word, Mention)>)> {
        let own = match symbol {
            Symbol::Local { file, .. } | Symbol::TypeParam { file, .. } => Some(*file),
            _ => None,
        };
        let only = own.filter(|_| !self.leaves_its_file(symbol));
        self.root
            .files(self.db)
            .iter()
            .filter(|f| only.is_none_or(|only| only == **f))
            .map(|f| (*f, self.in_file(symbol, *f)))
            .filter(|(_, found)| !found.is_empty())
            .collect()
    }

    /// What `word` is.
    pub fn read(&self, word: &Word) -> Reading {
        let token = match &word.place {
            Place::Code { token, .. } => token,
            Place::Doc(_) => return self.read_doc(word),
            Place::Broken => return Reading::Unclear,
        };
        if token.kind() == SyntaxKind::ROW_VAR {
            return Reading::one(self.type_param(word));
        }
        let around = word.ancestors();
        let Some(parent) = around.first().map(|(n, _)| n.kind()) else { return Reading::Unclear };
        match parent {
            SyntaxKind::NAME => self.read_name(word, &around),
            SyntaxKind::NAME_REF => self.read_ref(word, &around),
            _ => Reading::Unclear,
        }
    }

    /// A name where a name is introduced, or a label.
    fn read_name(&self, word: &Word, around: &[(SyntaxNode, TextRange)]) -> Reading {
        let file = word.file;
        let name = word.text.clone();
        let Some((holder, holder_at)) = around.get(1).cloned() else { return Reading::Unclear };
        let above = |n: usize| around.get(n).map(|(n, _)| n.clone());
        let here = khora_hir::item_map(self.db, file).module.clone();
        let item = |kind| {
            let symbol = here.clone().map(|module| Symbol::Item { module, name: name.clone(), kind });
            Reading::one(symbol.map(Mention::declaring))
        };
        let local = || Mention::declaring(Symbol::Local { file, at: word.range, name: name.clone() });
        match holder.kind() {
            SyntaxKind::FN_DECL => match above(2).map(|n| (n.kind(), n)) {
                Some((SyntaxKind::TRAIT_DECL | SyntaxKind::IMPL_DECL, owner)) => {
                    Reading::one(self.member_of(file, &owner, &name).map(Mention::declaring))
                }
                _ => item(ItemKind::Function),
            },
            SyntaxKind::ASSOC_TYPE_DECL => {
                Reading::one(above(2).and_then(|owner| self.member_of(file, &owner, &name)).map(Mention::declaring))
            }
            SyntaxKind::TYPE_DECL => item(ItemKind::Type),
            SyntaxKind::TRAIT_DECL => item(ItemKind::Trait),
            SyntaxKind::EFFECT_DECL => item(ItemKind::Effect),
            SyntaxKind::CONTEXT_DECL => item(ItemKind::Context),
            SyntaxKind::ROW_DECL => item(ItemKind::Row),
            SyntaxKind::IDENT_PAT if above(2).is_some_and(|n| n.kind() == SyntaxKind::CONST_DECL) => {
                item(ItemKind::Const)
            }
            SyntaxKind::IDENT_PAT | SyntaxKind::PARAM => Reading::Names(vec![local()]),
            SyntaxKind::TYPE_PARAM => {
                let symbol = Symbol::TypeParam { file, at: word.range, name };
                Reading::Names(vec![Mention::declaring(symbol)])
            }
            SyntaxKind::VARIANT_CASE => {
                let declared = around.iter().find_map(|(n, _)| ast::TypeDecl::cast(n.clone()));
                let owner = declared.and_then(|t| t.name()?.ident()).map(|t| (here, t));
                Reading::one(owner.map(|owner| Mention::declaring(Symbol::Case { owner, name })))
            }
            SyntaxKind::FIELD => self.read_field(word, around),
            SyntaxKind::IMPORT_ITEM => self.read_import(&holder, around),
            SyntaxKind::RECORD_EXPR_FIELD => self.read_written_field(word, holder_at, around),
            SyntaxKind::RECORD_PAT_FIELD => {
                let shorthand = ast::RecordPatField::cast(holder).is_some_and(|f| f.pat().is_none());
                let pattern = above(2).and_then(ast::RecordPat::cast);
                let field = pattern.and_then(|p| self.pattern_field(file, &p.path()?, &name)).map(Mention::of);
                if !shorthand {
                    return Reading::one(field);
                }
                let mut both = vec![Mention { shorthand: Some(Shorthand::Binding), ..local() }];
                both.extend(field.map(|f| Mention { shorthand: Some(Shorthand::Field), ..f }));
                Reading::Names(both)
            }
            SyntaxKind::LABELED_ARG => self.read_label(word, holder_at),
            _ => Reading::Unclear,
        }
    }

    /// The `foo` or the `bar` of `import m::{foo as bar}`.
    fn read_import(&self, holder: &SyntaxNode, around: &[(SyntaxNode, TextRange)]) -> Reading {
        let Some(item) = ast::ImportItem::cast(holder.clone()) else { return Reading::Unclear };
        let Some(declared) = item.name().and_then(|n| n.ident()) else { return Reading::Unclear };
        let from = around.iter().find_map(|(n, _)| ast::ImportDecl::cast(n.clone())).and_then(|i| i.path());
        let Some(from) = from.map(|p| ModulePath::new(p.segments().filter_map(|s| s.ident()).collect())) else {
            return Reading::Unclear;
        };
        let found = self.item_in(&from, &declared);
        if found.is_none() && khora_hir::is_builtin_type(&declared) {
            return Reading::Nothing;
        }
        // By position rather than by spelling: `{foo as foo}` is both.
        let is_alias = item
            .alias()
            .is_some_and(|a| a.syntax().text_range() == around[0].0.text_range());
        Reading::one(found.map(|symbol| Mention { aliased: is_alias, ..Mention::of(symbol) }))
    }

    /// The label of a `name: Type`: a record's field, a payload's, an
    /// operation, or an entry of a row.
    fn read_field(&self, word: &Word, around: &[(SyntaxNode, TextRange)]) -> Reading {
        let file = word.file;
        let name = word.text.clone();
        let here = khora_hir::item_map(self.db, file).module.clone();
        let declared = |n: Option<ast::Name>| n.and_then(|n| n.ident()).map(|t| (here.clone(), t));
        let mut kinds = around.iter().skip(2).map(|(n, _)| n.clone());
        let Some(inside) = kinds.next() else { return Reading::Unclear };
        let field = |owner: Option<Owner>, case| {
            Reading::one(owner.map(|owner| Mention::declaring(Symbol::Field { owner, case, name: name.clone() })))
        };
        if let Some(effect) = ast::EffectDecl::cast(inside.clone()) {
            return field(declared(effect.name()), None);
        }
        if inside.kind() == SyntaxKind::FIELD_LIST {
            let case = around.iter().find_map(|(n, _)| ast::VariantCase::cast(n.clone()));
            let owner = around.iter().find_map(|(n, _)| ast::TypeDecl::cast(n.clone()));
            let case = case.and_then(|c| c.name()?.ident());
            return field(owner.and_then(|t| declared(t.name())), case);
        }
        let holder = if inside.kind() == SyntaxKind::ROW_TAIL { kinds.nth(1) } else { kinds.next() };
        if let Some(record) = holder.clone().and_then(ast::TypeDecl::cast) {
            return field(declared(record.name()), None);
        }
        // An entry of a row. A capability's is the label it is called by; an
        // error's repeats the name of its type.
        let written = around.get(1).and_then(|(n, _)| ast::Field::cast(n.clone())).and_then(|f| f.ty());
        let Some(ast::Type::Path(path)) = written else { return Reading::Unclear };
        let Some(last) = path.path().and_then(|p| p.segments().last()?.ident()) else { return Reading::Unclear };
        let Some((Symbol::Item { module, name: declared, kind }, _)) = self.item_called(file, &last) else {
            return Reading::Unclear;
        };
        let is_clause = holder.is_some_and(|n| matches!(n.kind(), SyntaxKind::WITH_CLAUSE | SyntaxKind::ROW_DECL));
        if !is_clause && name == last {
            let aliased = declared != name;
            let symbol = Symbol::Item { module, name: declared, kind };
            return Reading::Names(vec![Mention { aliased, ..Mention::of(symbol) }]);
        }
        let symbol = Symbol::Capability { label: name, effect: (Some(module), declared) };
        Reading::Names(vec![Mention::declaring(symbol)])
    }

    /// The label of a `name: value`: a record literal's, a handler's
    /// operation, or the capability a `with` or a `context` supplies.
    fn read_written_field(&self, word: &Word, field_at: TextRange, around: &[(SyntaxNode, TextRange)]) -> Reading {
        let file = word.file;
        let name = word.text.clone();
        let Some((record, record_at)) = around.get(2).cloned() else { return Reading::Unclear };
        let holder = around.get(3).map(|(n, _)| n.clone());
        if let Some(handler) = holder.clone().and_then(ast::HandlerExpr::cast) {
            let effect = handler.effect().and_then(|p| self.item_called(file, &p.text_path()));
            let owner = effect.and_then(|(symbol, _)| owner_of(&symbol));
            return Reading::one(owner.and_then(|o| self.field_named(&o, None, &name)).map(Mention::of));
        }
        let supplies = record.kind() == SyntaxKind::CONTEXT_DECL
            || holder.as_ref().is_some_and(|h| {
                let row = ast::WithExpr::cast(h.clone())
                    .and_then(|w| w.row())
                    .or_else(|| ast::WithBlock::cast(h.clone()).and_then(|w| w.row()));
                row.is_some_and(|row| *row.syntax() == record)
            });
        if supplies {
            let bound = self.bodies(file).iter().find_map(|(body, types)| {
                let mut found = body.locals().filter(|(_, l)| l.name == name && l.range == field_at);
                found.find_map(|(id, _)| effect_type((*types)?.local(id)))
            });
            // A context nothing installs is never lowered.
            let written = || ast::RecordExprField::cast(around[1].0.clone())?.value();
            let effect = bound.or_else(|| self.supplied_effect(file, &written()?, 0));
            let symbol = effect.map(|effect| Symbol::Capability { label: name, effect });
            return Reading::one(symbol.map(Mention::declaring));
        }

        // `struct({ host: string() })`: the record it decodes into has the
        // field, and the label is the key it is read under.
        let call = around
            .get(4)
            .filter(|_| holder.is_some_and(|h| h.kind() == SyntaxKind::ARG_LIST))
            .filter(|(n, _)| {
                let callee = ast::CallExpr::cast(n.clone()).and_then(|c| c.callee());
                self.is_schemas(file, callee.as_ref(), "struct")
            });
        let (typed_at, is_key) = match call {
            Some((_, at)) => (*at, true),
            None => (record_at, false),
        };
        let mut found = None;
        for (body, types, id) in self.exprs_at(file, typed_at) {
            let Some(types) = types else { continue };
            let owner = match (types.of(id), is_key) {
                (Type::Adt { args, .. }, true) => args.first().and_then(record_type),
                (ty, false) if matches!(body.expr(id), Expr::Record { .. }) => record_type(ty),
                _ => None,
            };
            found = found.or_else(|| self.field_named(&owner?, None, &name));
        }
        // `host: key("host", string())` says its key apart from its label.
        let says_its_key = || match ast::RecordExprField::cast(around[1].0.clone()).and_then(|f| f.value()) {
            Some(ast::Expr::Call(call)) => self.is_schemas(file, call.callee().as_ref(), "key"),
            _ => false,
        };
        let is_key = is_key && !says_its_key();
        Reading::one(found.map(|symbol| Mention { is_key, ..Mention::of(symbol) }))
    }

    /// The effect `value` handles, read from how it is written: a handler, a
    /// constant that is one, or a function that returns one.
    fn supplied_effect(&self, file: SourceFile, value: &ast::Expr, depth: u8) -> Option<Owner> {
        let path = match value {
            ast::Expr::Handler(handler) => {
                return owner_of(&self.item_called(file, &handler.effect()?.text_path())?.0);
            }
            ast::Expr::Path(path) => path.text(),
            ast::Expr::Call(call) => match call.callee()? {
                ast::Expr::Path(path) => path.text(),
                _ => return None,
            },
            _ => return None,
        };
        let segments: Vec<&str> = path.split("::").collect();
        let called = match segments.as_slice() {
            [name] => self.item_called(file, name)?.0,
            [owner, name] => self.associated(&owner_of(&self.item_called(file, owner)?.0)?, name)?.symbol,
            _ => return None,
        };
        let declared = self.declared(&called).into_iter().next()?;
        if let Some(constant) = ast::ConstDecl::cast(declared.node.clone()) {
            // A constant may name another, and a wrong program itself.
            return (depth < 8).then(|| self.supplied_effect(declared.file, &constant.initializer()?, depth + 1))?;
        }
        let returned = khora_hir::body::type_head(&ast::FnDecl::cast(declared.node)?.return_type()?)?;
        match (returned.as_str(), called) {
            ("Self", Symbol::Method { owner, .. }) => Some(owner),
            _ => owner_of(&self.item_called(declared.file, &returned)?.0),
        }
    }

    /// Whether a call's callee is `std::schema`'s function `name`, by its
    /// import as lowering decides it.
    fn is_schemas(&self, file: SourceFile, callee: Option<&ast::Expr>, name: &str) -> bool {
        let Some(ast::Expr::Path(path)) = callee else { return false };
        let scope = khora_hir::file_scope(self.db, file);
        scope
            .origin(&path.text())
            .is_some_and(|o| o.name == name && o.module.segments() == ["std", "schema"])
    }

    /// The `keep` of `send(1, keep: true)`: the parameter it is written
    /// against, or the payload field.
    fn read_label(&self, word: &Word, arg_at: TextRange) -> Reading {
        let mut known = false;
        for &(body, types) in self.bodies(word.file).iter() {
            for (callee, labels) in &body.labels {
                let Some((position, ..)) = labels.iter().find(|(_, _, at)| *at == arg_at) else { continue };
                let Some(called) = self.expr_names(word.file, body, types, *callee) else { continue };
                known = true;
                // `x.f(a)` lowers with the receiver outside the argument list.
                let index = position + usize::from(matches!(body.expr(*callee), Expr::Field { .. }));
                if let Some(symbol) = self.parameter(&called.symbol, index).filter(|s| s.name() == word.text) {
                    return Reading::Names(vec![Mention::of(symbol)]);
                }
            }
        }
        // A label the checker refuses is the caller's mistake and names
        // nothing: rewriting it would turn one wrong program into another.
        if known {
            Reading::Nothing
        } else {
            Reading::Unclear
        }
    }

    /// A name where one is used: a segment of a path, or what follows a `.`.
    fn read_ref(&self, word: &Word, around: &[(SyntaxNode, TextRange)]) -> Reading {
        let file = word.file;
        let Some((holder, holder_at)) = around.get(1).cloned() else { return Reading::Unclear };
        match holder.kind() {
            SyntaxKind::FIELD_EXPR => {
                let found = self.exprs_at(file, holder_at).into_iter().find_map(|(body, types, id)| {
                    let Expr::Field { name, .. } = body.expr(id) else { return None };
                    (*name == word.text).then(|| self.expr_names(file, body, types, id)).flatten()
                });
                Reading::one(found)
            }
            SyntaxKind::DERIVE_CLAUSE => Reading::one(self.item_mention(file, &word.text)),
            SyntaxKind::PATH => self.read_path(word, &holder, around),
            _ => Reading::Unclear,
        }
    }

    fn read_path(&self, word: &Word, path: &SyntaxNode, around: &[(SyntaxNode, TextRange)]) -> Reading {
        let file = word.file;
        let Some(path) = ast::Path::cast(path.clone()) else { return Reading::Unclear };
        let segments: Vec<String> = path.segments().filter_map(|s| s.ident()).collect();
        let Some(index) = path.segments().position(|s| *s.syntax() == around[0].0) else { return Reading::Unclear };
        let Some((holder, holder_at)) = around.get(2).cloned() else { return Reading::Unclear };
        let through = &segments[..=index];
        if matches!(holder.kind(), SyntaxKind::MODULE_DECL | SyntaxKind::IMPORT_DECL) {
            let whole = holder.kind() == SyntaxKind::MODULE_DECL && index + 1 == segments.len();
            let symbol = Symbol::Module(ModulePath::new(through.to_vec()));
            return Reading::Names(vec![Mention { declares: whole, ..Mention::of(symbol) }]);
        }
        let is_last = index + 1 == segments.len();
        if holder.kind() == SyntaxKind::PATH_EXPR && is_last {
            let installs = around.get(3).is_some_and(|(n, _)| {
                matches!(n.kind(), SyntaxKind::WITH_EXPR | SyntaxKind::WITH_BLOCK)
            });
            let context = self.item_called(file, &word.text).filter(|(symbol, _)| {
                installs && segments.len() == 1 && matches!(symbol, Symbol::Item { kind: ItemKind::Context, .. })
            });
            if context.is_some() {
                return Reading::one(self.item_mention(file, &word.text));
            }
            return self.read_value(word, &segments, holder_at, around);
        }
        self.static_path(word, through)
    }

    /// The last name of a path that is an expression, from what lowering made
    /// of it.
    fn read_value(
        &self,
        word: &Word,
        segments: &[String],
        at: TextRange,
        around: &[(SyntaxNode, TextRange)],
    ) -> Reading {
        let file = word.file;
        let bodies = self.bodies(file);
        let mut constants = bodies.iter().flat_map(|(body, _)| &body.constants_named);
        if segments.len() == 1 && constants.any(|(r, name)| *r == at && *name == word.text) {
            return Reading::one(self.item_mention(file, &word.text));
        }
        let mut unresolved = false;
        for (body, types, id) in self.exprs_at(file, at) {
            match body.expr(id) {
                Expr::LambdaSelf => return Reading::one(own_closure(word, around)),
                Expr::Unresolved(_) => unresolved = true,
                Expr::Local(local) if body.local(*local).name != word.text => {}
                _ => {
                    if let Some(mention) = self.expr_names(file, body, types, id) {
                        return Reading::Names(vec![mention]);
                    }
                }
            }
        }
        // Nothing lowered it: a context nothing installs, or the callee of a
        // `struct(..)`. The scope decides, unless a binding around it might.
        if unresolved && segments.len() == 1 || binds_around(around, &word.text) {
            return Reading::Unclear;
        }
        self.static_path(word, segments)
    }

    /// The last of `segments`, read as a type path is: through the type
    /// parameters around it, the file's items and imports, and modules.
    fn static_path(&self, word: &Word, segments: &[String]) -> Reading {
        let file = word.file;
        let name = &word.text;
        let is_bare = segments.len() == 1;
        if is_bare {
            if name == "Self" {
                return self.own_type(word).map_or(Reading::Nothing, |m| Reading::Names(vec![m]));
            }
            if let Some(mention) = self.type_param(word) {
                return Reading::Names(vec![mention]);
            }
            if let Some(mention) = self.item_mention(file, name) {
                return Reading::Names(vec![mention]);
            }
            if khora_hir::is_builtin_type(name) {
                return Reading::Nothing;
            }
        }
        let graph = khora_hir::module_graph(self.db, self.root);
        let is_module = |path: &[String]| graph.paths().any(|p| p.segments().starts_with(path));
        if let [owner, _] = segments {
            let bounds = self.bounds_of(word, owner);
            if !bounds.is_empty() {
                let member = bounds.iter().find_map(|t| self.trait_member(t, name));
                return Reading::one(member.map(Mention::of));
            }
            // `I::Item` where `I` has no bound: whichever trait has one, if
            // only one does.
            if self.type_param_around(word, owner).is_some() {
                return Reading::one(self.only_member(name).map(Mention::of));
            }
            let item = self.item_called(file, owner).and_then(|(symbol, _)| owner_of(&symbol));
            let builtin = khora_hir::is_builtin_type(owner).then(|| (None, builtin_name(owner)));
            if let Some(owner) = item.or(builtin) {
                return Reading::one(self.associated(&owner, name));
            }
        }
        if !is_bare {
            // A module's item, or a case of its type, written out in full.
            for split in (1..segments.len()).rev() {
                let module = ModulePath::new(segments[..split].to_vec());
                if graph.file(&module).is_none() {
                    continue;
                }
                let found = match &segments[split..] {
                    [item] => self.item_in(&module, item).map(Mention::of),
                    [owner, member] => self.associated(&(Some(module), owner.clone()), member),
                    _ => None,
                };
                if found.is_some() {
                    return Reading::one(found);
                }
            }
        }
        if is_module(segments) {
            return Reading::Names(vec![Mention::of(Symbol::Module(ModulePath::new(segments.to_vec())))]);
        }
        Reading::Unclear
    }

    /// What `Self` is: the trait it is written in, or the type of the impl.
    fn own_type(&self, word: &Word) -> Option<Mention> {
        let (symbol, _) = word.ancestors().into_iter().find_map(|(node, _)| {
            if let Some(t) = ast::TraitDecl::cast(node.clone()) {
                return self.item_called(word.file, &t.name()?.ident()?);
            }
            let written = ast::ImplDecl::cast(node)?.self_type()?;
            self.item_called(word.file, &khora_hir::body::type_head(&written)?)
        })?;
        Some(Mention { aliased: true, ..Mention::of(symbol) })
    }

    /// The type parameter `word` names, from the declarations around it.
    fn type_param(&self, word: &Word) -> Option<Mention> {
        let found = self.type_param_around(word, &word.text)?;
        let declares = found == word.range;
        let symbol = Symbol::TypeParam { file: word.file, at: found, name: word.text.clone() };
        Some(Mention { declares, ..Mention::of(symbol) })
    }

    fn type_param_around(&self, word: &Word, name: &str) -> Option<TextRange> {
        let around = word.ancestors();
        let declared = around.iter().find_map(|(node, at)| {
            let params = node.children().find_map(ast::TypeParams::cast)?;
            let token = params.syntax().descendants_with_tokens().filter_map(|e| e.into_token()).find(|t| {
                t.text() == name
                    && t.parent_ancestors().take(2).any(|n| n.kind() == SyntaxKind::TYPE_PARAM)
                    && matches!(t.kind(), SyntaxKind::ROW_VAR | SyntaxKind::IDENT)
                    && t.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::NAME | SyntaxKind::TYPE_PARAM))
            })?;
            let shift = u32::from(at.start()).wrapping_sub(u32::from(node.text_range().start()));
            Some(moved(token.text_range(), shift))
        });
        if declared.is_some() || !name.starts_with('\'') {
            return declared;
        }
        // A row variable nobody declares belongs to the signature it is first
        // written in: an operation's own.
        let (owner, at) = around
            .iter()
            .find(|(n, _)| matches!(n.kind(), SyntaxKind::FIELD | SyntaxKind::FN_DECL | SyntaxKind::TYPE_DECL))?;
        let shift = u32::from(at.start()).wrapping_sub(u32::from(owner.text_range().start()));
        let mut tokens = owner.descendants_with_tokens().filter_map(|e| e.into_token());
        let first = tokens.find(|t| t.kind() == SyntaxKind::ROW_VAR && t.text() == name)?;
        Some(moved(first.text_range(), shift))
    }

    /// The traits `owner` is known to have here: a parameter's bounds, or the
    /// trait `Self` stands in, with their supertraits.
    fn bounds_of(&self, word: &Word, owner: &str) -> Vec<Owner> {
        let file = word.file;
        let around = word.ancestors();
        let mut written: Vec<String> = Vec::new();
        for (node, _) in &around {
            if owner == "Self" {
                if let Some(t) = ast::TraitDecl::cast(node.clone()) {
                    written.extend(t.name().and_then(|n| n.ident()));
                    break;
                }
                if let Some(i) = ast::ImplDecl::cast(node.clone()) {
                    written.extend(i.trait_().as_ref().and_then(khora_hir::body::type_head));
                    break;
                }
                continue;
            }
            let Some(params) = node.children().find_map(ast::TypeParams::cast) else { continue };
            let mut named = params.params().filter(|p| p.name().and_then(|n| n.ident()).as_deref() == Some(owner));
            if let Some(param) = named.next() {
                let bounds = param.bounds().into_iter().flat_map(|b| b.types().collect::<Vec<_>>());
                written.extend(bounds.filter_map(|t| khora_hir::body::type_head(&t)));
                break;
            }
        }
        let found = written.iter().filter_map(|t| owner_of(&self.item_called(file, t)?.0));
        self.with_supertraits(found.collect())
    }

    /// What the expression `id` names, for one that names something.
    fn expr_names(
        &self,
        file: SourceFile,
        body: &Body,
        types: Option<&BodyTypes>,
        id: ExprId,
    ) -> Option<Mention> {
        match body.expr(id) {
            Expr::Local(local) => self.local_mention(file, body, types, *local),
            Expr::Path(resolution) => match resolution {
                Resolution::Item { module, name, .. } => {
                    let here = khora_hir::item_map(self.db, file).module.as_ref() == Some(module);
                    let origin = khora_hir::file_scope(self.db, file).origin(name).filter(|o| o.module == *module);
                    match origin.filter(|_| !here) {
                        Some(o) => {
                            let symbol = self.item_in(module, &o.name)?;
                            Some(Mention { aliased: o.name != o.local, ..Mention::of(symbol) })
                        }
                        None => self.item_in(module, name).map(Mention::of),
                    }
                }
                Resolution::Variant { module, type_name, name } if type_name == name => {
                    // A newtype's constructor, which an import may alias.
                    let symbol = self.item_in(module, name)?;
                    let written = body.range(id);
                    let text = file.text(self.db).get(usize::from(written.start())..usize::from(written.end()));
                    Some(Mention { aliased: text.is_some_and(|t| t != name), ..Mention::of(symbol) })
                }
                Resolution::Variant { module, type_name, name } => Some(Mention::of(Symbol::Case {
                    owner: (Some(module.clone()), type_name.clone()),
                    name: name.clone(),
                })),
                Resolution::TraitItem { owner, name } => {
                    let through = match self.item_called(file, owner) {
                        Some((symbol, _)) if !matches!(symbol, Symbol::Item { kind: ItemKind::Trait, .. }) => {
                            owner_of(&symbol)
                        }
                        Some(_) => None,
                        None => khora_hir::is_builtin_type(owner).then(|| (None, builtin_name(owner))),
                    };
                    let by_key = types.and_then(|t| {
                        let (key, _) = t.instantiation(id)?;
                        self.by_key(file, key, through.clone().or_else(|| {
                            t.static_home(id).map(|home| (Some(home.clone()), String::new()))
                        }))
                    });
                    match by_key {
                        Some(symbol) => Some(Mention { through, ..Mention::of(symbol) }),
                        None => self.associated(&through?, name),
                    }
                }
                Resolution::Unsupported(_) => None,
            },
            Expr::Field { base, name } => {
                let types = types?;
                let receiver = types.of(*base);
                if let Some((key, _)) = types.instantiation(id) {
                    let through = type_owner(receiver);
                    let symbol = self.by_key(file, key, through.clone())?;
                    return Some(Mention { through, ..Mention::of(symbol) });
                }
                self.field_named(&record_type(receiver)?, None, name).map(Mention::of)
            }
            _ => None,
        }
    }

    /// The checked type of the binding whose name is at `at`.
    pub fn type_of_binding(&self, file: SourceFile, at: TextRange) -> Option<String> {
        let text = file.text(self.db);
        self.bodies(file).iter().find_map(|(body, types)| {
            let mut found = body.locals().filter(|(_, l)| {
                l.range.contains_range(at) && name_within(text, l.range, &l.name) == Some(at)
            });
            let ty = found.find_map(|(id, _)| Some((*types)?.local(id)).filter(|t| !matches!(t, Type::Unknown)))?;
            Some(ty.to_string())
        })
    }

    /// The binding a use of a local names, or the capability.
    fn local_mention(
        &self,
        file: SourceFile,
        body: &Body,
        types: Option<&BodyTypes>,
        id: LocalId,
    ) -> Option<Mention> {
        let local = body.local(id);
        if is_capability(body, id) {
            let effect = effect_type(types?.local(id))?;
            return Some(Mention::of(Symbol::Capability { label: local.name.clone(), effect }));
        }
        let at = name_within(file.text(self.db), local.range, &local.name)?;
        Some(Mention::of(Symbol::Local { file, at, name: local.name.clone() }))
    }

    /// The method a checker's key names: `#Head::name` for a type's own,
    /// `Trait::name` or `Trait<A>#Head::name` for a trait's.
    fn by_key(&self, file: SourceFile, key: &str, receiver: Option<Owner>) -> Option<Symbol> {
        let (left, name) = key.rsplit_once("::")?;
        let (of_trait, head) = left.split_once('#').unwrap_or((left, ""));
        if of_trait.is_empty() {
            let home = receiver.and_then(|(module, _)| module);
            let home = home.filter(|_| !khora_hir::is_builtin_type(head));
            let owner = (home, head.to_string());
            let exists = !self.methods(&owner, name).is_empty();
            return exists.then(|| Symbol::Method { owner, name: name.to_string() });
        }
        let written = of_trait.split('<').next().unwrap_or(of_trait);
        let in_scope = self.item_called(file, written).and_then(|(symbol, _)| owner_of(&symbol));
        // A trait an imported type brought along is not in this file's scope;
        // the checker's table still says who declares it.
        let table = &khora_types::type_map(self.db, file).traits.traits;
        let carried = || table.get(written).map(|def| (def.home.clone(), def.name.clone()));
        self.trait_member(&in_scope.or_else(carried)?, name)
    }

    /// Every lowered body of `file` with what the checker made of it.
    fn bodies(&self, file: SourceFile) -> Rc<Vec<Checked<'a>>> {
        if let Some(known) = self.bodies.borrow().get(&file) {
            return known.clone();
        }
        let checked = khora_types::checked(self.db, file);
        let types: HashMap<&str, &BodyTypes> = checked.bodies.iter().map(|(n, t)| (n.as_str(), t)).collect();
        let bodies = khora_hir::body::bodies(self.db, file).iter();
        let bodies = bodies.chain(khora_hir::body::const_bodies(self.db, file));
        let found = Rc::new(bodies.map(|(name, body)| (body, types.get(name.as_str()).copied())).collect::<Vec<_>>());
        self.bodies.borrow_mut().insert(file, found.clone());
        found
    }

    /// The expressions lowered from exactly `at`.
    ///
    /// More than one, because a constant is lowered into each body that names
    /// it; those the checker typed come first.
    fn exprs_at(&self, file: SourceFile, at: TextRange) -> Vec<(&'a Body, Option<&'a BodyTypes>, ExprId)> {
        let mut out = Vec::new();
        for &(body, types) in self.bodies(file).iter() {
            out.extend(body.exprs().filter(|(id, _)| body.range(*id) == at).map(|(id, _)| (body, types, id)));
        }
        out.sort_by_key(|(_, types, _)| types.is_none());
        out
    }

    /// What `file` calls `name`, and whether that is an alias.
    fn item_called(&self, file: SourceFile, name: &str) -> Option<(Symbol, bool)> {
        let map = khora_hir::item_map(self.db, file);
        if let Some(item) = map.item(name) {
            let module = map.module.clone()?;
            return Some((Symbol::Item { module, name: item.name.clone(), kind: item.kind }, false));
        }
        let origin = khora_hir::file_scope(self.db, file).origin(name)?;
        let symbol =
            Symbol::Item { module: origin.module.clone(), name: origin.name.clone(), kind: origin.kind };
        Some((symbol, origin.name != origin.local))
    }

    fn item_mention(&self, file: SourceFile, name: &str) -> Option<Mention> {
        let (symbol, aliased) = self.item_called(file, name)?;
        Some(Mention { aliased, ..Mention::of(symbol) })
    }

    /// The item `module` declares as `name`.
    fn item_in(&self, module: &ModulePath, name: &str) -> Option<Symbol> {
        let file = khora_hir::module_graph(self.db, self.root).file(module)?;
        let item = khora_hir::item_map(self.db, file).item(name)?;
        Some(Symbol::Item { module: module.clone(), name: item.name.clone(), kind: item.kind })
    }
}

/// The type, trait or effect an item symbol is.
fn owner_of(symbol: &Symbol) -> Option<Owner> {
    match symbol {
        Symbol::Item { module, name, kind: ItemKind::Type | ItemKind::Trait | ItemKind::Effect } => {
            Some((Some(module.clone()), name.clone()))
        }
        _ => None,
    }
}

/// `I64` is a second spelling of `Int`.
fn builtin_name(name: &str) -> String {
    if name == "I64" { "Int" } else { name }.to_string()
}

/// The declared type a value of type `ty` has.
fn type_owner(ty: &Type) -> Option<Owner> {
    Some((khora_types::traits::home_of(ty), khora_types::traits::head_of(ty)?))
}

/// The declared record or effect `ty` is.
fn record_type(ty: &Type) -> Option<Owner> {
    match ty {
        Type::Adt { name, home: Some(home), .. } => Some((Some(home.clone()), name.clone())),
        _ => None,
    }
}

/// The effect a capability of type `ty` is a handler for.
fn effect_type(ty: &Type) -> Option<Owner> {
    record_type(ty)
}

/// Whether `id` is a label a clause, a `with` or a closure's row bound,
/// rather than a name a program gave a value.
fn is_capability(body: &Body, id: LocalId) -> bool {
    let binds = |pat| matches!(body.pat(pat), Pat::Bind(bound) if *bound == id);
    if body.evidence.iter().any(|(_, pat)| binds(*pat)) {
        return true;
    }
    body.exprs().any(|(expr, e)| match e {
        Expr::Lambda { evidence, .. } => evidence.iter().any(|(_, pat)| binds(*pat)),
        Expr::Block { stmts, .. } => {
            body.installs.contains_key(&expr)
                && !body.by_type.contains(&id)
                && stmts.iter().any(|s| matches!(s, Stmt::Let { pat, .. } if binds(*pat)))
        }
        _ => false,
    })
}

/// Where `name` is written in `range`, the range of what binds it: a
/// parameter with its type, or a pattern. The name comes first in each.
fn name_within(text: &str, range: TextRange, name: &str) -> Option<TextRange> {
    let start = usize::from(range.start());
    let written = text.get(start..usize::from(range.end()))?;
    let lexed = khora_syntax::LexedStr::new(written);
    let mut at = 0;
    for i in 0..lexed.len() {
        let token = lexed.text(i);
        if token == name {
            return Some(TextRange::at(TextSize::from((start + at) as u32), TextSize::of(token)));
        }
        at += token.len();
    }
    None
}

/// The `let` whose closure calls itself by the name `word` has.
fn own_closure(word: &Word, around: &[(SyntaxNode, TextRange)]) -> Option<Mention> {
    around.iter().find_map(|(node, at)| {
        let bound = ast::LetDecl::cast(node.clone())?;
        let Some(ast::Expr::Lambda(_)) = bound.initializer() else { return None };
        let Some(ast::Pat::Ident(pat)) = bound.pat() else { return None };
        let name = pat.name().filter(|n| n.ident().as_deref() == Some(word.text.as_str()))?;
        let shift = u32::from(at.start()).wrapping_sub(u32::from(node.text_range().start()));
        let at = moved(name.syntax().text_range(), shift);
        Some(Mention::of(Symbol::Local { file: word.file, at, name: word.text.clone() }))
    })
}

/// Whether anything in the declaration around a name binds that name, so that
/// the file's scope alone cannot say what it is.
fn binds_around(around: &[(SyntaxNode, TextRange)], name: &str) -> bool {
    let whole = around.iter().rev().find(|(n, _)| n.kind() != SyntaxKind::SOURCE_FILE);
    whole.is_some_and(|(node, _)| {
        node.descendants().any(|n| {
            matches!(n.kind(), SyntaxKind::PARAM | SyntaxKind::IDENT_PAT | SyntaxKind::RECORD_PAT_FIELD)
                && n.parent().is_none_or(|p| p.kind() != SyntaxKind::CONST_DECL)
                && n.children().find_map(ast::Name::cast).and_then(|n| n.ident()).as_deref() == Some(name)
        })
    })
}
