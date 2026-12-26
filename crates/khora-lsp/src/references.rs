//! Find all references: everywhere one thing is named.
//!
//! Not by matching text. Every token spelled like the thing is read, by
//! [`crate::names`], and kept when it is the same [`Symbol`]. That is the
//! compiler's own answer, so an alias counts, a name shadowed in one file does
//! not, and two modules that each declare a `Point` stay apart -- the identity
//! is the declaration, not the spelling.
//!
//! Renaming asks the same question for writing, and answers more: see
//! [`crate::rename`].

use khora_db::{Db, SourceFile, SourceRoot};
use text_size::{TextRange, TextSize};

use crate::names::{Mention, Names, Reading, Symbol, Word};

/// Everywhere one thing is named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct References {
    /// Ranges per file, in source order.
    pub sites: Vec<(SourceFile, Vec<TextRange>)>,
}

/// Every mention of whatever is at `offset`, or, with `only`, those in one
/// file.
///
/// **`only` is for highlighting**, which an editor asks for on every move of
/// the cursor and which must not walk the workspace to answer.
pub fn at(
    db: &dyn Db,
    root: SourceRoot,
    file: SourceFile,
    offset: TextSize,
    include_declaration: bool,
    only: Option<SourceFile>,
) -> Option<References> {
    let names = Names::new(db, root);
    let (_, Reading::Names(mentions)) = names.at(file, offset)? else { return None };
    let symbol = &mentions.first()?.symbol;
    let found = match only {
        Some(one) => vec![(one, names.in_file(symbol, one))],
        None => names.everywhere(symbol),
    };
    let sites = found
        .into_iter()
        .map(|(each, words)| (each, ranges(&words, symbol, include_declaration)))
        .filter(|(_, ranges)| !ranges.is_empty())
        .collect();
    Some(References { sites })
}

fn ranges(words: &[(Word, Mention)], symbol: &Symbol, include_declaration: bool) -> Vec<TextRange> {
    // A pattern's binding is where it is declared, whatever its shorthand
    // also says of the field.
    let is_declaration = |word: &Word, mention: &Mention| {
        mention.declares || matches!(symbol, Symbol::Local { at, .. } if *at == word.range)
    };
    let mut out: Vec<TextRange> = words
        .iter()
        .filter(|(word, mention)| include_declaration || !is_declaration(word, mention))
        .map(|(word, _)| word.range)
        .collect();
    out.sort_by_key(|r| r.start());
    out.dedup();
    out
}
