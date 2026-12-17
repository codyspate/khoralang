//! String in, string out. Nothing here reads a file.

use super::*;

fn module(source: &str) -> Module {
    let parsed = khora_syntax::parse(source);
    assert!(parsed.ok(), "the fixture should parse: {:?}", parsed.errors());
    module_of(&parsed.source_file())
}

fn only(source: &str) -> Item {
    let m = module(source);
    assert_eq!(m.items.len(), 1, "expected exactly one item: {:?}", m.items);
    m.items.into_iter().next().unwrap()
}

// --- what counts as documentation -------------------------------------------

#[test]
fn a_doc_comment_attaches_to_the_declaration_below_it() {
    let item = only("module m;\n\n/// The first line.\n/// The second.\npub fn f() -> Int { 1 }\n");
    assert_eq!(item.doc, ["The first line.", "The second."]);
}

/// The distinction the whole convention rests on: `///` is published and `//`
/// is a note to whoever maintains the file.
#[test]
fn a_plain_comment_is_not_documentation() {
    let item = only("module m;\n\n// A note to a maintainer.\npub fn f() -> Int { 1 }\n");
    assert!(item.doc.is_empty(), "a `//` comment should not be published: {:?}", item.doc);
}

/// A `//` between the block and the item ends it, which is what stops an
/// internal note from being pulled in behind real documentation.
#[test]
fn a_plain_comment_underneath_ends_the_block() {
    let item = only(
        "module m;\n\n/// Published.\n// TODO: this is slow.\npub fn f() -> Int { 1 }\n",
    );
    assert!(item.doc.is_empty(), "the note broke the run: {:?}", item.doc);
}

/// Two blocks separated by a blank line are two different things -- the upper
/// one is usually about the item above, or about the section.
#[test]
fn a_blank_line_ends_the_block() {
    let item = only(
        "module m;\n\n/// About something else.\n\n/// About this.\npub fn f() -> Int { 1 }\n",
    );
    assert_eq!(item.doc, ["About this."]);
}

/// A run of slashes is a divider somebody drew.
#[test]
fn a_divider_is_not_documentation() {
    let item =
        only("module m;\n\n////////////////\npub fn f() -> Int { 1 }\n");
    assert!(item.doc.is_empty(), "{:?}", item.doc);
}

#[test]
fn one_space_after_the_marker_is_removed_and_no_more() {
    let item = only(
        "module m;\n///     indented, as in a code block\n///not indented\npub fn f() -> Int { 1 }\n",
    );
    assert_eq!(item.doc, ["    indented, as in a code block", "not indented"]);
}

// --- module documentation ---------------------------------------------------

#[test]
fn module_docs_come_from_bang_comments() {
    let m = module("module m;\n\n//! What this module is.\n//!\n//! More.\n\npub fn f() -> Int { 1 }\n");
    assert_eq!(m.doc, ["What this module is.", "", "More."]);
    assert_eq!(m.path.as_deref(), Some("m"));
}

/// `std` writes its narration after the imports, and a reader might reasonably
/// write it before them. Neither position is wrong.
#[test]
fn module_docs_may_sit_either_side_of_the_imports() {
    let before = module("module m;\n//! Above.\nimport std::core::{Int};\n\npub fn f() -> Int { 1 }\n");
    let after = module("module m;\nimport std::core::{Int};\n//! Below.\n\npub fn f() -> Int { 1 }\n");
    assert_eq!(before.doc, ["Above."]);
    assert_eq!(after.doc, ["Below."]);
}

/// After a declaration, a `//!` is describing something narrower than the
/// module, so it is not the module's text.
#[test]
fn a_bang_comment_after_a_declaration_is_not_the_modules() {
    let m = module("module m;\n//! Mine.\npub fn f() -> Int { 1 }\n//! Not mine.\n");
    assert_eq!(m.doc, ["Mine."]);
}

#[test]
fn a_module_path_with_several_segments_survives() {
    assert_eq!(module("module std::net::socket;\n").path.as_deref(), Some("std::net::socket"));
}

// --- what is exported -------------------------------------------------------

