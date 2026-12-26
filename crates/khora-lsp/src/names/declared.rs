//! Where a symbol is declared, and what a declaration holds.
//!
//! Read from the tree rather than from `khora_hir::ItemMap`, which records
//! that a type has a case and not where the case is written. That missing
//! range is why a constructor could not be renamed at all.

use khora_db::SourceFile;
use khora_hir::body::type_head;
use khora_hir::ModulePath;
use khora_syntax::ast::{self, AstNode};
use khora_syntax::{SyntaxKind, SyntaxNode};
use text_size::TextRange;

use super::{builtin_name, owner_of, Mention, Names, Owner, Symbol, Word};

/// One place a symbol is declared.
#[derive(Debug, Clone)]
pub struct Declared {
    /// The file it is in.
    pub file: SourceFile,
    /// The whole declaration's range.
    pub range: TextRange,
    /// The range of the name in it.
    pub name: TextRange,
    /// The declaration.
    pub node: SyntaxNode,
}

fn named(file: SourceFile, node: &SyntaxNode) -> Option<Declared> {
    let name = match ast::ConstDecl::cast(node.clone()).map(|c| c.pat()) {
        Some(Some(ast::Pat::Ident(pat))) => pat.name()?,
        Some(_) => return None,
        None => node.children().find_map(ast::Name::cast)?,
    };
    Some(Declared { file, range: node.text_range(), name: name.syntax().text_range(), node: node.clone() })
}

fn is_called(node: &SyntaxNode, name: &str) -> bool {
    node.children().find_map(ast::Name::cast).and_then(|n| n.ident()).as_deref() == Some(name)
}

impl<'a> Names<'a> {
    fn file_of(&self, module: &ModulePath) -> Option<SourceFile> {
        khora_hir::module_graph(self.db, self.root).file(module)
    }

    fn decls(&self, file: SourceFile) -> impl Iterator<Item = ast::Decl> {
        khora_db::parse(self.db, file).source_file().decls().collect::<Vec<_>>().into_iter()
    }

    /// The node whose name is written at `at`: a parameter, a pattern, a
    /// declaration. `None` inside a string's hole, whose tree is not the
    /// file's.
    pub(super) fn node_named_at(&self, file: SourceFile, at: TextRange) -> Option<SyntaxNode> {
        let tree = khora_db::parse(self.db, file).syntax();
        let name = tree.token_at_offset(at.start()).right_biased()?.parent()?;
        (name.kind() == SyntaxKind::NAME && name.text_range() == at).then(|| name.parent()).flatten()
    }

    /// The declaration of the type, trait or effect `owner`.
    fn owner_node(&self, owner: &Owner) -> Option<(SourceFile, SyntaxNode)> {
        let file = self.file_of(owner.0.as_ref()?)?;
        let found = self.decls(file).map(|d| d.syntax().clone()).find(|n| {
            matches!(n.kind(), SyntaxKind::TYPE_DECL | SyntaxKind::TRAIT_DECL | SyntaxKind::EFFECT_DECL)
                && is_called(n, &owner.1)
        })?;
        Some((file, found))
    }

