//! Programs with their own trait named like one of `std::core`'s.
//!
//! **What these guard: `std`'s impls judged against a trait they were not
//! written for.** `std::core` implements `Eq`, `Ord`, `Hash` and `Show` for
//! the builtin types, and those impls reach every file whatever it imports,
//! because a builtin has no import line to bring them. They arrived by the
//! trait's bare name, so a program's own `trait Show { fn show(self, prefix:
//! String) -> Int; }` had each of `std`'s twelve `impl Show for ..` checked
//! against it: twelve "`show` takes 2 parameter(s) in `Show`, but this impl
//! declares 1", at the end of a file whose own impl was correct.
//!
//! A `${..}` hole still means `std::core`'s `Show` in such a file: that is
//! what the interpolation is defined by, and the program's trait is another
//! trait that happens to share its name.

use std::path::{Path, PathBuf};

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

fn std_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std")
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the std directory should exist").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "kh") {
            out.push(path);
        }
    }
}

/// Every diagnostic in every one of the program's own files, compiled with
/// `std`, as `file: message`.
fn diagnostics(program: &[(&str, &str)]) -> Vec<String> {
    let mut paths = Vec::new();
    sources(&std_dir(), &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut files: Vec<SourceFile> = paths
        .iter()
        .map(|p| {
            let text = std::fs::read_to_string(p).expect("std should be readable");
            SourceFile::new(&db, p.clone(), text)
        })
        .collect();
    let mine: Vec<SourceFile> = program
        .iter()
        .map(|(name, text)| SourceFile::new(&db, PathBuf::from(name), text.to_string()))
        .collect();
    files.extend(mine.iter().copied());
    SourceRoot::new(&db, files);
    let mut out = Vec::new();
    for (file, (name, _)) in mine.iter().zip(program) {
        for e in khora_types::diagnostics(&db, *file).iter() {
            out.push(format!("{name}: {}", e.message));
        }
    }
    out
}

/// A program declaring its own `trait {name}` whose one method `{method}`
/// takes two more parameters than `std`'s, implementing it for a record,
/// calling it both ways, and printing the answers -- through
/// `Int::to_string` and `String` holes, which need no `Show`.
fn own_trait(name: &str, method: &str) -> String {
    format!(
        "module main;\nimport std::core::{{print}};\n\
         pub trait {name} {{ fn {method}(self, k: Int, j: Int) -> Int; }}\n\
         pub type P = {{ x: Int }};\n\
         impl {name} for P {{ fn {method}(self, k: Int, j: Int) -> Int {{ self.x + k + j }} }}\n\
         pub fn main() -> Int {{\n  let p: P = {{ x: 40 }};\n  \
         let a = Int::to_string(p.{method}(1, 1));\n  \
         let b = Int::to_string({name}::{method}(p, 0, 2));\n  \
         print(\"${{a}} ${{b}}\");\n  0\n}}\n"
    )
}

fn assert_clean(name: &str, method: &str) {
    let found = diagnostics(&[("main.kh", &own_trait(name, method))]);
    assert!(found.is_empty(), "own `trait {name}`: {found:#?}");
}

/// The reported shape: `std` has twelve `impl Show` on builtins.
#[test]
fn an_own_trait_named_show_checks() {
    assert_clean("Show", "show");
}

#[test]
fn an_own_trait_named_eq_checks() {
    assert_clean("Eq", "eq");
}

#[test]
fn an_own_trait_named_ord_checks() {
    assert_clean("Ord", "cmp");
}

#[test]
fn an_own_trait_named_hash_checks() {
    assert_clean("Hash", "hash");
}

/// **The program's `Show` is not `std`'s, so `std`'s impls do not answer
/// for it.** `std` implements its `Show` for `Int`; this program's `Show`
/// has no impl for `Int`, and calling it on one is refused -- rather than
/// resolving to `std`'s one-parameter `show` with three arguments.
#[test]
fn an_own_show_is_not_implemented_for_int_by_std() {
    let main = "module main;\nimport std::core::{print};\n\
                pub trait Show { fn show(self, k: Int, j: Int) -> Int; }\n\
                pub fn main() -> Int { let n: Int = 4; Show::show(n, 1, 2) }\n";
    let found = diagnostics(&[("main.kh", main)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("Int"), "{found:#?}");
}

/// **A program's own `Show` in one module, interpolation in another.** The
/// module that never names `Show` gets `std`'s, and the one that declares its
/// own is not judged against `std`'s impls.
#[test]
fn an_own_show_in_one_module_and_interpolation_in_another() {
    let shapes = "module shapes;\n\
                  pub trait Show { fn show(self, k: Int) -> Int; }\n\
                  pub type Sq = { pub side: Int };\n\
                  impl Show for Sq { fn show(self, k: Int) -> Int { self.side * k } }\n\
                  pub fn area(s: Sq) -> Int { s.show(s.side) }\n";
    let main = "module main;\nimport std::core::{print};\nimport shapes::{Sq, area};\n\
                pub fn main() -> Int { let s: Sq = { side: 3 }; print(\"${area(s)} ${1.5}\"); 0 }\n";
    let found = diagnostics(&[("shapes.kh", shapes), ("main.kh", main)]);
    assert!(found.is_empty(), "{found:#?}");
}

/// **A hole in a file whose `Show` is its own is refused, by name.** The hole
/// is a call to `Show::show`, and here that is the program's trait: its
/// `show(self, k: Int, j: Int)` would be called with one argument. Without
/// this the program's impl for `P` answered the hole. One error per hole,
/// saying which `Show` is in the way; a `String` hole still needs nothing.
#[test]
fn a_hole_in_a_file_with_its_own_show_is_refused_by_name() {
    let main = "module main;\nimport std::core::{print};\n\
                pub trait Show { fn show(self, k: Int, j: Int) -> Int; }\n\
                pub type P = { x: Int };\n\
                impl Show for P { fn show(self, k: Int, j: Int) -> Int { self.x + k + j } }\n\
                pub fn main() -> Int { let p: P = { x: 40 }; let s = \"s\"; \
                print(\"${s} ${p} ${1}\"); 0 }\n";
    let found = diagnostics(&[("main.kh", main)]);
    assert_eq!(found.len(), 2, "{found:#?}");
    // `P` has only this file's `Show`, whose `show` takes two more
    // parameters than the hole passes; `Int` has `std::core`'s as well.
    assert!(
        found[0].contains("a `${..}` hole shows `P` by calling `Show::show` as `show(self) -> String`")
            && found[0].contains("declares `show` otherwise"),
        "{found:#?}"
    );
    assert!(
        found[1].contains("a `${..}` hole shows `Int` through `std::core`'s `Show`")
            && found[1].contains("declares its own `Show`"),
        "{found:#?}"
    );
}

/// **`<` on a `String` is `std::core`'s `Ord`**, and in a file with its own
/// `Ord` it is refused by name rather than called through that trait.
#[test]
fn an_operator_in_a_file_with_its_own_ord_is_refused_by_name() {
    let main = "module main;\nimport std::core::{print};\n\
                pub trait Ord { fn cmp(self, k: Int, j: Int) -> Int; }\n\
                pub fn main() -> Int { if \"a\" < \"b\" { print(\"a\") }; 0 }\n";
    let found = diagnostics(&[("main.kh", main)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(
        found[0].contains("`<` compares `String` through `std::core`'s `Ord`")
            && found[0].contains("declares its own `Ord`"),
        "{found:#?}"
    );
}

/// **The refusal names the operator the reader wrote**, not `<` for every
/// ordering operator or `==` for `!=`: the range points at `a >= b`, and a
/// sentence about `<` there reads as a message about some other line.
#[test]
fn an_operator_refused_by_name_is_the_one_written() {
    let ord = "pub trait Ord { fn cmp(self, k: Int, j: Int) -> Int; }";
    let eq = "pub trait Eq { fn eq(self, k: Int, j: Int) -> Int; }";
    for (declaration, written, operands, ty) in [
        (ord, ">=", ("\"a\"", "\"b\""), "String"),
        (ord, "<=", ("\"a\"", "\"b\""), "String"),
        (eq, "!=", ("[1]", "[2]"), "List<Int>"),
    ] {
        let (left, right) = operands;
        let main = format!(
            "module main;\nimport std::core::{{print, List}};\n{declaration}\n\
             pub fn main() -> Int {{ if {left} {written} {right} {{ print(\"a\") }}; 0 }}\n"
        );
        let found = diagnostics(&[("main.kh", &main)]);
        assert_eq!(found.len(), 1, "{written}: {found:#?}");
        assert!(found[0].contains(&format!(": `{written}` compares `{ty}`")), "{found:#?}");
    }
}

/// **A library's `A: Show` is `std::core`'s `Show`**, and a caller's own
/// `Show` does not meet it. Without the check its impl did, and the build
/// called the caller's `show(self, k: Int)` with one argument: invalid LLVM.
#[test]
fn a_library_bound_is_not_met_by_a_namesake() {
    let lib = "module lib;\nimport std::core::{Show};\n\
               pub fn label<A: Show>(x: A) -> String { \"<${x}>\" }\n";
    let main = "module main;\nimport std::core::{print};\nimport lib::{label};\n\
                pub trait Show { fn show(self, k: Int) -> Int; }\n\
                pub type P = { x: Int };\n\
                impl Show for P { fn show(self, k: Int) -> Int { self.x + k } }\n\
                pub fn main() -> Int { let p: P = { x: 1 }; print(label(p)); 0 }\n";
    let found = diagnostics(&[("lib.kh", lib), ("main.kh", main)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(
        found[0].contains("`label` requires `P` to implement `std::core`'s `Show`")
            && found[0].contains("from `main`"),
        "{found:#?}"
    );
}

/// The same for `std`'s own bounds: a `Map` key is hashed by `std::core`'s
/// `Hash`, not by a namesake the program implemented for the key.
#[test]
fn a_map_key_is_not_hashed_by_a_namesake() {
    let main = "module main;\nimport std::core::{print, Map, Eq};\n\
                pub trait Hash { fn hash(self, k: Int, j: Int) -> Int; }\n\
                derive(Eq)\npub type P = { x: Int };\n\
                impl Hash for P { fn hash(self, k: Int, j: Int) -> Int { self.x + k + j } }\n\
                pub fn main() -> Int { let m: Map<P, Int> = Map::new(); \
                Map::insert(m, { x: 1 }, 7); 0 }\n";
    let found = diagnostics(&[("main.kh", main)]);
    assert!(!found.is_empty(), "{found:#?}");
    for error in &found {
        assert!(error.contains("to implement `std::core`'s `Hash`"), "{found:#?}");
    }
}

/// A control: a bound written against the file's own trait is met by that
/// trait's impls, as it always was.
#[test]
fn a_bound_on_the_file_s_own_trait_is_met_by_its_impls() {
    let main = "module main;\nimport std::core::{print, Int};\n\
                pub trait Show { fn show(self, k: Int) -> Int; }\n\
                pub type P = { x: Int };\n\
                impl Show for P { fn show(self, k: Int) -> Int { self.x + k } }\n\
                fn twice<A: Show>(x: A) -> Int { x.show(1) + x.show(1) }\n\
                pub fn main() -> Int { let p: P = { x: 1 }; print(Int::to_string(twice(p))); 0 }\n";
    let found = diagnostics(&[("main.kh", main)]);
    assert!(found.is_empty(), "{found:#?}");
}

/// **A type is judged by its own fields, not by a namesake's.** `main`
/// imports `b::Cell`, which has no `mut` field, and reaches `a::Cell`, which
/// has one, through a function it calls. Both bodies sat under the bare name
/// `Cell`, and handing a `b::Cell` to a fiber was refused: "`Cell` can be
/// written, and two fibers writing one value is a race".
#[test]
fn a_namesake_type_s_mut_field_does_not_refuse_a_send() {
    let a = "module a;\npub type Cell = { mut n: Int };\n\
             pub fn make_a() -> Cell { { n: 1 } }\npub fn read_a(c: Cell) -> Int { c.n }\n";
    let b = "module b;\npub type Cell = { pub n: Int };\n";
    let main = "module main;\nimport std::core::{print, Fiber, Int};\n\
                import a::{make_a, read_a};\nimport b::{Cell};\n\
                pub fn main() -> Int { let c: Cell = { n: 41 }; \
                let f = Fiber::spawn(fn () => c.n + 1); let got = Fiber::join(f); \
                print(Int::to_string(got + read_a(make_a()))); 0 }\n";
    let found = diagnostics(&[("a.kh", a), ("b.kh", b), ("main.kh", main)]);
    assert!(found.is_empty(), "{found:#?}");
}

/// The control: the namesake with the `mut` field is still refused.
#[test]
fn the_namesake_with_the_mut_field_is_still_refused() {
    let a = "module a;\npub type Cell = { pub mut n: Int };\n";
    let b = "module b;\npub type Cell = { pub n: Int };\npub fn make_b() -> Cell { { n: 1 } }\n";
    let main = "module main;\nimport std::core::{Fiber};\n\
                import a::{Cell};\nimport b::{make_b};\n\
                pub fn main() -> Int { let c: Cell = { n: 41 }; \
                let f = Fiber::spawn(fn () => c.n + 1); Fiber::join(f) + make_b().n }\n";
    let found = diagnostics(&[("a.kh", a), ("b.kh", b), ("main.kh", main)]);
    assert!(found.iter().any(|m| m.contains("two fibers writing one value is a race")), "{found:#?}");
}

/// **A module's own trait of `std`'s shape answers for its own type.** The
/// operator, the hole and `std`'s bound call the trait by its name, and here
/// that is the module's, which is the only one implemented for `P`: what
/// runs is the module's method, as it is with no `std` compiled. Refusing
/// it said the call went "through `std::core`'s `Eq`", which `P` does not
/// implement.
#[test]
fn an_own_std_shaped_trait_answers_for_its_own_type() {
    for main in [
        "module main;\nimport std::core::{print, Bool};\n\
         pub trait Eq { fn eq(self, other: Self) -> Bool; }\n\
         pub type P = { x: Int };\n\
         impl Eq for P { fn eq(self, other: P) -> Bool { self.x == other.x } }\n\
         pub fn main() -> Int { let p: P = { x: 1 }; let q: P = { x: 1 }; \
         print(if p == q { \"eq\" } else { \"ne\" }); 0 }\n",
        "module main;\nimport std::core::{print, String};\n\
         pub trait Show { fn show(self) -> String; }\n\
         pub type P = { x: Int };\n\
         impl Show for P { fn show(self) -> String { \"P!\" } }\n\
         pub fn main() -> Int { let p: P = { x: 1 }; print(\"${p}\"); 0 }\n",
        "module main;\nimport std::core::{print, Ordering, Int};\n\
         pub trait Ord { fn cmp(self, other: Self) -> Ordering; }\n\
         pub type P = { x: Int };\n\
         impl Ord for P { fn cmp(self, other: P) -> Ordering { Int::cmp(self.x, other.x) } }\n\
         pub fn main() -> Int { let p: P = { x: 1 }; let q: P = { x: 2 }; \
         print(if p < q { \"lt\" } else { \"ge\" }); \
         print(if p >= q { \"ge\" } else { \"lt\" }); 0 }\n",
        "module main;\nimport std::core::{print, String};\nimport lib::{label};\n\
         pub trait Show { fn show(self) -> String; }\n\
         pub type P = { x: Int };\n\
         impl Show for P { fn show(self) -> String { \"P!\" } }\n\
         pub fn main() -> Int { let p: P = { x: 1 }; print(label(p)); 0 }\n",
    ] {
        let lib = "module lib;\nimport std::core::{Show};\n\
                   pub fn label<A: Show>(x: A) -> String { \"<${x}>\" }\n";
        let found = diagnostics(&[("lib.kh", lib), ("main.kh", main)]);
        assert!(found.is_empty(), "{main}\n{found:#?}");
    }
}

/// **Still refused where `std::core`'s trait answers too.** `Int` has
/// `std`'s `Show`, so `${1}` in a module whose `Show` is its own (even of
/// `std`'s shape) means one of two traits, and nothing says which.
#[test]
fn a_hole_over_a_type_std_shows_is_refused_beside_an_own_std_shaped_show() {
    let main = "module main;\nimport std::core::{print, String};\n\
                pub trait Show { fn show(self) -> String; }\n\
                pub fn main() -> Int { print(\"n=${1}\"); 0 }\n";
    let found = diagnostics(&[("main.kh", main)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("a `${..}` hole shows `Int` through `std::core`'s `Show`"), "{found:#?}");
}