#[test]
fn an_unexported_item_is_not_documented() {
    let m = module("module m;\n\n/// Private.\nfn f() -> Int { 1 }\n\n/// Public.\npub fn g() -> Int { 2 }\n");
    assert_eq!(m.items.len(), 1);
    assert_eq!(m.items[0].name, "g");
}

/// An inherent method is documented when it says it is API.
///
/// This used to assert the opposite — that the keyword was ignored — because
/// nothing read it and `std` never wrote it. 13.11 made it mean something, so
/// what a reference lists and what another module may call are one set again.
#[test]
fn an_exported_method_of_an_exported_type_is_documented() {
    let m = module(
        "module m;\n\n\
         pub type Counter = { n: Int };\n\n\
         impl Counter {\n  /// How many.\n  pub fn count(self) -> Int { self.n }\n}\n",
    );
    let methods = m.items.iter().find(|i| i.kind == Kind::Methods).expect("an impl block");
    assert_eq!(methods.name, "Counter");
    assert_eq!(methods.members.len(), 1);
    assert_eq!(methods.members[0].name, "count");
    assert_eq!(methods.members[0].doc, ["How many."]);
}

/// And a helper on a public type is not, because nobody outside can call it.
#[test]
fn an_unexported_method_of_an_exported_type_is_not_documented() {
    let m = module(
        "module m;\n\n\
         pub type Counter = { n: Int };\n\n\
         impl Counter {\n  \
         pub fn count(self) -> Int { Counter::twice(self) }\n  \
         fn twice(self) -> Int { self.n * 2 }\n}\n",
    );
    let methods = m.items.iter().find(|i| i.kind == Kind::Methods).expect("an impl block");
    let names: Vec<&str> = methods.members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["count"], "a private helper is not part of the API");
}

/// A trait impl's methods are the trait's and are not filtered: `Show` is
/// reachable wherever the type is, and the keyword is not read there.
#[test]
fn a_trait_impls_methods_are_documented_without_the_keyword() {
    let m = module(
        "module m;\n\n\
         pub trait Show { fn show(self) -> String; }\n\
         pub type Counter = { n: Int };\n\n\
         impl Show for Counter {\n  fn show(self) -> String { \"c\" }\n}\n",
    );
    let imp = m.items.iter().find(|i| i.kind == Kind::TraitImpl).expect("a trait impl");
    assert_eq!(imp.members.len(), 1);
    assert_eq!(imp.members[0].name, "show");
}

#[test]
fn methods_of_an_unexported_type_are_not_documented() {
    let m = module(
        "module m;\n\ntype Hidden = { n: Int };\n\nimpl Hidden {\n  fn count(self) -> Int { self.n }\n}\n",
    );
    assert!(m.items.is_empty(), "{:?}", m.items);
}

/// A generic type's impl is written `impl<A> List<A>` and the declaration is
/// `pub type List<A>`; matching on the base name is what connects them.
#[test]
fn a_generic_impl_is_matched_to_its_declaration() {
    let m = module(
        "module m;\n\n\
         pub type List<A> = | Nil | Cons(head: A, tail: List<A>);\n\n\
         impl<A> List<A> {\n  /// How many.\n  pub fn length(self) -> Int { 0 }\n}\n",
    );
    let methods = m.items.iter().find(|i| i.kind == Kind::Methods).expect("an impl block");
    assert_eq!(methods.name, "List<A>");
    assert_eq!(methods.members[0].name, "length");
}

#[test]
fn a_trait_implementation_is_named_by_both_halves() {
    let m = module(
        "module m;\n\n\
         pub type Money = { units: Int };\n\
         pub trait Show { fn show(self) -> String; }\n\n\
         impl Show for Money {\n  /// Digits.\n  fn show(self) -> String { \"\" }\n}\n",
    );
    let found = m.items.iter().find(|i| i.kind == Kind::TraitImpl).expect("a trait impl");
    assert_eq!(found.name, "Show for Money");
}

