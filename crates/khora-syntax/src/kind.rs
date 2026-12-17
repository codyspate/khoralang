//! The single `SyntaxKind` enum used for both tokens and CST nodes.
//!
//! Token kinds are produced by [`crate::lexer`]; node kinds are produced by the
//! parser. Keeping them in one enum is what lets `rowan` store a lossless tree
//! where every byte of the original source is reachable.

#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum SyntaxKind {
    // --- trivia ---------------------------------------------------------
    WHITESPACE = 0,
    LINE_COMMENT,
    BLOCK_COMMENT,

    // --- literals -------------------------------------------------------
    INT_LIT,
    FLOAT_LIT,
    /// `0.01d` -- an exact decimal. The language's only literal suffix.
    DECIMAL_LIT,
    STRING_LIT,
    /// `'a'`, `'\n'`, `'\u{1F600}'` — one Unicode scalar value.
    CHAR_LIT,

    // --- names ----------------------------------------------------------
    IDENT,
    /// A lifetime-style row variable: `'r`.
    ROW_VAR,

    // --- keywords -------------------------------------------------------
    //
    // `HANDLER_KW`, `FOR_KW`, `CONTEXT_KW`, `TEST_KW`, `BENCH_KW`,
    // `DERIVE_KW`, `EXTERN_KW` and `UNSTABLE_KW` are *contextual*: the lexer
    // never produces them, the parser
    // remaps an `IDENT` to one of them in the single position where the word is
    // a keyword. See `CONTEXTUAL_KEYWORDS` below.
    MODULE_KW,
    IMPORT_KW,
    TYPE_KW,
    TRAIT_KW,
    IMPL_KW,
    FN_KW,
    MATCH_KW,
    LET_KW,
    MUT_KW,
    PUB_KW,
    AS_KW,
    IF_KW,
    ELSE_KW,
    FORALL_KW,
    CONST_KW,
    EFFECT_KW,
    EXTERN_KW,
    WITH_KW,
    RAISES_KW,
    RAISE_KW,
    HANDLER_KW,
    FOR_KW,
    IN_KW,
    CONTEXT_KW,
    ROW_KW,
    CATCH_KW,
    TEST_KW,
    BENCH_KW,
    DERIVE_KW,
    UNSTABLE_KW,
    WHILE_KW,
    LOOP_KW,
    BREAK_KW,
    CONTINUE_KW,
    RETURN_KW,
    TRUE_KW,
    FALSE_KW,

    // --- punctuation ----------------------------------------------------
    SEMICOLON,
    COMMA,
    DOT,
    DOT_DOT,
    COLON,
    /// `::` — the path separator, for compile-time namespaces.
    COLON_COLON,
    UNDERSCORE,
    PIPE,
    /// `|>`
    PIPE_GT,
    /// `||>` — the flow operator.
    PIPE_PIPE_GT,
    /// `->`
    THIN_ARROW,
    /// `=>`
    FAT_ARROW,
    EQ,
    PLUS,
    MINUS,
    STAR,
    SLASH,
    PERCENT,
    BANG,
    AMP_AMP,
    PIPE_PIPE,
    EQ_EQ,
    BANG_EQ,
    LT_EQ,
    GT_EQ,
    LT,
    GT,
    L_PAREN,
    R_PAREN,
    L_BRACE,
    R_BRACE,
    L_BRACK,
    R_BRACK,

    /// Any byte sequence the lexer could not classify.
    LEX_ERROR,

    // --- declarations ---------------------------------------------------
    SOURCE_FILE,
    MODULE_DECL,
    IMPORT_DECL,
    IMPORT_LIST,
    IMPORT_ITEM,
    IMPORT_GLOB,
    TYPE_DECL,
    /// `derive(Eq, Ord)` — the traits a `type` asks the compiler to write for
    /// it. A child of the `TYPE_DECL` it introduces, not a declaration of its
    /// own: there is nothing to say about a `derive` apart from the type.
    DERIVE_CLAUSE,
    TRAIT_DECL,
    IMPL_DECL,
    /// `type Item;` inside a trait or an impl.
    ASSOC_TYPE_DECL,
    /// The `A + B` after `:` on a type parameter, a trait, or an impl.
    TYPE_BOUNDS,
    EFFECT_DECL,
    /// `row Deps = { db: Db };` — a name for a set of capabilities.
    ROW_DECL,
    CONTEXT_DECL,
    TEST_DECL,
    BENCH_DECL,
    FN_DECL,
    LET_DECL,
    /// A named constant at module level: `const alphabet = "bcd..";`.
    ///
    /// Separate from `LET_DECL` because it is a different thing that happens to
    /// read alike. A `let` is a binding inside a body, evaluated once where it
    /// is written; a `const` is a named expression, lowered afresh at each
    /// mention, with no initialization order and nothing to release at exit.
    CONST_DECL,
    PARAM_LIST,
    PARAM,
    /// `with { ledger: Ledger }` on a signature or a function type.
    WITH_CLAUSE,
    /// `raises DbError + ModelError` on a signature or a function type.
    RAISES_CLAUSE,

    // --- names / paths --------------------------------------------------
    NAME,
    NAME_REF,
    PATH,

    // --- types ----------------------------------------------------------
    TYPE_PARAMS,
    TYPE_PARAM,
    TYPE_ARGS,
    VARIANT_TYPE,
    VARIANT_CASE,
    FIELD_LIST,
    FIELD,
    TUPLE_FIELD_LIST,
    RECORD_TYPE,
    ROW_TAIL,
    FN_TYPE,
    PATH_TYPE,
    TUPLE_TYPE,
    UNIT_TYPE,
    PAREN_TYPE,
    FORALL_TYPE,
    /// A const-generic argument written as a literal, e.g. `Embedding<1536, F32>`.
    LITERAL_TYPE,
    /// `E1 + E2` — an open union of typed failure channels.
    UNION_TYPE,

    // --- statements -----------------------------------------------------
    BLOCK,
    EXPR_STMT,

    // --- expressions ----------------------------------------------------
    LITERAL_EXPR,
    PATH_EXPR,
    PLACEHOLDER_EXPR,
    RECORD_EXPR,
    RECORD_EXPR_FIELD,
    /// The `..old` in `{ ..old, field: value }`: where the fields nobody
    /// named come from.
    RECORD_EXPR_BASE,
    TUPLE_EXPR,
    /// `[a, b, c]`
    LIST_EXPR,
    /// `if c => x` inside `[..]`: `x` when `c` holds, nothing otherwise.
    LIST_IF,
    /// `for p in xs => e` inside `[..]`: one `e` per item of `xs`.
    LIST_FOR,
    /// `..xs` inside `[..]`: every element of the list `xs`.
    LIST_SPREAD,
    UNIT_EXPR,
    PAREN_EXPR,
    LAMBDA_EXPR,
    IF_EXPR,
    WHILE_EXPR,
    FOR_EXPR,
    LOOP_EXPR,
    BREAK_EXPR,
    CONTINUE_EXPR,
    RETURN_EXPR,
    /// `x = expr` — an expression of type `()`, as in Rust.
    ASSIGN_EXPR,
    /// `raise DbError.QueryFailed(e)` — performs an operation of the error row.
    RAISE_EXPR,
    /// `expr!` — marks a call that can abort the enclosing function.
    TRY_EXPR,
    /// `handler for Ledger { .. }`
    HANDLER_EXPR,
    /// `expr catch { .. }` — handles part of the error row.
    CATCH_EXPR,
    /// `expr with { .. }` — installs handlers over a single expression.
    WITH_EXPR,
    /// `with { .. } { .. }` — installs handlers over a region.
    WITH_BLOCK,
    MATCH_EXPR,
    MATCH_ARM,
    MATCH_GUARD,
    CALL_EXPR,
    ARG_LIST,
    /// `verbose: true` inside an argument list.
    LABELED_ARG,
    FIELD_EXPR,
    PIPE_EXPR,
    /// `||> a |> b` -- the flow operator's anonymous pipeline. Its children are
    /// the stages; the parameter they pipe from is made during lowering.
    FLOW_EXPR,
    BIN_EXPR,
    PREFIX_EXPR,
    BLOCK_EXPR,

    // --- patterns -------------------------------------------------------
    WILDCARD_PAT,
    IDENT_PAT,
    LITERAL_PAT,
    PATH_PAT,
    TUPLE_STRUCT_PAT,
    RECORD_PAT,
    RECORD_PAT_FIELD,
    TUPLE_PAT,

    /// Placeholder node emitted for unparseable input so the tree stays lossless.
    ERROR,

    /// Sentinel; must stay last.
    EOF,
}

