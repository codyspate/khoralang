//! Names in the code of a `///` or `//!` comment.
//!
//! **Nothing compiles a comment, so a name in one goes stale in silence.**
//! `` `fits(1)` `` above a constant is as much a mention of `fits` as a call
//! is, and a rename that passed it by left documentation about a function that
//! does not exist.
//!
//! Only code: what is between backticks, and a fence that is Khora or says
//! nothing about its language. And only what resolves the way the declaration
//! under the comment would resolve it: a path from the file's scope, a
//! parameter or a type parameter of what is documented, a field or a case of
//! it. What follows a `.` is left out, because a comment has no types to say
//! whose method it is, and so is a fence that declares the name itself.

use khora_hir::ItemKind;
use khora_syntax::ast::{self, AstNode};
use khora_syntax::{LexedStr, SyntaxKind, SyntaxNode, SyntaxToken};
use text_size::{TextRange, TextSize};

use super::{owner_of, Mention, Names, Reading, Symbol, Word};

/// One name in a comment's code.
#[derive(Debug, Clone)]
pub struct DocName {
    /// Its range in the file.
    pub range: TextRange,
    /// The path it ends: `["Fault", "Loose"]` for the `Loose` of
    /// `Fault::Loose(1)`.
    path: Vec<String>,
    /// For a label, what it is written inside: `["Fault", "Loose"]` for the
    /// `gap` of `Fault::Loose(gap: 1)`, `["Bolt"]` for that of `Bolt { gap }`.
    label_of: Option<Vec<String>>,
    /// The nodes the documented declaration starts or sits in, innermost
    /// first; empty for a module's own comment.
    pub(super) around: Vec<SyntaxNode>,
}

impl DocName {
    pub(super) fn text(&self) -> &str {
        self.path.last().map_or("", String::as_str)
    }
}

/// The comment marker's length, for a line that documents something.
fn marker(text: &str) -> Option<usize> {
    let is_doc = (text.starts_with("///") && !text.starts_with("////")) || text.starts_with("//!");
    is_doc.then_some(3)
}

/// The lines of the comment block `token` is in, in order.
fn block(token: &SyntaxToken) -> Vec<SyntaxToken> {
    let step = |from: &SyntaxToken, on: fn(&SyntaxToken) -> Option<SyntaxToken>| -> Option<SyntaxToken> {
        let gap = on(from)?;
        let next = match gap.kind() {
            SyntaxKind::WHITESPACE if gap.text().matches('\n').count() <= 1 => on(&gap)?,
            SyntaxKind::LINE_COMMENT => gap,
            _ => return None,
        };
        (next.kind() == SyntaxKind::LINE_COMMENT && marker(next.text()).is_some()).then_some(next)
    };
    let mut first = token.clone();
    while let Some(before) = step(&first, SyntaxToken::prev_token) {
        first = before;
    }
    let mut out = vec![first];
    while let Some(after) = out.last().and_then(|last| step(last, SyntaxToken::next_token)) {
        out.push(after);
    }
    out
}

/// The names in the code on the line `token`, a comment.
pub(super) fn names_on(token: &SyntaxToken) -> Vec<DocName> {
    if marker(token.text()).is_none() {
        return Vec::new();
    }
    let lines = block(token);
    let around: Vec<SyntaxNode> = lines
        .last()
        .filter(|last| last.text().starts_with("///"))
        .and_then(|last| std::iter::successors(last.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia()))
        .map(|next| next.parent_ancestors().collect())
        .unwrap_or_default();

    let content = |line: &SyntaxToken| line.text()[3..].to_string();
    let is_fence = |line: &SyntaxToken| content(line).trim_start().starts_with("```");
    let at = lines.iter().position(|l| l == token).unwrap_or(0);
    let opened: Vec<usize> = (0..at).filter(|i| is_fence(&lines[*i])).collect();
    let mut out = Vec::new();
    if opened.len() % 2 == 1 && !is_fence(token) {
        let from = opened[opened.len() - 1];
        let language = content(&lines[from]).trim_start().trim_start_matches('`').trim().to_string();
        if !matches!(language.as_str(), "" | "khora") {
            return out;
        }
        let to = (at..lines.len()).find(|i| is_fence(&lines[*i])).unwrap_or(lines.len());
        let fence: Vec<String> = lines[from + 1..to].iter().map(content).collect();
        names_in(&content(token), token, 3, &around, &mut out);
        out.retain(|name| !fence.iter().any(|line| declares(line, name.text())));
        return out;
    }
    if is_fence(token) {
        return out;
    }
    let text = content(token);
    let ticks: Vec<usize> = text.match_indices('`').map(|(i, _)| i).collect();
    for [open, close] in ticks.as_chunks::<2>().0 {
        names_in(&text[open + 1..*close], token, 3 + open + 1, &around, &mut out);
    }
    out
}