/// An impl of somebody else's trait for somebody else's type is not this
/// module's API, whatever file it happens to be written in.
#[test]
fn an_impl_for_a_type_from_elsewhere_is_not_documented() {
    let m = module(
        "module m;\n\nimpl Show for Int {\n  fn show(self) -> String { \"\" }\n}\n",
    );
    assert!(m.items.is_empty(), "{:?}", m.items);
}

// --- signatures -------------------------------------------------------------

#[test]
fn a_function_is_its_signature_and_never_its_body() {
    let item = only("module m;\npub fn add(a: Int, b: Int) -> Int { a + b }\n");
    assert_eq!(item.signature, "pub fn add(a: Int, b: Int) -> Int");
}

/// A signature wrapped over several lines is a formatting decision about a
/// source file. A reference wants one line to scan.
#[test]
fn a_wrapped_signature_is_collapsed() {
    let item = only(
        "module m;\npub fn open(\n  host: String,\n  port: Int,\n) -> Result<Connection, PgError> { todo }\n",
    );
    assert_eq!(item.signature, "pub fn open(host: String, port: Int) -> Result<Connection, PgError>");
}

#[test]
fn effect_rows_and_generics_survive() {
    let item = only(
        "module m;\npub fn run<A>(f: A) -> A with { io: Io } raises IoError { f }\n",
    );
    assert_eq!(item.signature, "pub fn run<A>(f: A) -> A with { io: Io } raises IoError");
}

/// A type's shape is the documentation, so it is printed as written rather than
/// squeezed onto one line.
#[test]
fn a_type_keeps_the_shape_it_was_written_in() {
    let item = only("module m;\npub type Cell =\n  | Null\n  | Text(String)\n  | Number(Int);\n");
    assert_eq!(item.signature, "pub type Cell =\n  | Null\n  | Text(String)\n  | Number(Int);");
}

/// A `///` inside a record belongs to its field and is emitted there. Leaving
/// it in the type's own block would print it twice.
#[test]
fn comments_inside_a_type_are_not_repeated_in_its_signature() {
    let item = only(
        "module m;\npub type Row = {\n  /// The cells.\n  cells: List<Cell>,\n};\n",
    );
    assert!(!item.signature.contains("The cells"), "{}", item.signature);
    assert_eq!(item.members.len(), 1);
    assert_eq!(item.members[0].name, "cells");
    assert_eq!(item.members[0].doc, ["The cells."]);
}

#[test]
fn a_variant_case_carries_its_own_documentation() {
    let item = only(
        "module m;\npub type E =\n  /// Nothing answered.\n  | Unreachable(String)\n  /// It said no.\n  | Refused(String);\n",
    );
    let names: Vec<&str> = item.members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Unreachable", "Refused"]);
    assert_eq!(item.members[0].doc, ["Nothing answered."]);
    assert_eq!(item.members[1].doc, ["It said no."]);
    assert_eq!(item.members[1].signature, "| Refused(String)");
}

#[test]
fn a_trait_shows_its_header_and_its_functions_separately() {
    let item = only(
        "module m;\npub trait Ord: Eq {\n  /// Compare.\n  fn cmp(self, other: Self) -> Ordering;\n}\n",
    );
    assert_eq!(item.signature, "pub trait Ord: Eq");
    assert_eq!(item.members.len(), 1);
    assert_eq!(item.members[0].signature, "fn cmp(self, other: Self) -> Ordering");
}

#[test]
fn an_associated_type_is_a_member() {
    let item = only(
        "module m;\npub trait Iter {\n  /// What it yields.\n  type Item;\n  fn next(self) -> Option<Self::Item>;\n}\n",
    );
    let assoc = item.members.iter().find(|m| m.kind == Kind::AssocType).expect("an assoc type");
    assert_eq!(assoc.name, "Item");
    assert_eq!(assoc.doc, ["What it yields."]);
}

#[test]
fn a_constant_is_printed_whole() {
    let item = only("module m;\n/// The digits.\npub const digits = \"0123456789\";\n");
    assert_eq!(item.name, "digits");
    assert_eq!(item.kind, Kind::Const);
    assert_eq!(item.signature, "pub const digits = \"0123456789\";");
}

