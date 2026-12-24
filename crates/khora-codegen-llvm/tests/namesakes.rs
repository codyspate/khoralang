#![cfg(feature = "llvm")]

//! A program's function named like a C function `std` declares.
//!
//! **What these guard: `fn bind()` in a program breaking `std`'s call to C's
//! `bind`.** `std::net::socket` declares `extern fn bind`, `listen`, `close`
//! and others, and its bodies are compiled into every program. The backend
//! declared each of those calls from the C signature and then took the result
//! apart by whichever signature a program-wide, bare-name map found first.
//! A namesake that can raise crashed the compiler ("expected the StructValue
//! variant"); one returning `()` where C returns `I32` was refused with a
//! message about a body the program did not write.
//!
//! **"First" is path order.** `khora build` sorts every file it compiles --
//! the program's, its dependencies', `std`'s -- by canonical path, and the map
//! keeps the first declaration of each bare name. So which namesake won
//! depended on where things sat on disk: a package whose path sorts before
//! `std`'s found its own function first, one whose path sorts after found
//! `std`'s extern first and built, and a dependency in the package's own
//! `dep/` directory sorted before the program's `src/` and won over the
//! program's `extern fn`. An import does not put a name in play: an imported
//! function is stored under the name it is imported as.
//!
//! The program's own calls were always right: they resolve to its
//! module-qualified function. So what decides these is the namesake's
//! signature, not how the program calls it -- directly, as a fiber body, as a
//! value or from a second module are here so that each stays compiled
//! against the program's function and not the C one.
//!
//! **Each test gives its files in the order that loses**: the namesake before
//! the C declaration. A fixture that appended the program after `std` would
//! find `std`'s declaration first and pass with the defect present.

use crate::harness;

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

/// The program's files, in the order given, and then every `.kh` file of `std`.
fn sources(db: &KhoraDatabase, dir: &std::path::Path, program: &[(&str, &str)]) -> Vec<SourceFile> {
    let mut out: Vec<SourceFile> = program
        .iter()
        .map(|(file, text)| SourceFile::new(db, dir.join(file), text.to_string()))
        .collect();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std");
    let mut stack = vec![root];
    while let Some(here) = stack.pop() {
        for entry in std::fs::read_dir(&here).expect("a readable std") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "kh")
                && khora_db::selected_for_target(&path, khora_db::host_target())
            {
                let text = std::fs::read_to_string(&path).expect("readable");
                out.push(SourceFile::new(db, path, text));
            }
        }
    }
    out
}

fn build(name: &str, program: &[(&str, &str)]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);
    let db = KhoraDatabase::new();
    let root = SourceRoot::new(&db, sources(&db, &dir, program));
    // `catch_unwind` because the defect is a panic inside the backend: the
    // test should say which program crashed it rather than die with the
    // backend's own message alone.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        khora_codegen_llvm::compile(&db, root, &exe)
    }));
    match outcome {
        Ok(Ok(())) => exe,
        Ok(Err(errors)) => {
            let messages: Vec<String> = errors.into_iter().map(|e| e.message).collect();
            panic!("compiling `{name}` failed:\n  {}", messages.join("\n  "));
        }
        Err(_) => panic!("compiling `{name}` crashed the compiler"),
    }
}