/// The names in `code`, which is `skip` bytes into the comment `token`.
fn names_in(code: &str, token: &SyntaxToken, skip: usize, around: &[SyntaxNode], out: &mut Vec<DocName>) {
    let lexed = LexedStr::new(code);
    let base = token.text_range().start() + TextSize::from(skip as u32);
    let mut at = 0u32;
    let mut path: Vec<String> = Vec::new();
    // What each open bracket belongs to, innermost last.
    let mut open: Vec<Option<(SyntaxKind, Vec<String>)>> = Vec::new();
    let mut before = SyntaxKind::WHITESPACE;
    // The last token that is not space.
    let mut last = SyntaxKind::WHITESPACE;
    for i in 0..lexed.len() {
        let (kind, text) = (lexed.kind(i), lexed.text(i));
        let range = TextRange::at(base + TextSize::from(at), TextSize::of(text));
        at += text.len() as u32;
        match kind {
            SyntaxKind::IDENT | SyntaxKind::ROW_VAR => {
                if before != SyntaxKind::COLON_COLON {
                    path.clear();
                }
                path.push(text.to_string());
                let next = (i + 1..lexed.len()).map(|i| lexed.kind(i)).find(|k| !k.is_trivia());
                let label_of = open.last().cloned().flatten().filter(|(bracket, _)| {
                    let first = matches!(last, SyntaxKind::L_PAREN | SyntaxKind::L_BRACE | SyntaxKind::COMMA);
                    let ends = match bracket {
                        SyntaxKind::L_BRACE => {
                            matches!(next, Some(SyntaxKind::COLON | SyntaxKind::COMMA | SyntaxKind::R_BRACE))
                        }
                        _ => next == Some(SyntaxKind::COLON),
                    };
                    first && ends && path.len() == 1
                });
                if before != SyntaxKind::DOT {
                    let label_of = label_of.map(|(_, of)| of);
                    out.push(DocName { range, path: path.clone(), label_of, around: around.to_vec() });
                }
            }
            SyntaxKind::L_PAREN | SyntaxKind::L_BRACE => {
                open.push((last == SyntaxKind::IDENT).then(|| (kind, path.clone())));
            }
            SyntaxKind::R_PAREN | SyntaxKind::R_BRACE => {
                open.pop();
            }
            _ => {}
        }
        before = kind;
        if !kind.is_trivia() {
            last = kind;
        }
    }
}

/// Whether `line` of an example introduces `name` itself.
fn declares(line: &str, name: &str) -> bool {
    let words: Vec<&str> = line.split(|c: char| !(c == '_' || c.is_alphanumeric())).filter(|w| !w.is_empty()).collect();
    words.windows(2).any(|pair| {
        matches!(pair[0], "let" | "mut" | "fn" | "type" | "trait" | "effect" | "const" | "for" | "context" | "row")
            && pair[1] == name
    })
}

impl Names<'_> {
    /// What a name in a comment is: see the module's own comment.
    pub(super) fn read_doc(&self, word: &Word) -> Reading {
        let super::Place::Doc(doc) = &word.place else { return Reading::Nothing };
        let found = match (&doc.label_of, doc.path.as_slice()) {
            (Some(of), [name]) => self
                .read_doc_path(word, doc, of)
                .and_then(|called| self.labeled(&called.symbol, name))
                .map(Mention::of),
            (_, path) => self.read_doc_path(word, doc, path),
        };
        found.map_or(Reading::Nothing, |m| Reading::Names(vec![m]))
    }

    fn read_doc_path(&self, word: &Word, doc: &DocName, path: &[String]) -> Option<Mention> {
        match path {
            [name] => self.read_doc_name(word, doc, name),
            [.., owner, name] => {
                // The type and what it has, whatever modules come before it.
                let scoped = self.item_called(word.file, owner).and_then(|(symbol, _)| owner_of(&symbol));
                let builtin = khora_hir::is_builtin_type(owner).then(|| (None, super::builtin_name(owner)));
                let owner = scoped.or(builtin)?;
                let held = self.associated(&owner, name);
                held.or_else(|| self.field_named(&owner, None, name).map(Mention::of))
            }
            [] => None,
        }
    }

    /// The parameter or the field of `called` that the label `name` is.
    fn labeled(&self, called: &Symbol, name: &str) -> Option<Symbol> {
        if let Some(owner) = owner_of(called) {
            return self.field_named(&owner, None, name);
        }
        (0..).map_while(|index| self.parameter(called, index)).find(|s| s.name() == name)
    }

    fn read_doc_name(&self, word: &Word, doc: &DocName, name: &str) -> Option<Mention> {
        let file = word.file;
        let start = doc.around.first().map(|n| n.text_range().start());
        // What the comment is on, and then what that is written in.
        let documented = doc.around.iter().filter(|n| Some(n.text_range().start()) == start);
        for node in documented {
            let Some(f) = ast::FnDecl::cast(node.clone()) else { continue };
            let mut params = f.params().into_iter().flat_map(|p| p.params().collect::<Vec<_>>());
            let param = params.find_map(|p| p.name().filter(|n| n.ident().as_deref() == Some(name)));
            if let Some(param) = param {
                let at = param.syntax().text_range();
                return Some(Mention::of(Symbol::Local { file, at, name: name.to_string() }));
            }
        }
        if let Some(param) = self.type_param_around(word, name) {
            return Some(Mention::of(Symbol::TypeParam { file, at: param, name: name.to_string() }));
        }
        for node in &doc.around {
            if let Some(symbol) = self.held_by(file, node, name) {
                return Some(Mention::of(symbol));
            }
        }
        let mention = self.item_mention(file, name)?;
        // A `main` in prose about programs is not this file's.
        let is_main = name == "main" && matches!(mention.symbol, Symbol::Item { kind: ItemKind::Function, .. });
        (!is_main).then_some(mention)
    }
}