/// The comment stripper counts quotes rather than assuming a `//` is a comment,
/// because getting it wrong would silently corrupt a value.
#[test]
fn a_double_slash_inside_a_string_is_not_a_comment() {
    let item = only("module m;\npub const url = \"https://example.com\";\n");
    assert_eq!(item.signature, "pub const url = \"https://example.com\";");
}

// --- the page ---------------------------------------------------------------

#[test]
fn a_page_has_frontmatter_and_a_section_per_kind() {
    let page = markdown(&module(
        "module std::thing;\n\n//! What it is.\n\n\
         /// A number holder.\npub type N = { n: Int };\n\n\
         /// Adds.\npub fn add(a: Int) -> Int { a }\n",
    ));
    assert!(page.starts_with("---\ntitle: std::thing\n"), "{page}");
    assert!(page.contains("description: \"What it is\""), "{page}");
    assert!(page.contains("\n## Types\n"), "{page}");
    assert!(page.contains("\n## Functions\n"), "{page}");
    // Types before functions: an argument type has to mean something first.
    assert!(page.find("## Types") < page.find("## Functions"), "{page}");
    assert!(page.contains("```khora\npub fn add(a: Int) -> Int\n```"), "{page}");
}

/// A colon in the first sentence is a YAML document boundary if it is not
/// quoted, and this project's prose is full of them.
#[test]
fn a_description_with_a_colon_is_quoted() {
    let page = markdown(&module("module m;\n//! Two things: this, and that.\n"));
    assert!(page.contains("description: \"Two things: this, and that\""), "{page}");
}

/// A `# Heading` in a doc comment is a heading within that item. Emitted as
/// written it would sit above the page's own `##` sections.
#[test]
fn headings_inside_a_doc_comment_are_pushed_below_their_item() {
    let page = markdown(&module(
        "module m;\n\n/// Text.\n///\n/// # Why\n/// Because.\npub fn f() -> Int { 1 }\n",
    ));
    assert!(page.contains("\n#### Why\n"), "a `#` under an `###` item should be `####`: {page}");
    assert!(!page.contains("\n# Why\n"), "{page}");
}

#[test]
fn a_hash_inside_a_fenced_block_is_left_alone() {
    let page = markdown(&module(
        "module m;\n\n/// Text.\n///\n/// ```\n/// # not a heading\n/// ```\npub fn f() -> Int { 1 }\n",
    ));
    assert!(page.contains("\n# not a heading\n"), "{page}");
}

#[test]
fn a_module_with_nothing_exported_says_so() {
    let page = markdown(&module("module m;\n\nfn hidden() -> Int { 1 }\n"));
    assert!(page.contains("This module exports nothing."), "{page}");
}

/// A generated file that always differs from itself is a generated file nobody
/// can review.
#[test]
fn the_same_input_produces_the_same_page() {
    let source = "module m;\n//! Text.\n/// Doc.\npub fn f() -> Int { 1 }\n";
    assert_eq!(markdown(&module(source)), markdown(&module(source)));
}

/// A doc comment is wrapped to fit a source file, so the first line ends
/// wherever eighty columns fell. Taking that as the description produced a
/// sentence cut in half, which looks deliberate and is worse than nothing.
#[test]
fn the_description_is_a_sentence_and_not_a_source_line() {
    let page = markdown(&module(
        "module m;\n\
         //! Exact decimal arithmetic, for the numbers that are counted\n\
         //! rather than measured. A second sentence, not wanted here.\n",
    ));
    assert!(
        page.contains(
            "description: \"Exact decimal arithmetic, for the numbers that are counted rather than measured\""
        ),
        "{page}"
    );
}

/// The page title is the `h1`, so a `#` in the module's own text is a sibling
/// of `## Types` rather than its parent.
#[test]
fn module_headings_sit_beside_the_api_sections() {
    let page = markdown(&module(
        "module m;\n//! Text.\n//!\n//! # Background\n//! Why.\n\npub fn f() -> Int { 1 }\n",
    ));
    assert!(page.contains("\n## Background\n"), "{page}");
    assert!(page.contains("\n## Functions\n"), "{page}");
}