    /// Every place `symbol` is declared. The first is the one to go to: a
    /// trait's function comes before the impls that keep it.
    pub fn declared(&self, symbol: &Symbol) -> Vec<Declared> {
        match symbol {
            Symbol::Module(path) => {
                let Some(file) = self.file_of(path) else { return Vec::new() };
                let decl = khora_db::parse(self.db, file).source_file().module();
                let name = decl.as_ref().and_then(|m| m.path()?.segments().last());
                let (Some(decl), Some(name)) = (decl, name) else { return Vec::new() };
                let node = decl.syntax().clone();
                vec![Declared { file, range: node.text_range(), name: name.syntax().text_range(), node }]
            }
            Symbol::Item { module, name, .. } => {
                let Some(file) = self.file_of(module) else { return Vec::new() };
                let map = khora_hir::item_map(self.db, file);
                let Some(item) = map.item(name) else { return Vec::new() };
                let decl = self.decls(file).find(|d| d.syntax().text_range() == item.range);
                decl.and_then(|d| named(file, d.syntax())).into_iter().collect()
            }
            Symbol::Case { owner, name } => {
                let Some((file, node)) = self.owner_node(owner) else { return Vec::new() };
                let mut cases = node.descendants().filter(|n| n.kind() == SyntaxKind::VARIANT_CASE);
                cases.find(|n| is_called(n, name)).and_then(|n| named(file, &n)).into_iter().collect()
            }
            Symbol::Field { owner, case, name } => {
                let Some((file, node)) = self.owner_node(owner) else { return Vec::new() };
                let fields = fields_of(&node, case.as_deref());
                fields.iter().find(|n| is_called(n, name)).and_then(|n| named(file, n)).into_iter().collect()
            }
            Symbol::Method { owner, name } => {
                self.methods(owner, name).iter().filter_map(|(file, f)| named(*file, f.syntax())).collect()
            }
            Symbol::Member { owner, name } => {
                let mut out = Vec::new();
                if let Some((file, node)) = self.owner_node(owner) {
                    out.extend(node.children().filter(|n| is_called(n, name)).filter_map(|n| named(file, &n)));
                }
                for (file, i) in self.impls_mentioning(name) {
                    if self.impl_trait(file, &i).as_ref() == Some(owner) {
                        let members = i.syntax().children().filter(|n| is_called(n, name));
                        out.extend(members.filter_map(|n| named(file, &n)));
                    }
                }
                out
            }
            Symbol::TypeParam { file, at, .. } | Symbol::Local { file, at, .. } => {
                let tree = khora_db::parse(self.db, *file).syntax();
                let node = match tree.covering_element(*at) {
                    khora_syntax::SyntaxElement::Node(node) => node,
                    khora_syntax::SyntaxElement::Token(token) => match token.parent() {
                        Some(node) => node,
                        None => return Vec::new(),
                    },
                };
                // The parameter or the pattern, rather than its bare name.
                let node = match node.kind() {
                    SyntaxKind::NAME => node.parent().unwrap_or(node),
                    _ => node,
                };
                vec![Declared { file: *file, range: *at, name: *at, node }]
            }
            Symbol::Capability { label, effect } => {
                let mut out = Vec::new();
                for file in self.root.files(self.db) {
                    if !file.text(self.db).contains(label.as_str()) {
                        continue;
                    }
                    for decl in self.decls(*file).filter(|d| matches!(d, ast::Decl::Row(_))) {
                        let fields = decl.syntax().descendants().filter(|n| n.kind() == SyntaxKind::FIELD);
                        for field in fields.filter(|n| is_called(n, label)) {
                            if self.row_effect(*file, &field).as_ref() == Some(effect) {
                                out.extend(named(*file, &field));
                            }
                        }
                    }
                }
                out
            }
        }
    }

    /// Where go-to-definition lands for `mention`, written at `word`.
    pub fn goes_to(&self, word: &Word, mention: &Mention) -> Option<Declared> {
        match (&mention.symbol, &mention.through) {
            (Symbol::Member { owner, name }, Some(of)) => {
                let written = self.member_for(owner, of, name);
                written.or_else(|| self.declared(&mention.symbol).into_iter().next())
            }
            (Symbol::Capability { label, effect }, _) => self.bound_label(word, label, effect),
            (symbol, _) => self.declared(symbol).into_iter().next(),
        }
    }

    /// The effect a row's entry is for.
    fn row_effect(&self, file: SourceFile, field: &SyntaxNode) -> Option<Owner> {
        let written = ast::Field::cast(field.clone())?.ty()?;
        owner_of(&self.item_called(file, &type_head(&written)?)?.0)
    }