use SyntaxKind::*;

impl SyntaxKind {
    /// Trivia is attached to the tree but ignored by the parser's token stream.
    pub fn is_trivia(self) -> bool {
        matches!(self, WHITESPACE | LINE_COMMENT | BLOCK_COMMENT)
    }

    pub fn is_literal(self) -> bool {
        matches!(
            self,
            INT_LIT | FLOAT_LIT | DECIMAL_LIT | STRING_LIT | CHAR_LIT | TRUE_KW | FALSE_KW
        )
    }

    /// Reserved words that can begin a top-level declaration; used for error
    /// recovery.
    ///
    /// `context`, `test`, `bench` and `derive` also begin declarations but are
    /// contextual keywords, so they arrive as `IDENT` and cannot be recognized
    /// by kind alone — the parser's `at_decl_start` covers those.
    pub fn is_decl_start(self) -> bool {
        matches!(
            self,
            PUB_KW
                | TYPE_KW
                | TRAIT_KW
                | IMPL_KW
                | FN_KW
                | CONST_KW
                // `let` cannot start a declaration — that is `const` — but it
                // is listed so recovery stops at one rather than swallowing it
                // into the declaration above, which is what makes the "did you
                // mean `const`" diagnostic land on the right line.
                | LET_KW
                | MODULE_KW
                | IMPORT_KW
                | EFFECT_KW
        )
    }