// --- several files, one module ----------------------------------------------

/// `std::net::socket` is written once per platform and exactly one is compiled.
/// A reference that documented whichever the directory walk reached last would
/// change when somebody renamed a file.
#[test]
fn files_sharing_a_module_path_become_one_page() {
    let linux = module("module p::sock;\n//! Sockets.\n/// Opens.\npub fn open() -> Int { 1 }\n");
    let windows = module("module p::sock;\n/// Opens.\npub fn open() -> Int { 1 }\n/// Only here.\npub fn wsa() -> Int { 2 }\n");
    let merged = merge(vec![linux, windows]);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].doc, ["Sockets."]);
    assert_eq!(merged[0].doc.len(), 1, "one block, said once");
    let names: Vec<&str> = merged[0].items.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["open", "wsa"], "a function only one platform has still appears");
}

#[test]
fn merging_sorts_by_module_path_and_leaves_others_alone() {
    let merged = merge(vec![
        module("module p::z;\npub fn a() -> Int { 1 }\n"),
        module("module p::a;\npub fn a() -> Int { 1 }\n"),
    ]);
    let paths: Vec<&str> = merged.iter().filter_map(|m| m.path.as_deref()).collect();
    assert_eq!(paths, ["p::a", "p::z"]);
}

/// Each variant's block describes that variant. Publishing one of them as the
/// module's own would be publishing Linux's notes on a page a Windows reader
/// is reading, and which one it was would depend on alphabetical order.
#[test]
fn every_platforms_module_block_is_kept() {
    let linux = module("module p::sock;\n//! Sockets, on Linux.\n//!\n//! `epoll`.\n");
    let windows = module("module p::sock;\n//! Sockets, on Windows.\n//!\n//! Winsock.\n");
    let merged = merge(vec![linux, windows]);
    assert_eq!(
        merged[0].doc,
        [
            "Sockets, on Linux.",
            "",
            "`epoll`.",
            "",
            "Sockets, on Windows.",
            "",
            "Winsock."
        ]
    );
}

/// A module whose variants say the same thing should read as though it were
/// one file.
#[test]
fn an_identical_block_is_not_repeated() {
    let a = module("module p::sock;\n//! Sockets.\n");
    let b = module("module p::sock;\n//! Sockets.\n");
    assert_eq!(merge(vec![a, b])[0].doc, ["Sockets."]);
}

/// These pages are `.md`. `{/* */}` is MDX syntax, which plain markdown
/// renders as literal text -- the note meant for whoever opens the file would
/// have appeared at the top of the page instead.
#[test]
fn the_generated_by_note_is_a_markdown_comment() {
    let page = markdown(&module("module m;\n//! Text.\n"));
    assert!(page.contains("<!-- Generated by `khora doc`"), "{page}");
    assert!(!page.contains("{/*"), "{page}");
}

/// **An `impl` on an effect, which is where every capability constructor
/// lives.**
///
/// `exported_here` matched an exported type or an exported trait, and a
/// capability is neither — so `impl FsRead { pub fn real() }` was dropped whole
/// and `FsRead::real` appeared nowhere in the reference. The same for
/// `Clock::real`, `Env::real`, `Random::seeded` and `HttpClient::real`: every
/// capability constructor in `std`, which is the one function somebody needs
/// before they can write a program that does anything at all.
///
/// They were findable in cookbook code blocks, by a reader who already knew the
/// name to search for.
#[test]
fn an_effects_methods_are_documented() {
    let page = markdown(&module(
        "module std::thing;\n\n//! What it is.\n\n\
         /// Reaching outside.\npub effect Out {\n  go: () -> Int,\n}\n\n\
         impl Out {\n  /// The real one.\n  pub fn real() -> Out {\n    \
         handler for Out { go: fn () => 1 }\n  }\n}\n",
    ));
    assert!(page.contains("\n## Effects\n"), "{page}");
    assert!(page.contains("\n## Methods\n"), "{page}");
    assert!(page.contains("pub fn real() -> Out"), "{page}");
    assert!(page.contains("The real one."), "{page}");
}