/// Runs `exe` on `backend` under a 30 s watchdog, and hands back its stdout.
fn run(exe: &PathBuf, backend: &str) -> String {
    let mut child = Command::new(exe)
        .env("KHORA_FIBERS", backend)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the program should run");
    let started = Instant::now();
    while child.try_wait().expect("waiting").is_none() {
        if started.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            panic!("`{backend}`: {} did not finish in 30 s", exe.display());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = child.wait().expect("reaping");
    let (mut stdout, mut stderr) = (String::new(), String::new());
    let _ = child.stdout.take().expect("stdout").read_to_string(&mut stdout);
    let _ = child.stderr.take().expect("stderr").read_to_string(&mut stderr);
    assert_eq!(status.code(), Some(0), "`{backend}` exited badly: {stderr}");
    stdout.replace("\r\n", "\n")
}

/// Builds `program` and checks its output on both fiber backends.
fn check(name: &str, program: &[(&str, &str)], expected: &str) {
    let exe = build(name, program);
    for backend in ["threads", "scheduler"] {
        assert_eq!(run(&exe, backend), expected, "`{backend}`");
    }
}

/// A fallible `bind`, called directly. This crashed the compiler.
#[test]
fn a_fallible_function_named_bind_is_called_as_itself() {
    check(
        "namesake_bind_direct",
        &[(
            "main.kh",
            r#"module main;
import std::core::{print};
type Oops = | Bad;
fn bind() -> Int raises Oops { raise Oops::Bad }
pub fn main() -> Int {
  let n = bind()! catch { Oops::Bad => 3 };
  print("${n}");
  0
}
"#,
        )],
        "3\n",
    );
}

/// The program the defect was found in: a fallible `bind` as a fiber's body,
/// canceled before it is waited for.
#[test]
fn a_fallible_function_named_bind_can_be_a_fiber_body() {
    check(
        "namesake_bind_fiber",
        &[(
            "main.kh",
            r#"module main;
import std::core::{Fiber, print};
type Oops = | Bad;
fn bind() -> Int raises Oops { raise Oops::Bad }
pub fn main() -> Int {
  let server = Fiber::spawn(fn () => bind()!);
  Fiber::cancel(server);
  print("done");
  0
}
"#,
        )],
        "done\n",
    );
}

/// A `bind` returning `()`, where C's returns `I32`. This was refused with
/// "this body does not produce the `I32` its signature promises", about a
/// body that promises nothing of the kind.
#[test]
fn a_function_named_bind_may_return_unit() {
    check(
        "namesake_bind_unit",
        &[(
            "main.kh",
            r#"module main;
import std::core::{print};
fn bind() -> () { print("bound") }
pub fn main() -> Int {
  bind();
  0
}
"#,
        )],
        "bound\n",
    );
}

/// **`std`'s `listen_on` calls C's `bind` and `listen` while the program has a
/// `listen` of its own**, and both answer: the socket opens, and the
/// program's `listen` raises its own error. Port 0 lets the system choose, so
/// nothing else on the machine can make this fail.
#[test]
fn std_listens_while_the_program_has_its_own_listen() {
    check(
        "namesake_listen_beside_std",
        &[(
            "main.kh",
            r#"module main;
import std::core::{print};
import std::net::socket::{start, listen_on, shut, invalid_handle};
import std::net::{Net};
type Oops = | Bad;
fn listen() -> Int raises Oops { raise Oops::Bad }
pub fn main() -> Int { with { net: Net::real() } {
  if start() {
    let server = (listen_on("0.0.0.0", 0)! catch { _ => -1 });
    if server == invalid_handle() { print("could not listen") } else {
      print("listening");
      shut(server);
    }
  } else { print("no sockets") }
  let mine = listen()! catch { Oops::Bad => 5 };
  print("${mine}");
  0
} }
"#,
        )],
        "listening\n5\n",
    );
}

/// A fallible `bind` exported from a second module, and reached from `main`
/// directly, through a closure, as a function value and as a fiber body.
/// Every path calls the program's function.
#[test]
fn a_bind_from_another_module_is_called_as_itself_on_every_path() {
    check(
        "namesake_bind_module",
        &[
            (
                "main.kh",
                r#"module main;
import std::core::{Fiber, print};
import main::net::{bind, Oops};
pub fn main() -> Int {
  let direct = bind(1)! catch { Oops::Bad(n) => n };
  let through = fn () => bind(2)!;
  let closed = through()! catch { Oops::Bad(n) => n };
  let value = bind;
  let named = value(3)! catch { Oops::Bad(n) => n };
  let child = Fiber::spawn(fn () => bind(4)!);
  let joined = Fiber::join(child)! catch { Oops::Bad(n) => n };
  print("${direct} ${closed} ${named} ${joined}");
  0
}
"#,
            ),
            (
                "net.kh",
                r#"module main::net;
/// What `bind` raises.
pub type Oops = | Bad(n: Int);
/// Raises its argument back.
pub fn bind(n: Int) -> Int raises Oops { raise Oops::Bad(n) }
"#,
            ),
        ],
        "1 2 3 4\n",
    );
}

/// **The program's own `extern fn` beside its own Khora function of the same
/// name**, in two modules of one package. The C declaration is in the file
/// read second, so the Khora `abs` was found first and the C call was
/// refused with "this call can leave the function", pointing at the Khora
/// function's `raises`. `khora check` accepts this program, and is right
/// to: the rule for C symbols compares `extern fn` declarations with each
/// other, and a Khora function is not one. `abs` because it is ISO C, so
/// every platform's C library has it.
#[test]
fn a_program_extern_and_a_program_function_of_one_name_are_both_called() {
    check(
        "namesake_own_extern",
        &[
            (
                "main.kh",
                r#"module main;
import std::core::{print};
import main::util::{distance};
import std::foreign::{Foreign};
type Oops = | Bad;
fn abs() -> Int raises Oops { raise Oops::Bad }
pub fn main() -> Int { with { foreign: Foreign::real() } {
  let mine = abs()! catch { Oops::Bad => 9 };
  print("${mine} ${distance(0 - 4)}");
  0
} }
"#,
            ),
            (
                "util.kh",
                r#"module main::util;
import std::foreign::{Foreign};
extern fn abs(n: I32) -> I32;
/// How far `n` is from zero, from C.
pub fn distance(n: Int) -> Int with { foreign: Foreign } { I32::to_int(abs(I32::of(n))) }
"#,
            ),
        ],
        "9 4\n",
    );
}

/// **A canceled `clock.sleep` stops the fiber while the program has a
/// `khora_sleep` of its own.** The one shape here that compiled before the
/// fix and answered wrong. Whether a runtime call gave up on a cancel is
/// checked only after a call to a C function, and the program's
/// `khora_sleep` -- same parameters, same result, but a Khora function --
/// made std's call to the runtime's look like one that was not, so the
/// sleep came back early and the statement after it ran.
#[test]
fn a_canceled_sleep_stops_while_the_program_has_its_own_khora_sleep() {
    check(
        "namesake_khora_sleep",
        &[(
            "main.kh",
            r#"module main;
import std::core::{print, Fiber, Channel};
import std::clock::{Clock};

fn khora_sleep(millis: Int) -> () { print("mine ${millis}") }

fn napper(ready: Channel<Int>) -> () with { clock: Clock } {
  Channel::send(ready, 1);
  clock.sleep(8000);
  print("statement after the sleep ran");
}

pub fn main() -> Int {
  khora_sleep(1);
  with { clock: Clock::real() } {
    let ready: Channel<Int> = Channel::bounded(1);
    let f = Fiber::spawn(fn () => napper(ready));
    let _ = Channel::receive(ready);
    clock.sleep(100);
    Fiber::cancel(f);
    Fiber::wait(f);
    print("canceled: ${Fiber::canceled(f)}");
    0
  }
}
"#,
        )],
        "mine 1\ncanceled: true\n",
    );
}

/// **A C function used as a value, in a closure and as a fiber body, beside a
/// fallible Khora function of the same name read first.** A C function taken
/// as a value is wrapped in a forwarder whose one call is an ordinary call
/// site, so each of the three shapes reaches the same lookup a direct call
/// does, and each crashed the compiler.
#[test]
fn a_c_function_as_a_value_is_called_as_itself() {
    check(
        "namesake_extern_as_value",
        &[
            (
                "a_mine.kh",
                r#"module main::a_mine;
/// Raised.
pub type Oops = | Bad;
/// Fallible, named like C.
pub fn labs(n: Int) -> Int raises Oops { raise Oops::Bad }
"#,
            ),
            (
                "z_c.kh",
                r#"module main::z_c;
/// C labs.
pub extern fn labs(n: Int) -> Int;
"#,
            ),
            (
                "main.kh",
                r#"module main;
import std::core::{print, Fiber};
import main::a_mine::{Oops, labs as mine};
import main::z_c::{labs};
import std::foreign::{Foreign};
pub fn main() -> Int { with { foreign: Foreign::real() } {
  let f = labs;
  let g = fn (n: Int) => labs(n);
  let child = Fiber::spawn(fn () => labs(0 - 9));
  let j = Fiber::join(child);
  let m = mine(1)! catch { Oops::Bad => 7 };
  print("${f(0 - 4)} ${g(0 - 5)} ${j} ${m}");
  0
} }
"#,
            ),
        ],
        "4 5 9 7\n",
    );
}

/// **A dependency's fallible `abs` beside the program's own `extern fn
/// abs`.** Through the real `khora build`, because the order that matters is
/// the one it chooses: it sorts every file by path, and a dependency in the
/// package's `dep/` directory sorts before the package's `src/`, so the
/// dependency's Khora `abs` was found before the program's C one. That the
/// program imports it as `dabs` does not matter: an import is stored under the
/// name it is imported as.
#[test]
fn a_dependency_function_named_like_the_program_extern_is_called_as_itself() {
    let khora = harness::khora();
    harness::ensure_runtime();
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("namesake_dependency");
    let _ = std::fs::remove_dir_all(&root);
    let files = [
        ("khora.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"0.5.0\"\n\n[dependencies]\ndep = { path = \"dep\" }\n"),
        (
            "src/main.kh",
            r#"module app::main;
import std::core::{print};
import std::foreign::{Foreign};
import dep::{Oops, abs as dabs};
extern fn abs(n: I32) -> I32;
pub fn main() -> Int {
  let n = dabs()! catch { Oops::Bad => 7 };
  print("${n} ${with { foreign: Foreign::real() } { I32::to_int(abs(I32::of(0 - 4))) }}");
  0
}
"#,
        ),
        ("dep/khora.toml", "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n"),
        (
            "dep/src/lib.kh",
            r#"module dep;
/// Raised.
pub type Oops = | Bad;
/// Named like C's `abs`.
pub fn abs() -> Int raises Oops { raise Oops::Bad }
"#,
        ),
    ];
    for (relative, text) in files {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a fixture directory");
        std::fs::write(&path, text).expect("a fixture");
    }
    let built = Command::new(&khora).arg("build").arg(&root).output().expect("`khora` runs");
    assert!(
        built.status.success(),
        "`khora build` failed:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let exe = root.join("build").join(if cfg!(windows) { "app.exe" } else { "app" });
    for backend in ["threads", "scheduler"] {
        assert_eq!(run(&exe, backend), "7 4\n", "`{backend}`");
    }
}

/// **A program's own `assert`, called outside a test, is the program's.**
/// `khora check` refused it as the test builtin by its name, while code
/// generation -- which lets a function somebody wrote win over one it
/// implements -- compiles the call. Built through `compile`, which checks
/// first, so this goes red if either half refuses it. The second module
/// holds an `assert_that` reached by import, and the first an `assert`.
#[test]
fn a_programs_own_assert_and_assert_that_run_outside_a_test() {
    check(
        "namesake_assert",
        &[
            (
                "main.kh",
                r#"module main;
import std::core::{print};
import main::checks::{assert_that};
type Oops = | Bad;
fn assert(b: Bool) -> Int raises Oops {
  if b { 1 } else { raise Oops::Bad }
}
pub fn main() -> Int {
  let held = assert(true)! catch { Oops::Bad => 0 };
  let broke = assert(false)! catch { Oops::Bad => 2 };
  print("${held} ${broke} ${assert_that(false, "why")}");
  0
}
"#,
            ),
            (
                "checks.kh",
                r#"module main::checks;
/// `why` when `b` is false.
pub fn assert_that(b: Bool, why: String) -> String {
  if b { "held" } else { why }
}
"#,
            ),
        ],
        "1 2 why\n",
    );
}

/// The builtin `assert` outside a test is still refused by a build, as it is
/// by `check`.
#[test]
fn the_builtin_assert_outside_a_test_is_refused_by_a_build() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("namesake_builtin_assert");
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let db = KhoraDatabase::new();
    let program = "module main;\nimport std::core::{assert, assert_that};\n\
                   pub fn main() -> Int {\n  assert(1 == 1);\n  assert_that(true, \"x\");\n  0\n}\n";
    let root = SourceRoot::new(&db, sources(&db, &dir, &[("main.kh", program)]));
    let errors = khora_codegen_llvm::compile(&db, root, &dir.join("program"))
        .expect_err("the builtin outside a test should be refused");
    let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
    for name in ["assert", "assert_that"] {
        let refusal = format!("`{name}` is only allowed inside a `test` block");
        assert!(messages.iter().any(|m| m.contains(&refusal)), "{name}: {messages:?}");
    }
}

/// **A module's own trait of `std`'s shape answers for the module's own
/// type, on both fiber backends.** `==`, `<`, `>=` and a `${..}` hole call
/// `Eq::eq`, `Ord::cmp` and `Show::show` by those names; here those are the
/// module's traits and the only ones `P` implements, so the module's methods
/// run -- as they do with no `std` compiled. `Int::cmp` still reaches
/// `std`'s `impl Ord for Int`: it names the type, not the trait.
#[test]
fn an_own_std_shaped_trait_answers_for_the_module_s_type() {
    let main = "module main;
import std::core::{print, Bool, String, Ordering, Int};
pub trait Eq { fn eq(self, other: Self) -> Bool; }
pub trait Ord { fn cmp(self, other: Self) -> Ordering; }
pub trait Show { fn show(self) -> String; }
pub type P = { x: Int };
impl Eq for P { fn eq(self, other: P) -> Bool { self.x == other.x } }
impl Ord for P { fn cmp(self, other: P) -> Ordering { Int::cmp(self.x, other.x) } }
impl Show for P { fn show(self) -> String { \"P!\" } }
pub fn main() -> Int {
  let p: P = { x: 1 };
  let q: P = { x: 2 };
  print(if p == q { \"eq\" } else { \"ne\" });
  print(if p < q { \"lt\" } else { \"ge\" });
  print(if p >= q { \"ge\" } else { \"lt\" });
  print(\"${p}\");
  0
}
";
    check("own_std_shaped_traits", &[("main.kh", main)], "ne\nlt\nlt\nP!\n");
}

/// `zz`'s `Pair<V, K>`, with the parameters the other way round from the
/// namesakes beside it.
const ZZ_PAIR: &str = "module zz;
pub type Pair<V, K> = { pub first: K, pub second: V };
pub fn mk<V, K>(k: K, v: V) -> Pair<V, K> { { first: k, second: v } }
";

/// **An aliased generic type reads its fields at its own parameters, not a
/// namesake's.** `import zz::{Pair as ZPair}` beside `import aa::{Pair}`: a
/// `zz::Pair` value carries its declared name, `Pair`, and its fields were
/// substituted by `aa`'s `Pair<K, V>`. `ZPair<String, Int>`'s `first`
/// checked as a `String` and was an `Int`: the binary crashed.
#[test]
fn an_aliased_generic_type_reads_its_own_fields_beside_a_namesake() {
    let aa = "module aa;\npub type Pair<K, V> = { pub first: K, pub second: V };\n";
    let main = "module main;
import std::core::{print, Int, String, Float};
import aa::{Pair};
import zz::{Pair as ZPair, mk};
pub fn main() -> Int {
  let z: ZPair<String, Int> = mk(5, \"five\");
  let k: Int = z.first;
  let v: String = z.second;
  let w: ZPair<String, Int> = { first: 6, second: \"six\" };
  let a: Pair<Int, Float> = { first: 1, second: 0.5 };
  print(\"${k} ${v} ${w.first} ${w.second} ${a.first} ${a.second}\");
  0
}
";
    check(
        "aliased_generic_beside_namesake",
        &[("aa.kh", aa), ("zz.kh", ZZ_PAIR), ("main.kh", main)],
        "5 five 6 six 1 0.5\n",
    );
}

/// The same with `std::core`'s `Pair<K, V>` as the namesake: the correct
/// program was refused, its field types read swapped.
#[test]
fn an_aliased_generic_type_reads_its_own_fields_beside_std_s_pair() {
    let main = "module main;
import std::core::{print, Int, Pair};
import zz::{Pair as ZPair, mk};
pub fn main() -> Int {
  let z: ZPair<String, Int> = mk(5, \"five\");
  let k: Int = z.first;
  let v: String = z.second;
  print(\"${k} ${v}\");
  0
}
";
    check("aliased_generic_beside_std_pair", &[("zz.kh", ZZ_PAIR), ("main.kh", main)], "5 five\n");
}

/// The trait every `Entry` below implements, with a default method, and two
/// generic functions bounded by it.
const DESCRIBE: &str = "module ns::shared;
pub trait Describe {
  fn describe(self) -> String;
  fn twice(self) -> String { \"default twice\" }
}
pub fn show_all<T: Describe>(x: T) -> String { \"<${x.describe()}|${x.twice()}>\" }
pub fn depth<A: Describe>(n: Int, x: A) -> String {
  if n == 0 { x.describe() } else { depth(n - 1, x) }
}
";

/// Module `ns::{module}` with its own `Entry` over a `{ty}`, an
/// `impl Describe` and an inherent `tag`.
fn entry_module(module: &str, ty: &str) -> String {
    format!(
        "module ns::{module};
import ns::shared::{{Describe}};
pub type Entry = {{ v: {ty} }};
impl Describe for Entry {{
  fn describe(self) -> String {{ \"{module}::Entry(${{self.v}})\" }}
}}
impl Entry {{
  pub fn tag(self) -> String {{ \"{module}-tag\" }}
}}
pub fn make(x: {ty}) -> Entry {{ {{ v: x }} }}
"
    )
}

/// **Each of four types named `Entry` runs its own methods.** Three
/// imported under aliases and one of `main`'s own: through a bound, a
/// method, a recursive generic, an inherent method and the type's name. The
/// checker refused every use of the imported three -- which of them varied
/// from run to run -- and the build has to call each type's body, not the
/// first `Describe#Entry::describe` or `#Entry::tag` it finds.
#[test]
fn four_types_named_entry_each_run_their_own_methods() {
    let a = entry_module("a", "Int");
    let b = entry_module("b", "String");
    let c = entry_module("c", "Bool");
    let main = "module ns::main;
import std::core::{print};
import ns::shared::{Describe, show_all, depth};
import ns::a::{Entry as AEntry, make as make_a};
import ns::b::{Entry as BEntry, make as make_b};
import ns::c::{Entry as CEntry, make as make_c};
pub type Entry = { e: Bool };
impl Describe for Entry {
  fn describe(self) -> String { \"main::Entry(${self.e})\" }
  fn twice(self) -> String { \"main twice\" }
}
impl Entry {
  pub fn tag(self) -> String { \"main-tag\" }
}
pub fn main() -> Int {
  let ea: AEntry = make_a(1);
  let eb: BEntry = make_b(\"two\");
  let ec: CEntry = make_c(false);
  let em: Entry = { e: true };
  print(\"${show_all(ea)} ${show_all(eb)} ${show_all(ec)} ${show_all(em)}\");
  print(\"${ea.describe()} ${eb.describe()} ${ec.describe()} ${em.describe()}\");
  print(\"${depth(3, ea)} ${depth(2, eb)} ${depth(1, ec)} ${depth(4, em)}\");
  print(\"${ea.tag()} ${eb.tag()} ${ec.tag()} ${em.tag()}\");
  print(\"${AEntry::describe(ea)} ${BEntry::tag(eb)} ${CEntry::describe(ec)} ${Entry::tag(em)}\");
  0
}
";
    check(
        "type_namesakes_four_entries",
        &[("main.kh", main), ("a.kh", &a), ("b.kh", &b), ("c.kh", &c), ("shared.kh", DESCRIBE)],
        "<a::Entry(1)|default twice> <b::Entry(two)|default twice> \
         <c::Entry(false)|default twice> <main::Entry(true)|main twice>\n\
         a::Entry(1) b::Entry(two) c::Entry(false) main::Entry(true)\n\
         a::Entry(1) b::Entry(two) c::Entry(false) main::Entry(true)\n\
         a-tag b-tag c-tag main-tag\n\
         a::Entry(1) b-tag c::Entry(false) main-tag\n",
    );
}

/// **Generic namesakes nest, each with its own conditional impl.**
/// `a::Cell`, `b::Cell` and `main::Cell` implement `Describe` when what they
/// hold does, and every layer prints its own module.
#[test]
fn generic_namesakes_each_run_their_own_impl() {
    let cell = |module: &str| {
        format!(
            "module ns::{module};
import ns::shared::{{Describe}};
pub type Cell<A> = {{ v: A }};
impl<A: Describe> Describe for Cell<A> {{
  fn describe(self) -> String {{ \"{module}::Cell[${{self.v.describe()}}]\" }}
}}
pub fn wrap<A>(x: A) -> Cell<A> {{ {{ v: x }} }}
"
        )
    };
    let (a, b) = (cell("a"), cell("b"));
    let main = "module ns::main;
import std::core::{print};
import ns::shared::{Describe, show_all};
import ns::a::{Cell as ACell, wrap as wrap_a};
import ns::b::{Cell as BCell, wrap as wrap_b};
pub type Cell<A> = { v: A };
impl<A: Describe> Describe for Cell<A> {
  fn describe(self) -> String { \"main::Cell[${self.v.describe()}]\" }
}
type Leaf = { n: Int };
impl Describe for Leaf {
  fn describe(self) -> String { \"leaf${self.n}\" }
}
pub fn main() -> Int {
  let l: Leaf = { n: 1 };
  let x: ACell<Leaf> = wrap_a(l);
  let y: BCell<ACell<Leaf>> = wrap_b(x);
  let z: Cell<BCell<ACell<Leaf>>> = { v: y };
  print(show_all(y));
  print(z.describe());
  print(show_all(wrap_a(wrap_b(l))));
  0
}
";
    check(
        "type_namesakes_generic",
        &[("main.kh", main), ("a.kh", &a), ("b.kh", &b), ("shared.kh", DESCRIBE)],
        "<b::Cell[a::Cell[leaf1]]|default twice>\nmain::Cell[b::Cell[a::Cell[leaf1]]]\n\
         <a::Cell[b::Cell[leaf1]]|default twice>\n",
    );
}

/// **Two traits named `Describe`, each implemented for its module's `Entry`
/// and for `Int`.** `b`'s impl for `Int` was a second impl of `a`'s trait to
/// the coherence check, and to impl selection it was whichever came first.
#[test]
fn namesake_traits_each_run_their_own_impl() {
    let module = |m: &str| {
        format!(
            "module ns::{m};
pub trait Describe {{
  fn describe(self) -> String;
}}
pub type Entry = {{ n: Int }};
impl Describe for Entry {{
  fn describe(self) -> String {{ \"{m} for {m}::Entry\" }}
}}
impl Describe for Int {{
  fn describe(self) -> String {{ \"{m} for Int\" }}
}}
pub fn show<T: Describe>(x: T) -> String {{ \"{m}.show(${{x.describe()}})\" }}
pub fn make(n: Int) -> Entry {{ {{ n: n }} }}
"
        )
    };
    let (a, b) = (module("a"), module("b"));
    // A third module calls `b`'s trait from a generic of its own, so the
    // mention is written neither beside the trait nor beside the impl.
    let c = "module ns::c;
import ns::b::{Describe};
pub fn via<T: Describe>(x: T) -> String { \"c.via(${x.describe()})\" }
";
    let main = "module ns::main;
import std::core::{print};
import ns::a::{Entry as AEntry, make as make_a, show as show_a};
import ns::b::{Entry as BEntry, make as make_b, show as show_b};
import ns::c::{via};
pub fn main() -> Int {
  let x: AEntry = make_a(1);
  let y: BEntry = make_b(2);
  print(\"${show_a(x)} ${show_b(y)} ${show_a(3)} ${show_b(4)}\");
  print(\"${via(5)} ${via(y)}\");
  0
}
";
    check(
        "type_namesakes_traits",
        &[("main.kh", main), ("a.kh", &a), ("b.kh", &b), ("c.kh", c)],
        "a.show(a for a::Entry) b.show(b for b::Entry) a.show(a for Int) b.show(b for Int)\n\
         c.via(b for Int) c.via(b for b::Entry)\n",
    );
}

/// **An associated type is its own type's.** `a::Bag` and `b::Bag` implement
/// `Source` with different `Item`s, and `first_of` returns each one's.
#[test]
fn namesakes_associated_types_run_as_their_own() {
    let shared = "module ns::shared;
pub trait Source {
  type Item;
  fn first(self) -> Self::Item;
}
pub fn first_of<S: Source>(s: S) -> S::Item { s.first() }
";
    let bag = |module: &str, ty: &str| {
        format!(
            "module ns::{module};
import ns::shared::{{Source}};
pub type Bag = {{ v: {ty} }};
impl Source for Bag {{
  type Item = {ty};
  fn first(self) -> {ty} {{ self.v }}
}}
pub fn make(x: {ty}) -> Bag {{ {{ v: x }} }}
"
        )
    };
    let (a, b) = (bag("a", "Int"), bag("b", "String"));
    let main = "module ns::main;
import std::core::{print};
import ns::shared::{first_of};
import ns::a::{Bag as ABag, make as make_a};
import ns::b::{Bag as BBag, make as make_b};
pub fn main() -> Int {
  let n: Int = first_of(make_a(7));
  let s: String = first_of(make_b(\"eight\"));
  print(\"${n + 1} ${s}\");
  0
}
";
    check(
        "type_namesakes_assoc",
        &[("main.kh", main), ("b.kh", &b), ("a.kh", &a), ("shared.kh", shared)],
        "8 eight\n",
    );
}

/// **A trait's default method is its own trait's.** `a` and `b` each declare
/// a `Describe` whose `twice` has a default body, of one signature, and their
/// impls take it. A third module calls `b`'s `twice` from a generic of its
/// own, so the mention is written in a module that declares neither trait:
/// the default's key, `Describe::twice`, names no module, and a search by it
/// took the first module holding a body of that name -- `a`'s -- and printed
/// `a` for `b`'s `Entry` with nothing reported.
#[test]
fn namesake_traits_each_run_their_own_default_method() {
    let module = |m: &str| {
        format!(
            "module ns::{m};
pub trait Describe {{
  fn describe(self) -> String;
  fn twice(self) -> String {{ \"{m} default\" }}
}}
pub type Entry = {{ n: Int }};
impl Describe for Entry {{
  fn describe(self) -> String {{ \"{m}::Entry\" }}
}}
pub fn own<T: Describe>(x: T) -> String {{ \"{m}.own(${{x.twice()}})\" }}
pub fn make(n: Int) -> Entry {{ {{ n: n }} }}
"
        )
    };
    let (a, b) = (module("a"), module("b"));
    let via = |m: &str| {
        format!(
            "module ns::via_{m};
import ns::{m}::{{Describe}};
pub fn via<T: Describe>(x: T) -> String {{ \"via_{m}(${{x.twice()}})\" }}
"
        )
    };
    let (via_a, via_b) = (via("a"), via("b"));
    let main = "module ns::main;
import std::core::{print};
import ns::a::{Entry as AEntry, make as make_a, own as own_a};
import ns::b::{Entry as BEntry, make as make_b, own as own_b};
import ns::via_a::{via as via_a};
import ns::via_b::{via as via_b};
pub fn main() -> Int {
  print(\"${own_a(make_a(1))} ${own_b(make_b(2))} ${via_a(make_a(3))} ${via_b(make_b(4))}\");
  0
}
";
    // `a` before `b` and `b` before `a`: a search by the key finds whichever
    // module comes first, so one of the two orders loses either way.
    check(
        "type_namesakes_default_ab",
        &[("main.kh", main), ("a.kh", &a), ("b.kh", &b), ("via_a.kh", &via_a), ("via_b.kh", &via_b)],
        "a.own(a default) b.own(b default) via_a(a default) via_b(b default)\n",
    );
    check(
        "type_namesakes_default_ba",
        &[("main.kh", main), ("b.kh", &b), ("a.kh", &a), ("via_b.kh", &via_b), ("via_a.kh", &via_a)],
        "a.own(a default) b.own(b default) via_a(a default) via_b(b default)\n",
    );
}