    /// True for the token kinds the parser produces by remapping an `IDENT`.
    pub fn is_contextual_keyword(self) -> bool {
        self.contextual_keyword_text().is_some()
    }
}

/// Declares every reserved word once, generating both the lexer's lookup and
/// the list the editor grammar is checked against.
macro_rules! keywords {
    ($($text:literal => $kind:ident),* $(,)?) => {
        /// Every *hard* reserved word in Khora: a word that can never be used
        /// as an identifier.
        ///
        /// `editors/vscode/syntaxes/khora.tmLanguage.json` must list exactly
        /// these; the `keywords_match_the_lexer` test enforces it.
        pub const KEYWORDS: &[&str] = &[$($text),*];

        impl SyntaxKind {
            /// The token kind for a hard keyword, or `None` for an identifier.
            ///
            /// Contextual keywords deliberately return `None`: they must reach
            /// the parser as `IDENT` so they stay usable as ordinary names.
            pub fn from_keyword(text: &str) -> Option<SyntaxKind> {
                match text {
                    $($text => Some($kind),)*
                    _ => None,
                }
            }
        }
    };
}

/// Declares the contextual keywords, generating the spelling lookup the parser
/// uses to recognize one and the list the editor grammar is checked against.
macro_rules! contextual_keywords {
    ($($text:literal => $kind:ident),* $(,)?) => {
        /// Words that are keywords in exactly one position and ordinary
        /// identifiers everywhere else.
        ///
        /// `editors/vscode/syntaxes/khora.tmLanguage.json` must list exactly
        /// these in its `contextual-keywords` rules; the
        /// `contextual_keywords_match_the_lexer` test enforces it.
        pub const CONTEXTUAL_KEYWORDS: &[&str] = &[$($text),*];

        impl SyntaxKind {
            /// The spelling of a contextual keyword kind, or `None` for every
            /// other kind. This is the parser's only reason to look at text.
            pub fn contextual_keyword_text(self) -> Option<&'static str> {
                match self {
                    $($kind => Some($text),)*
                    _ => None,
                }
            }
        }
    };
}

keywords! {
    "module" => MODULE_KW,
    "import" => IMPORT_KW,
    "type" => TYPE_KW,
    "trait" => TRAIT_KW,
    "impl" => IMPL_KW,
    "fn" => FN_KW,
    "match" => MATCH_KW,
    "let" => LET_KW,
    "mut" => MUT_KW,
    "pub" => PUB_KW,
    "as" => AS_KW,
    "if" => IF_KW,
    "else" => ELSE_KW,
    "forall" => FORALL_KW,
    "const" => CONST_KW,
    "effect" => EFFECT_KW,
    "with" => WITH_KW,
    "raises" => RAISES_KW,
    "raise" => RAISE_KW,
    "catch" => CATCH_KW,
    "while" => WHILE_KW,
    "loop" => LOOP_KW,
    "break" => BREAK_KW,
    "continue" => CONTINUE_KW,
    "for" => FOR_KW,
    "return" => RETURN_KW,
    "true" => TRUE_KW,
    "false" => FALSE_KW,
}

// Reserving these would cost more than it buys: they are the obvious names
// for a request callback, a dependency bundle, a variable under test and a
// benchmark input, and `std/net/http_native.kh` already had to rename a parameter away
// from `handler` once. Rust keeps `test` usable as an identifier for the same
// reason. Each is a keyword in one position only, and in that position an
// ordinary identifier is not grammatical, so there is nothing to disambiguate.
//
// `for` is here only because `handler for E { .. }` needs it, and it is
// recognized solely in that position. The `for` loop of phase 3 will make it a
// hard keyword; do not rely on it as an identifier.
contextual_keywords! {
    "handler" => HANDLER_KW,
    "in" => IN_KW,
    "context" => CONTEXT_KW,
    // `row Deps = { .. }`, and only at declaration position. `row` and `Row`
    // are ordinary words -- `std::db` exports a `Row` and eighty places name a
    // local `row` -- so reserving it outright would rename them for one
    // declaration form nobody writes twice a day.
    "row" => ROW_KW,
    "test" => TEST_KW,
    "bench" => BENCH_KW,
    // `derive(..)` only, and only immediately before `type`. Rust spells it as
    // an attribute, `#[derive(Eq)]`, and Khora has no attribute syntax and no
    // reason to invent one for a single feature — so the word stands on its own
    // line above the declaration, which is where a Rust reader already looks
    // for it. Contextual because `derive` is an ordinary thing to call a
    // function or a local, and reserving it would be a tax on every program
    // that never derives anything.
    "derive" => DERIVE_KW,
    // `extern fn` only, and every other language that has the word spells it
    // as a hard keyword. Contextual anyway, for the reason above: it costs
    // nothing here, and adding it cannot break a program that already uses the
    // word for something.
    "extern" => EXTERN_KW,
    // `pub unstable fn ..`, and only between `pub` and the declaration's own
    // keyword: an item that is not settled yet, which using reports and the
    // compatibility promise does not cover. Contextual for the reason the two
    // above are: the slot is one no identifier can stand in, so recognizing
    // the word there costs no program its name. It was held as a reserved
    // word until it had this meaning.
    "unstable" => UNSTABLE_KW,
}