/// An effect's *operations*, which is what a caller actually writes.
///
/// `Env::arguments` and `Env::variable` are not methods on `Env`; they are the
/// operations the effect declares, and they carried the only written answers
/// to "does the argument list include the program's own name" and "why is a
/// denied read a failure rather than `None`". The page showed the declaration
/// block and stopped: `members` was `Vec::new()` for effects and for nothing
/// else that has members. Twelve effects in `std` and 155 lines of writing
/// were invisible on the website while sitting in the source the whole time.
#[test]
fn an_effects_operations_are_documented() {
    let page = markdown(&module(
        "module std::thing;\n\n//! What it is.\n\n\
         /// Reaching outside.\npub effect Out {\n  \
         /// Why this one is here.\n  go: () -> Int,\n  \
         /// And this one.\n  stop: (Int) -> (),\n}\n",
    ));
    assert!(page.contains("\n## Effects\n"), "{page}");
    assert!(page.contains("#### go"), "the operation is listed: {page}");
    assert!(page.contains("Why this one is here."), "with its documentation: {page}");
    assert!(page.contains("#### stop"), "every operation, not the first: {page}");
    assert!(page.contains("And this one."), "{page}");
}

/// An operation with nothing written about it is still listed.
///
/// A record field with no documentation is left out, because the signature
/// above already shows it and a bare entry is noise. An operation is the thing
/// a caller writes, so a list missing half of them is worse than one with a
/// bare line in it.
#[test]
fn an_undocumented_operation_is_still_listed() {
    let page = markdown(&module(
        "module std::thing;\n\n//! What it is.\n\n\
         /// Reaching outside.\npub effect Out {\n  go: () -> Int,\n}\n",
    ));
    assert!(page.contains("#### go"), "{page}");
}

/// A context's methods too, for the same reason and by the same arm.
#[test]
fn a_contexts_methods_are_documented() {
    let page = markdown(&module(
        "module std::thing;\n\n//! What it is.\n\n\
         /// Two at once.\npub context Both {\n  clock: Clock,\n}\n\n\
         impl Both {\n  /// Assembled.\n  pub fn real() -> Int { 1 }\n}\n",
    ));
    assert!(page.contains("\n## Methods\n"), "{page}");
    assert!(page.contains("pub fn real() -> Int"), "{page}");
}

// --- type parameters in headings --------------------------------------------

/// **A one-parameter type used to lose its parameter on the built page.**
/// `### Option<A>` reaches the markdown renderer, which reads `<A>` as a raw
/// HTML tag and drops it, so the heading rendered as the bare word `Option`
/// and `std::core` told a reader that `List`, `Vector`, `Option`, `Array`,
/// `Shared`, `Channel` and `Redacted` were not generic. Escaping the `<` is
/// what makes the rendered heading equal the heading as written.
#[test]
fn a_type_parameter_in_a_heading_survives_the_renderer() {
    let page = markdown(&module(
        "module std::thing;\n\n//! What it is.\n\n\
         /// A box.\npub type Box<A> = { item: A };\n\n\
         impl Box<A> {\n  /// Out.\n  pub fn get() -> Int { 1 }\n}\n",
    ));
    assert!(page.contains("### Box\\<A>"), "{page}");
    assert!(!page.contains("### Box<A>"), "the raw `<A>` would be eaten: {page}");
}

/// The escape is punctuation, which a slugger drops, so it cannot move an
/// anchor: the reference that a doc comment writes and the heading it names
/// have to still agree after escaping. This is the half of the bug that made
/// twenty-eight links dead rather than merely twenty-eight headings wrong.
#[test]
fn escaping_a_type_parameter_does_not_move_its_anchor() {
    let page = markdown(&module(
        "module std::thing;\n\n//! What it is.\n\n\
         /// A box.\npub type Box<A> = { item: A };\n\n\
         impl Box<A> {\n  /// Out. See [`put`].\n  pub fn get() -> Int { 1 }\n  \
         /// In.\n  pub fn put() -> Int { 1 }\n}\n",
    ));
    // The reference resolves against the anchor the `impl Box<A>` heading
    // took, and that anchor is computed from the text as written -- exactly as
    // `github-slugger` will compute it from the rendered `Box<A>`, since both
    // drop the backslash as punctuation.
    assert!(page.contains("[`put`](#put)"), "{page}");
    assert!(page.contains("### Box\\<A>"), "{page}");
}