    /// Where the capability a use names was bound: the entry of the clause or
    /// the `with` around it, or the `row` the clause names.
    pub fn bound_label(&self, word: &Word, label: &str, effect: &Owner) -> Option<Declared> {
        for (node, _) in word.ancestors() {
            let row = ast::WithBlock::cast(node.clone())
                .and_then(|w| w.row())
                .or_else(|| ast::WithExpr::cast(node.clone()).and_then(|w| w.row()));
            let supplied = row.and_then(|r| r.fields().find(|f| is_called(f.syntax(), label)));
            if let Some(field) = supplied {
                return named(word.file, field.syntax());
            }
            let Some(f) = ast::FnDecl::cast(node) else { continue };
            let clause = f.with_clause()?;
            let mut fields = clause.syntax().descendants().filter(|n| n.kind() == SyntaxKind::FIELD);
            if let Some(field) = fields.find(|n| is_called(n, label)) {
                return named(word.file, &field);
            }
            break;
        }
        let symbol = Symbol::Capability { label: label.to_string(), effect: effect.clone() };
        self.declared(&symbol).into_iter().next()
    }

    /// The impls in files that write `name` at all.
    fn impls_mentioning(&self, name: &str) -> Vec<(SourceFile, ast::ImplDecl)> {
        let files = self.root.files(self.db).iter().filter(|f| f.text(self.db).contains(name));
        files
            .flat_map(|f| {
                self.decls(*f).filter_map(move |d| match d {
                    ast::Decl::Impl(i) => Some((*f, i)),
                    _ => None,
                })
            })
            .collect()
    }

    /// The type an impl is for.
    fn impl_type(&self, file: SourceFile, i: &ast::ImplDecl) -> Option<Owner> {
        let head = type_head(&i.self_type()?)?;
        match self.item_called(file, &head) {
            Some((symbol, _)) => owner_of(&symbol),
            None => khora_hir::is_builtin_type(&head).then(|| (None, builtin_name(&head))),
        }
    }

    /// The trait an impl is of.
    fn impl_trait(&self, file: SourceFile, i: &ast::ImplDecl) -> Option<Owner> {
        owner_of(&self.item_called(file, &type_head(&i.trait_()?)?)?.0)
    }

    /// What a function or an associated type written in `block`, a trait or an
    /// impl, is.
    pub(super) fn member_of(&self, file: SourceFile, block: &SyntaxNode, name: &str) -> Option<Symbol> {
        if let Some(t) = ast::TraitDecl::cast(block.clone()) {
            let module = khora_hir::item_map(self.db, file).module.clone();
            return Some(Symbol::Member { owner: (module, t.name()?.ident()?), name: name.to_string() });
        }
        let i = ast::ImplDecl::cast(block.clone())?;
        if i.is_inherent() {
            return Some(Symbol::Method { owner: self.impl_type(file, &i)?, name: name.to_string() });
        }
        self.trait_member(&self.impl_trait(file, &i)?, name)
    }

    /// `name` as `owner`, a trait, declares it.
    pub(super) fn trait_member(&self, owner: &Owner, name: &str) -> Option<Symbol> {
        let (_, node) = self.owner_node(owner)?;
        let declares = node.kind() == SyntaxKind::TRAIT_DECL && node.children().any(|n| is_called(&n, name));
        declares.then(|| Symbol::Member { owner: owner.clone(), name: name.to_string() })
    }

    /// The associated type `name`, when one trait alone declares one.
    pub(super) fn only_member(&self, name: &str) -> Option<Symbol> {
        let mut found = None;
        for file in self.root.files(self.db).iter().filter(|f| f.text(self.db).contains(name)) {
            for decl in self.decls(*file) {
                let ast::Decl::Trait(t) = decl else { continue };
                let has = |n: SyntaxNode| n.kind() == SyntaxKind::ASSOC_TYPE_DECL && is_called(&n, name);
                if !t.syntax().children().any(has) {
                    continue;
                }
                if found.is_some() {
                    return None;
                }
                found = self.member_of(*file, t.syntax(), name);
            }
        }
        found
    }