/// Words refused as identifiers that mean nothing yet.
///
/// **Khora has no editions**, and `unstable` marks a library item rather than
/// a piece of syntax, so a keyword added after 1.0 breaks every program that
/// used the word as a name, with no mechanism to migrate one. Holding a word
/// back now costs one name nobody may use; holding it back after 1.0 is not
/// available at any price.
///
/// What this buys is the *option* to spend a word, and nothing more. It does
/// not promise the feature arrives, and it does not promise the spelling: if
/// generators arrive written `gen`, the reservation of `yield` bought a name
/// nobody could use and no feature. That is why the list is short and why
/// every entry below names the thing it is held for — a reservation with no
/// stated purpose cannot be argued out of the list by the next reader.
///
/// These are deliberately **not** in [`KEYWORDS`]: a reserved word has no
/// kind, no production and no position, so the lexer hands it to the parser as
/// an `IDENT` like any other name and the parser refuses it where a name would
/// be bound. Putting one in `KEYWORDS` would make the editor grammar color a
/// word the language does not have.
///
/// A word already used as an identifier in this repository cannot go here
/// without breaking the build, which is why `struct` is absent: `std/schema.kh`
/// exports `pub fn struct`.
pub const RESERVED_WORDS: &[&str] = &[
    // `docs/design/typeclasses.md` §7 lists a `where` clause as the follow-on
    // to `+`-separated bounds. It is also the entry with direct evidence that
    // a user reaches for the name: errata 75 found `pub fn where_` in
    // `std::schema`, decorated against a reservation that did not exist.
    "where",
    // Generators are open work in the roadmap's §6 list, and suspension is
    // what `yield` spells in every language that has it. It is an ordinary
    // English noun -- a yield of a crop, a yield on a bond -- so a program
    // that never suspends anything can still want the name.
    "yield",
    // `docs/design/testing.md` calls taking an assertion's comparison apart
    // "a macro-shaped problem and not one to solve before there are macros",
    // which is the repository expecting the feature in its own words. A tool
    // that manipulates macros wants the word for a field or a local.
    "macro",
    // `extern fn` is permitted by package name in the manifest, so a package
    // outside `std` can already declare one, and `docs/design/soundness.md`'s
    // argument is that the trusted boundary is where the obligation lives.
    // Marking that boundary in the source is the obvious next thing to want,
    // and every language with the concept spells it this way.
    "unsafe",
];

/// Whether `text` is a word held for a later Khora.
///
/// A linear scan of a four-element list, called where the parser is about to
/// bind a name — not per token. A reserved word reached as a *field
/// projection* (`config.unsafe`) is somebody else's field name and none of
/// Khora's business.
pub fn is_reserved_word(text: &str) -> bool {
    RESERVED_WORDS.contains(&text)
}

impl From<SyntaxKind> for rowan::SyntaxKind {
    fn from(kind: SyntaxKind) -> Self {
        Self(kind as u16)
    }
}

/// The `rowan` language marker for Khora.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Khora {}

impl rowan::Language for Khora {
    type Kind = SyntaxKind;

    fn kind_from_raw(raw: rowan::SyntaxKind) -> Self::Kind {
        assert!(raw.0 <= EOF as u16, "unknown SyntaxKind: {}", raw.0);
        // SAFETY: `SyntaxKind` is `#[repr(u16)]` and the discriminant was just
        // range-checked against the last variant.
        unsafe { std::mem::transmute::<u16, SyntaxKind>(raw.0) }
    }

    fn kind_to_raw(kind: Self::Kind) -> rowan::SyntaxKind {
        kind.into()
    }
}

pub type SyntaxNode = rowan::SyntaxNode<Khora>;
pub type SyntaxToken = rowan::SyntaxToken<Khora>;
pub type SyntaxElement = rowan::SyntaxElement<Khora>;