/// A two-parameter type was never broken -- `<A, E>` does not parse as a tag,
/// so it survived by accident -- and escaping must not change where it lands.
#[test]
fn a_multi_parameter_type_keeps_the_anchor_it_had() {
    let page = markdown(&module(
        "module std::thing;\n\n//! What it is.\n\n\
         /// A pair.\npub type Both<A, E> = { left: A, right: E };\n\n\
         impl Both<A, E> {\n  /// Left.\n  pub fn left() -> Int { 1 }\n}\n",
    ));
    assert!(page.contains("### Both\\<A, E>"), "{page}");
}

/// And an `impl` on something this module does not export is still dropped.
///
/// The gate is what keeps a page from documenting somebody else's type because
/// a file happened to write an `impl` for it. Widening it to effects must not
/// widen it to everything.
#[test]
fn an_impl_on_a_foreign_name_is_still_dropped() {
    let page = markdown(&module(
        "module std::thing;\n\n//! What it is.\n\n\
         impl Elsewhere {\n  /// Not ours.\n  pub fn f() -> Int { 1 }\n}\n",
    ));
    assert!(!page.contains("Not ours."), "{page}");
}

// --- intra-doc references ---------------------------------------------------
//
// `std` is written with rustdoc's shortcut references. CommonMark resolves one
// only against a link reference definition, a generated page has none, and for
// a long time ninety-one of them reached the site as literal brackets. Two
// outcomes now and no third: a link, or the code span it already looked like.

#[test]
fn a_reference_becomes_a_link_to_what_it_names() {
    let page = markdown(&module(
        "module m;\n\n/// See [`Thing::twice`], and [`Thing`].\npub fn f() -> Int { 1 }\n\n\
         /// A thing.\npub type Thing = { n: Int };\n\n\
         impl Thing {\n  /// Twice.\n  pub fn twice(self) -> Int { 2 }\n}\n",
    ));
    assert!(page.contains("See [`Thing::twice`](#twice), and [`Thing`](#thing)."), "{page}");
}

/// The reason the page is written twice. `std::core` heads four `impl` blocks
/// `List<A>`, and Astro numbers a repeated heading `-1`, `-2` -- so which
/// `get` a reference means is decided by where it sits on the finished page,
/// which is not known until the page is finished.
#[test]
fn a_reference_to_a_repeated_heading_carries_its_number() {
    let page = markdown(&module(
        "module m;\n\n/// A.\npub type A = { n: Int };\n\n\
         /// B.\npub type B = { n: Int };\n\n\
         impl A {\n  /// First.\n  pub fn get(self) -> Int { 1 }\n}\n\n\
         impl B {\n  /// Second, and see [`A::get`].\n  pub fn get(self) -> Int { 2 }\n}\n",
    ));
    assert!(page.contains("[`A::get`](#get)"), "{page}");
    assert!(page.find("#### get").unwrap() < page.find("Second").unwrap(), "{page}");
}

/// `exit_status` in `std::process::shell` is `fn` and not `pub fn`: there is
/// no heading, no anchor and nowhere honest to send the reader. It reads as
/// code, which is what the sentence around it meant anyway.
#[test]
fn a_reference_to_something_the_page_has_not_got_loses_its_brackets() {
    let page = markdown(&module(
        "module m;\n\n/// Behind this is [`helper`], and [`Elsewhere::thing`].\n\
         pub fn f() -> Int { 1 }\n\nfn helper() -> Int { 1 }\n",
    ));
    assert!(page.contains("Behind this is `helper`, and `Elsewhere::thing`."), "{page}");
    assert!(!page.contains("[`"), "nothing dangling should reach the page: {page}");
}

