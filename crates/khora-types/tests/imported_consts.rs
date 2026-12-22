//! A constant used from another module.
//!
//! **`pub const LIMIT: Int = 7;` could not be named outside its own file**:
//! "nothing worked out its type", about a constant with its type written on
//! it. A file learns what another declares from its syntax, and nothing read
//! a constant's annotation from there.

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

/// Diagnostics, each as its message and the source it underlines.
type Said = Vec<(String, String)>;

/// Every diagnostic for `lib` and for `main`, as `(message, the source it
/// underlines)`.
fn said(lib: &str, main: &str) -> (Said, Said) {
    let db = KhoraDatabase::new();
    let (lib, main) = (format!("module lib;\n{lib}\n"), format!("module main;\n{main}\n"));
    let files = [
        SourceFile::new(&db, "lib.kh".into(), lib.clone()),
        SourceFile::new(&db, "main.kh".into(), main.clone()),
    ];
    SourceRoot::new(&db, files.to_vec());
    let of = |file, text: &str| {
        khora_types::diagnostics(&db, file)
            .iter()
            .map(|e| (e.message.clone(), text[std::ops::Range::<usize>::from(e.range)].to_string()))
            .collect()
    };
    (of(files[0], &lib), of(files[1], &main))
}

fn assert_clean(lib: &str, main: &str) {
    let found = said(lib, main);
    assert!(found.0.is_empty() && found.1.is_empty(), "{found:#?}\n{lib}\n{main}");
}

#[test]
fn an_annotated_constant_has_its_type_in_another_module() {
    assert_clean("pub const LIMIT: Int = 7;", "import lib::{LIMIT};\nfn f() -> Int { LIMIT + 1 }");
    let (_, found) =
        said("pub const LIMIT: Int = 7;", "import lib::{LIMIT};\nfn f() -> String { LIMIT }");
    assert_eq!(found.len(), 1, "and it is that type: {found:#?}");
    assert!(found[0].0.contains("`Int`"), "{found:#?}");
}

#[test]
fn an_alias_names_the_same_constant() {
    assert_clean(
        "pub const LIMIT: Int = 7;",
        "import lib::{LIMIT as MOST};\nconst TWICE = MOST * 2;\nfn f() -> Int { TWICE }",
    );
}

/// What the initializer names is the declaring file's: private to it, and
/// not imported here.
#[test]
fn a_constant_may_use_what_the_importer_cannot_name() {
    assert_clean(
        "const BASE: Int = 3;\nfn hidden(n: Int) -> Int { n }\n\
         pub const LIMIT: Int = BASE + hidden(4);",
        "import lib::{LIMIT};\nfn f() -> Int { LIMIT }",
    );
}

/// **Inside a closure, `CONFIG.port` was a capability called `CONFIG`.** A
/// receiver no nearer thing answers to is read as one, and an imported
/// constant was not counted among the nearer things.
#[test]
fn a_field_of_a_constant_is_read_inside_a_closure() {
    assert_clean(
        "pub type Config = { pub port: Int };\npub const CONFIG: Config = { port: 80 };",
        "import lib::{Config, CONFIG};\nfn f() -> Int { let g = fn () => CONFIG.port; g() }",
    );
}

/// Without a type on it there is still nothing to go by, and the message is
/// the line to write.
#[test]
fn a_constant_with_no_annotation_says_to_write_one() {
    let (lib, main) = said("pub const LIMIT = 7;", "import lib::{LIMIT};\nfn f() -> Int { LIMIT }");
    assert!(lib.is_empty(), "{lib:#?}");
    assert_eq!(main.len(), 1, "{main:#?}");
    assert_eq!(main[0].1, "LIMIT");
    assert!(main[0].0.contains("`pub const LIMIT: TheType = ..`"), "{main:#?}");
}

/// **A constant may be right in its own file and not outside it**: named in a
/// function that raises what its value does, and in no function at all from
/// another module. The declaration is left alone and the mention is refused.
#[test]
fn a_constant_whose_value_raises_is_refused_at_the_mention_outside() {
    let lib = "pub type Bad = | Boom;\nfn risky() -> Int raises Bad { raise Bad::Boom }\n\
               pub const LIMIT: Int = risky()!;\npub fn here() -> Int raises Bad { LIMIT }";
    assert_clean(lib, "import lib::{here};\nfn f() -> Int { 0 }");
    let (declared, mentioned) = said(lib, "import lib::{LIMIT};\nfn f() -> Int { LIMIT }");
    assert!(declared.is_empty(), "{declared:#?}");
    assert_eq!(mentioned.len(), 1, "{mentioned:#?}");
    assert_eq!(mentioned[0].1, "LIMIT");
    assert!(mentioned[0].0.contains("cannot be used outside `lib`"), "{mentioned:#?}");
}

/// A mistake the declaration reports is not reported again by each user.
#[test]
fn a_constant_that_is_wrong_where_it_is_declared_is_one_error() {
    for lib in ["pub const LIMIT: Int = \"s\";", "pub const LIMIT: Nope = 7;", "pub const LIMIT: Int = nope;"]
    {
        let (declared, mentioned) = said(lib, "import lib::{LIMIT};\nfn f() -> Int { LIMIT; 0 }");
        assert_eq!(declared.len(), 1, "{lib}: {declared:#?}");
        assert!(mentioned.is_empty(), "{lib}: {mentioned:#?}");
    }
}

/// A bodiless function a constant calls has nothing behind it, and only the
/// build said so once the mention was in another file.
#[test]
fn a_constant_that_calls_a_function_with_no_body_is_refused() {
    let (declared, _) = said(
        "fn missing() -> Int;\npub const LIMIT: Int = missing();",
        "import lib::{LIMIT};\nfn f() -> Int { LIMIT }",
    );
    assert_eq!(declared.len(), 1, "{declared:#?}");
    assert!(declared[0].0.contains("`missing` has no body"), "{declared:#?}");
}

/// `assert` is a `test` block's, and only the build said so of a constant
/// named from another module.
#[test]
fn a_constant_that_asserts_is_refused() {
    let (declared, _) = said(
        "fn assert(condition: Bool);\npub const LIMIT: Int = { assert(true); 7 };",
        "import lib::{LIMIT};\nfn f() -> Int { LIMIT }",
    );
    assert_eq!(declared.len(), 1, "{declared:#?}");
    assert!(declared[0].0.contains("only allowed inside a `test` block"), "{declared:#?}");
}