    /// `traits` and every trait they require.
    pub(super) fn with_supertraits(&self, traits: Vec<Owner>) -> Vec<Owner> {
        let mut out: Vec<Owner> = Vec::new();
        let mut queue = traits;
        while let Some(next) = queue.pop() {
            if out.contains(&next) {
                continue;
            }
            if let Some((file, node)) = self.owner_node(&next) {
                let above = ast::TraitDecl::cast(node).and_then(|t| t.supertraits());
                let above = above.into_iter().flat_map(|b| b.types().collect::<Vec<_>>());
                let heads = above.filter_map(|t| type_head(&t));
                queue.extend(heads.filter_map(|h| owner_of(&self.item_called(file, &h)?.0)));
            }
            out.push(next);
        }
        out
    }

    /// The functions named `name` in the impls of `owner` itself.
    pub(super) fn methods(&self, owner: &Owner, name: &str) -> Vec<(SourceFile, ast::FnDecl)> {
        let mut out = Vec::new();
        for (file, i) in self.impls_mentioning(name) {
            if !i.is_inherent() || self.impl_type(file, &i).as_ref() != Some(owner) {
                continue;
            }
            out.extend(i.functions().filter(|f| is_called(f.syntax(), name)).map(|f| (file, f)));
        }
        out
    }

    /// The impl of `owner`, a trait, for the type `of` that writes `name`.
    pub fn member_for(&self, owner: &Owner, of: &Owner, name: &str) -> Option<Declared> {
        self.impls_mentioning(name).into_iter().find_map(|(file, i)| {
            let is_it = self.impl_trait(file, &i).as_ref() == Some(owner)
                && self.impl_type(file, &i).as_ref() == Some(of);
            let member = i.syntax().children().find(|n| is_called(n, name)).filter(|_| is_it)?;
            named(file, &member)
        })
    }

    /// What `Owner::name` is: a case, a function of the type's own, or a
    /// trait's that it has an impl of. Nothing where two traits would answer.
    pub(super) fn associated(&self, owner: &Owner, name: &str) -> Option<Mention> {
        let node = self.owner_node(owner).map(|(_, node)| node);
        if node.as_ref().is_some_and(|n| n.kind() == SyntaxKind::TRAIT_DECL) {
            let traits = self.with_supertraits(vec![owner.clone()]);
            return traits.iter().find_map(|t| self.trait_member(t, name)).map(Mention::of);
        }
        let is_case = node.is_some_and(|n| {
            n.descendants().any(|n| n.kind() == SyntaxKind::VARIANT_CASE && is_called(&n, name))
        });
        if is_case {
            return Some(Mention::of(Symbol::Case { owner: owner.clone(), name: name.to_string() }));
        }
        if !self.methods(owner, name).is_empty() {
            return Some(Mention::of(Symbol::Method { owner: owner.clone(), name: name.to_string() }));
        }
        let mut found: Vec<Symbol> = Vec::new();
        for file in self.root.files(self.db) {
            for decl in self.decls(*file) {
                let ast::Decl::Impl(i) = decl else { continue };
                if self.impl_type(*file, &i).as_ref() != Some(owner) {
                    continue;
                }
                let member = self.impl_trait(*file, &i).and_then(|t| self.trait_member(&t, name));
                if let Some(member) = member.filter(|m| !found.contains(m)) {
                    found.push(member);
                }
            }
        }
        // And the traits the type derives, whose impls nobody wrote.
        if let Some((file, node)) = self.owner_node(owner) {
            let derives = ast::TypeDecl::cast(node).and_then(|t| t.derive_clause());
            for derived in derives.into_iter().flat_map(|d| d.traits().filter_map(|t| t.ident()).collect::<Vec<_>>()) {
                let of = self.item_called(file, &derived).and_then(|(s, _)| owner_of(&s));
                if let Some(member) = of.and_then(|t| self.trait_member(&t, name)).filter(|m| !found.contains(m)) {
                    found.push(member);
                }
            }
        }
        match found.as_slice() {
            [only] => Some(Mention { through: Some(owner.clone()), ..Mention::of(only.clone()) }),
            _ => None,
        }
    }