/// A bare name means the one nearest to hand: `[`slice`]` written inside
/// `impl String` is `String::slice`, not a free function somewhere else.
#[test]
fn a_bare_name_is_looked_for_in_its_own_impl_first() {
    let page = markdown(&module(
        "module m;\n\n/// A thing.\npub type Thing = { n: Int };\n\n\
         /// A free one.\npub fn size() -> Int { 0 }\n\n\
         impl Thing {\n  /// Its own, see [`size`].\n  pub fn size(self) -> Int { 1 }\n\
         }\n",
    ));
    // `## Methods` comes before `## Functions`, so the method's heading takes
    // `#size` and the free function's takes `#size-1`. Either way the
    // reference is inside the method's own block and means the method.
    assert!(page.contains("[`size`](#size)"), "{page}");
    assert!(page.find("#### size").unwrap() < page.find("### size").unwrap(), "{page}");
}

/// A case with nothing said about it gets no heading -- but it is printed in
/// the declaration under the type's own, which is somewhere true to point.
#[test]
fn a_reference_to_an_undocumented_case_goes_to_the_declaration() {
    let page = markdown(&module(
        "module m;\n\n/// A thing.\npub type Thing = | Here | Gone;\n\n\
         /// Answers [`Thing::Gone`].\npub fn f() -> Int { 1 }\n",
    ));
    assert!(page.contains("[`Thing::Gone`](#thing)"), "{page}");
}

/// A `[` in a code sample is code. The same rule the heading shift uses.
#[test]
fn a_reference_inside_a_fenced_block_is_left_alone() {
    let page = markdown(&module(
        "module m;\n\n/// Text.\n///\n/// ```\n/// let x = m[`k`];\n/// ```\n\
         pub fn f() -> Int { 1 }\n",
    ));
    assert!(page.contains("let x = m[`k`];"), "{page}");
}

// --- preview items ------------------------------------------------------------

/// A marked item says so on its entry, before its signature: a reader who
/// copies the signature has read the warning first. A method is marked on its
/// own entry; an unmarked neighbor carries nothing.
#[test]
fn a_preview_item_carries_the_badge_and_the_sentence() {
    let page = markdown(&module(
        "module m;\n\n/// Marked.\npub unstable fn race() -> Int { 1 }\n\n\
         /// Not marked.\npub fn settled() -> Int { 1 }\n\n\
         /// A thing.\npub type Thing = { n: Int };\n\n\
         impl Thing {\n  /// Marked.\n  pub unstable fn claim(self) -> Int { 1 }\n  \
         /// Not marked.\n  pub fn keep(self) -> Int { 1 }\n}\n",
    ));
    let badge = "<span class=\"khora-preview\">Preview</span> This item may change in a minor \
                 release: the compatibility promise does not cover it, and using it is reported \
                 by the `preview-api` lint.\n\n";
    let golden = format!("### race\n\n{badge}```khora\npub unstable fn race() -> Int\n```\n\nMarked.\n\n");
    assert!(page.contains(&golden), "{page}");
    let method = format!("#### claim\n\n{badge}```khora\npub unstable fn claim(self) -> Int\n```\n\nMarked.\n\n");
    assert!(page.contains(&method), "{page}");
    assert_eq!(page.matches("khora-preview").count(), 2, "only the marked two: {page}");
}

/// A preview type's methods are previews too (the lint reports a call to any
/// of them), so its methods' section says so as well as the type's entry.
#[test]
fn a_preview_types_methods_carry_the_badge() {
    let page = markdown(&module(
        "module m;\n\n/// Marked.\npub unstable type Held = { n: Int };\n\n\
         impl Held {\n  /// Its own.\n  pub fn n(self) -> Int { 1 }\n}\n\n\
         /// Not marked.\npub type Kept = { n: Int };\n\n\
         impl Kept {\n  /// Its own.\n  pub fn n(self) -> Int { 1 }\n}\n",
    ));
    assert_eq!(page.matches("khora-preview").count(), 2, "the type and its methods: {page}");
    let methods = page.find("## Methods").expect("a methods section");
    assert!(page[methods..].find("khora-preview") < page[methods..].find("### Kept"), "{page}");
}