    /// The field `name` of the record, the effect, or the case `owner` has.
    pub(super) fn field_named(&self, owner: &Owner, case: Option<&str>, name: &str) -> Option<Symbol> {
        let (_, node) = self.owner_node(owner)?;
        let found = fields_of(&node, case).iter().any(|f| is_called(f, name));
        found.then(|| Symbol::Field {
            owner: owner.clone(),
            case: case.map(str::to_string),
            name: name.to_string(),
        })
    }

    /// The field `name` of what a record pattern's path names: a record, or a
    /// case with a named payload.
    pub(super) fn pattern_field(&self, file: SourceFile, path: &ast::Path, name: &str) -> Option<Symbol> {
        let segments: Vec<String> = path.segments().filter_map(|s| s.ident()).collect();
        let owner = owner_of(&self.item_called(file, segments.first()?)?.0)?;
        self.field_named(&owner, segments.get(1).map(String::as_str), name)
    }

    /// The parameter at `index` of what `called` is, or its payload's field.
    pub(super) fn parameter(&self, called: &Symbol, index: usize) -> Option<Symbol> {
        if let Symbol::Case { owner, name } = called {
            let (_, node) = self.owner_node(owner)?;
            let field = fields_of(&node, Some(name)).into_iter().nth(index)?;
            let label = field.children().find_map(ast::Name::cast)?.ident()?;
            return self.field_named(owner, Some(name), &label);
        }
        let declared = self.declared(called).into_iter().next()?;
        let param = ast::FnDecl::cast(declared.node)?.params()?.params().nth(index)?;
        let name = param.name()?;
        let at = name.syntax().text_range();
        Some(Symbol::Local { file: declared.file, at, name: name.ident()? })
    }

    /// What `written`, a name in the scope of `file`, says as a type or a
    /// trait, with anything it holds called `name`. For a comment, which says
    /// `name` of the declaration it is on without saying whose.
    pub(super) fn held_by(&self, file: SourceFile, node: &SyntaxNode, name: &str) -> Option<Symbol> {
        let module = khora_hir::item_map(self.db, file).module.clone();
        match node.kind() {
            SyntaxKind::TYPE_DECL | SyntaxKind::EFFECT_DECL => {
                let owner = (module, node.children().find_map(ast::Name::cast)?.ident()?);
                let case = || node.descendants().filter(|n| n.kind() == SyntaxKind::VARIANT_CASE);
                if case().any(|n| is_called(&n, name)) {
                    return Some(Symbol::Case { owner, name: name.to_string() });
                }
                self.field_named(&owner, None, name)
            }
            SyntaxKind::VARIANT_CASE => {
                let owner = node.ancestors().find_map(ast::TypeDecl::cast)?.name()?.ident()?;
                let case = node.children().find_map(ast::Name::cast)?.ident()?;
                self.field_named(&(module, owner), Some(&case), name)
            }
            SyntaxKind::TRAIT_DECL | SyntaxKind::IMPL_DECL => {
                let holds = node.children().any(|n| is_called(&n, name));
                holds.then(|| self.member_of(file, node, name)).flatten()
            }
            _ => None,
        }
    }
}

/// The fields a declaration gives: a record's, an effect's operations, or
/// those of the payload of `case`.
fn fields_of(node: &SyntaxNode, case: Option<&str>) -> Vec<SyntaxNode> {
    let is_field = |n: &SyntaxNode| n.kind() == SyntaxKind::FIELD;
    if let Some(case) = case {
        let mut cases = node.descendants().filter(|n| n.kind() == SyntaxKind::VARIANT_CASE);
        let found = cases.find(|n| is_called(n, case)).and_then(|n| ast::VariantCase::cast(n)?.fields());
        return found.map(|f| f.syntax().children().filter(is_field).collect()).unwrap_or_default();
    }
    match ast::TypeDecl::cast(node.clone()).map(|t| t.definition()) {
        Some(Some(ast::Type::Record(record))) => record.syntax().children().filter(is_field).collect(),
        Some(_) => Vec::new(),
        None => node.children().filter(is_field).collect(),
    }
}
