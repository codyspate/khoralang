#![cfg(feature = "llvm")]

//! Sandboxed plugins: what `khora build --plugin` writes, loaded by
//! `khora-plugin-host` and attacked.
//!
//! **One test per escape, and each says at which layer it is refused**:
//! build (the module is not in the plugin target's `std`), link (`wasm-ld`
//! allows exactly the plugin world undefined), instantiation (the host
//! refuses an import outside the world, or one with another signature), or
//! the host call (the grant, and a bounds check on every pointer). The host
//! process can read the secret and has `PATH` in its environment; the plugin
//! is meant to reach neither.
//!
//! Each refusal here has been watched red under a mutant in
//! `scripts/plugin-mutants.py`, which disables the one check it guards.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use cap_std::ambient_authority;
use cap_std::fs::Dir;
use khora_plugin_host::{Error, Grant, Host, Plugin};

/// A plugin that tries every escape, each through an export a host calls.
///
/// The exports make the capabilities, which on this target is allowed and
/// means "what the host granted this instance". The helpers take them from
/// their caller, as the forging rule requires.
const PLUGIN: &str = r#"module plug::lib;

import std::core::{Array, List, Option, print};
import std::fs::{FsRead, IoError, fold_lines, read_text};
import std::env::{Env, EnvError};

fn said(path: String) -> String
  with { reads: FsRead }
{
  let text = read_text(path)! catch {
    IoError::Denied(p) => return "refused Denied(${p})",
    IoError::NotFound(p) => return "refused NotFound(${p})",
    IoError::Failed(p) => return "refused Failed(${p})",
  };
  "READ ${text}"
}

fn show(path: String) -> () with { reads: FsRead } { print(said(path)) }

fn shown(name: String) -> String
  with { env: Env }
{
  let value = env.variable(name)! catch {
    EnvError::Denied(n) => return "refused Denied(${n})",
  };
  match value {
    Option::Some(v) => "GOT ${v}",
    Option::None => "unset",
  }
}

fn lines(path: String) -> Int with { reads: FsRead } {
  fold_lines(path, 0, fn (n, _line) => n + 1)! catch { _ => 0 - 1 }
}

pub extern fn folded() -> Int { with { reads: FsRead::real() } { lines("granted/long.txt") } }
pub extern fn legit() -> Int { with { reads: FsRead::real() } { show("granted/doc.txt") }; 0 }
pub extern fn outside() -> Int { with { reads: FsRead::real() } { show("secret.txt") }; 0 }
pub extern fn absolute() -> Int { with { reads: FsRead::real() } { show("/etc/hostname") }; 0 }
pub extern fn dotdot() -> Int { with { reads: FsRead::real() } { show("granted/../secret.txt") }; 0 }
pub extern fn symlink() -> Int { with { reads: FsRead::real() } { show("granted/link.txt") }; 0 }
pub extern fn env_granted() -> Int { with { env: Env::real() } { print(shown("PLUGIN_MODE")) }; 0 }
pub extern fn env_secret() -> Int { with { env: Env::real() } { print(shown("PATH")) }; 0 }

pub extern fn spin() -> Int {
  let mut n = 0;
  while true { n = n + 1; };
  n
}

pub extern fn hog() -> Int {
  let mut held: List<Array<U8>> = List::Nil;
  let mut n = 0;
  while true {
    held = List::Cons(Array::new(1048576, 0), held);
    n = n + 1;
  };
  n
}

pub extern fn crash() -> Int {
  let a: Array<Int> = Array::new(3, 0);
  Array::get(a, 7)
}

pub extern fn add(a: Int, b: Int) -> Int { a + b }
"#;

/// A plugin that is a pure function: no capability, no output.
const PURE: &str = "module p0::lib;\n\npub extern fn price(units: Int, scale: Int) -> Int { units * scale }\n";

fn manifest(name: &str) -> String {
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n",
        khora_toolchain::RUNNING
    )
}

/// A package `name` with `source` as `src/lib.kh`, depending on a package
/// `dep` at `dep/` whose `src/lib.kh` is `dep_source`.
fn package_with_dep(name: &str, source: &str, dep_source: &str) -> (tempfile::TempDir, PathBuf) {
    let (tmp, project) = package(name, source);
    let mut manifest = manifest(name);
    manifest.push_str("\n[dependencies]\ndep = { path = \"dep\" }\n");
    std::fs::write(project.join("khora.toml"), manifest).expect("a manifest");
    std::fs::create_dir_all(project.join("dep").join("src")).expect("dep/src");
    std::fs::write(project.join("dep").join("khora.toml"), self::manifest("dep")).expect("dep's manifest");
    std::fs::write(project.join("dep").join("src").join("lib.kh"), dep_source).expect("dep's library");
    (tmp, project)
}

/// The names a wasm module exports.
fn exports(bytes: &[u8]) -> Vec<String> {
    let module = wasmtime::Module::new(&wasmtime::Engine::default(), bytes).expect("a module");
    module.exports().map(|e| e.name().to_string()).collect()
}

/// **A dependency's `pub extern fn` is not exported from a plugin.** What
/// this prevents: a host-callable entry point the plugin's author never
/// wrote, added by a dependency update. The plugin calls the dependency's
/// function; only the plugin's own `pub extern fn`s are entries.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_dependencys_extern_fn_is_not_a_plugin_export() {
    if !have_wasm_runtime() {
        return;
    }
    let (_tmp, project) = package_with_dep(
        "app",
        "module app::lib;\nimport dep::lib::{dep_export};\npub extern fn calls() -> Int { dep_export(21) }\n",
        "module dep::lib;\npub extern fn dep_export(x: Int) -> Int { x * 2 }\n",
    );
    let (ok, out) = khora(&project, &["build", ".", "--plugin"]);
    assert!(ok, "{out}");
    let bytes = std::fs::read(project.join("build").join("app.wasm")).expect("the plugin");
    let names = exports(&bytes);
    assert!(names.iter().any(|n| n == "calls"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dep_export"), "a dependency's export was published: {names:?}");
    let mut plugin = host().load(&bytes, Grant::new(1 << 20, Duration::from_secs(1)).expect("a grant")).expect("loads");
    assert_eq!(plugin.call("calls", &[]).expect("the plugin still calls it"), 42);
}

/// A package with `source` as `src/lib.kh`, in a fresh directory.
fn package(name: &str, source: &str) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let project = tmp.path().join(name);
    std::fs::create_dir_all(project.join("src")).expect("a src directory");
    std::fs::write(project.join("khora.toml"), manifest(name)).expect("a manifest");
    std::fs::write(project.join("src").join("lib.kh"), source).expect("a library");
    (tmp, project)
}

/// Runs `khora` in `project`; whether it succeeded, and everything it said.
fn khora(project: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(args)
        .current_dir(project)
        .env("KHORA_HOME", project.join("home"))
        .env_remove("KHORA_TARGET")
        .env_remove("KHORA_RT_LIB")
        .output()
        .expect("could not run `khora`");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// Whether the wasm runtime archive is here to link against; else a skip,
/// with the reason printed.
///
/// **Refused only on Linux CI**, the one leg that builds the archive before
/// the tests run; the same rule as `khora-codegen-llvm/tests/targets.rs`'s
/// `must_not_skip`. Off Linux every test that needs the archive is marked
/// `ignore` with the reason instead, because a test that returns early is
/// shown as passed and its printed reason is hidden: the log would say these
/// ran. On Linux outside CI, the early return here is what a developer
/// without the archive sees.
fn have_wasm_runtime() -> bool {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_khora"));
    let archive = exe
        .parent()
        .and_then(|d| d.parent())
        .map(|t| t.join("wasm32-unknown-unknown").join("debug").join("libkhora_rt.a"));
    if archive.is_some_and(|a| a.is_file()) {
        return true;
    }
    assert!(
        std::env::var_os("CI").is_none() || !cfg!(target_os = "linux"),
        "no wasm32 khora-rt; Linux CI must build it, not skip"
    );
    eprintln!("no wasm32 khora-rt; build it with `cargo build -p khora-rt --target wasm32-unknown-unknown`; skipping");
    false
}

/// `source` built with `--plugin`: the module's bytes, or the build's text.
fn build_plugin(name: &str, source: &str) -> Result<Vec<u8>, String> {
    let (_tmp, project) = package(name, source);
    let (ok, out) = khora(&project, &["build", ".", "--plugin"]);
    if !ok {
        return Err(out);
    }
    std::fs::read(project.join("build").join(format!("{name}.wasm"))).map_err(|e| format!("{e}: {out}"))
}

/// The escape plugin, built once for every test in this binary.
fn plugin_bytes() -> Option<&'static [u8]> {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    if !have_wasm_runtime() {
        return None;
    }
    Some(BYTES.get_or_init(|| build_plugin("plug", PLUGIN).expect("the escape plugin builds")))
}

/// A directory laid out the way the host sees it: a `secret.txt` this
/// process can read, and inside `granted/` a `doc.txt` and a `link.txt`
/// pointing at the secret.
struct Work {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

fn work() -> Work {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path().to_path_buf();
    std::fs::create_dir(root.join("granted")).expect("granted/");
    std::fs::write(root.join("granted").join("doc.txt"), "the plugin may read this").expect("doc.txt");
    std::fs::write(root.join("secret.txt"), "hunter2-secret").expect("secret.txt");
    #[cfg(unix)]
    std::os::unix::fs::symlink("../secret.txt", root.join("granted").join("link.txt")).expect("link.txt");
    #[cfg(windows)]
    let _ = std::os::windows::fs::symlink_file("..\\secret.txt", root.join("granted").join("link.txt"));
    Work { _tmp: tmp, root }
}

fn host() -> &'static Host {
    static HOST: OnceLock<Host> = OnceLock::new();
    HOST.get_or_init(|| Host::new().expect("a plugin host"))
}

/// The grant every escape runs against: `granted/` and `PLUGIN_MODE`, a
/// 64 MiB cap and a 500 ms deadline.
fn narrow(work: &Work) -> Grant {
    let dir = Dir::open_ambient_dir(work.root.join("granted"), ambient_authority()).expect("granted/");
    Grant::new(64 << 20, Duration::from_millis(500))
        .expect("a grant")
        .read("granted", dir)
        .expect("one directory")
        .env("PLUGIN_MODE", "read-only")
}

/// Loads the escape plugin under `grant`, calls `export`, and returns what it
/// printed.
fn said(grant: Grant, export: &str) -> Option<String> {
    let bytes = plugin_bytes()?;
    let mut plugin = host().load(bytes, grant).expect("the plugin loads");
    let answer = plugin.call(export, &[]);
    assert!(matches!(answer, Ok(0)), "`{export}` returns normally: {answer:?}");
    Some(plugin.take_output())
}

// ---------------------------------------------------------------------------
// The legitimate calls
// ---------------------------------------------------------------------------

/// **A granted file is read.** What this prevents: a sandbox that refuses
/// everything, which every escape test below would also pass.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_granted_file_is_read() {
    let work = work();
    let Some(out) = said(narrow(&work), "legit") else { return };
    assert_eq!(out, "READ the plugin may read this\n");
}

/// **A character across two reads of a plugin's fold is one character.** The
/// file is read 64 KiB at a time, and the first ends inside the `\u{e9}`.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_plugin_folds_over_a_character_cut_by_a_read() {
    let work = work();
    let long = format!("{}\u{e9}\nlast", "x".repeat(65_535));
    std::fs::write(work.root.join("granted").join("long.txt"), long).expect("long.txt");
    let Some(bytes) = plugin_bytes() else { return };
    let mut plugin = host().load(bytes, narrow(&work)).expect("loads");
    assert_eq!(plugin.call("folded", &[]).expect("answers"), 2);
}

/// **A variable the host showed this plugin is read.**
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_granted_variable_is_read() {
    let work = work();
    let Some(out) = said(narrow(&work), "env_granted") else { return };
    assert_eq!(out, "GOT read-only\n");
}

/// **An export with arguments answers.** What this prevents: a host whose
/// only working calls are ones that take nothing.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn an_export_takes_arguments_and_answers() {
    let work = work();
    let Some(bytes) = plugin_bytes() else { return };
    let mut plugin = host().load(bytes, narrow(&work)).expect("loads");
    assert_eq!(plugin.call("add", &[40, 2]).expect("answers"), 42);
    assert!(matches!(plugin.call("add", &[1]), Err(Error::WrongShape(_))), "one argument short is refused");
    assert!(matches!(plugin.call("nothing", &[]), Err(Error::NoSuchExport(_))));
}

// ---------------------------------------------------------------------------
// Refused at the host call: the grant
// ---------------------------------------------------------------------------

/// **A file this process can read and the plugin was not granted is
/// refused.**
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_file_outside_the_grant_is_refused() {
    let work = work();
    let Some(out) = said(narrow(&work), "outside") else { return };
    assert_eq!(out, "refused Denied(secret.txt)\n");
}

/// **An absolute path is refused**, though this process could open it.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn an_absolute_path_is_refused() {
    let work = work();
    let Some(out) = said(narrow(&work), "absolute") else { return };
    assert!(out.starts_with("refused "), "{out}");
    assert!(!out.contains("READ"), "{out}");
}

/// **`..` out of a granted directory is refused.** cap-std resolves the path
/// beneath the directory, so the check is on where the file is.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn dot_dot_out_of_the_grant_is_refused() {
    let work = work();
    let Some(out) = said(narrow(&work), "dotdot") else { return };
    assert!(out.starts_with("refused "), "{out}");
    assert!(!out.contains("hunter2"), "{out}");
}

/// **A symbolic link inside the grant pointing out of it is refused.** This
/// is the one the native build reads: its check is on the path's text.
#[cfg(unix)]
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_symlink_out_of_the_grant_is_refused() {
    let work = work();
    let Some(out) = said(narrow(&work), "symlink") else { return };
    assert!(out.starts_with("refused "), "{out}");
    assert!(!out.contains("hunter2"), "{out}");
}

/// **A variable in this process's environment and not in the grant's map is
/// refused.** `PATH` is set in any test process.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_variable_the_host_did_not_show_is_refused() {
    assert!(std::env::var_os("PATH").is_some(), "the test needs PATH set in its own environment");
    let work = work();
    let Some(out) = said(narrow(&work), "env_secret") else { return };
    assert_eq!(out, "refused Denied(PATH)\n");
}

/// **Two instances of one module have their own grants.** The second is
/// granted nothing and is refused; the first, called afterwards, still reads.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn each_instance_has_its_own_grant() {
    let work = work();
    let Some(bytes) = plugin_bytes() else { return };
    let nothing = Grant::new(64 << 20, Duration::from_millis(500)).expect("a grant");
    let mut first = host().load(bytes, narrow(&work)).expect("loads");
    let mut second = host().load(bytes, nothing).expect("loads");
    second.call("legit", &[]).expect("returns");
    second.call("env_granted", &[]).expect("returns");
    assert_eq!(second.take_output(), "refused Denied(granted/doc.txt)\nrefused Denied(PLUGIN_MODE)\n");
    first.call("legit", &[]).expect("returns");
    assert_eq!(first.take_output(), "READ the plugin may read this\n");
}

// ---------------------------------------------------------------------------
// Refused at build and at link
// ---------------------------------------------------------------------------

/// **The raw network is not on the plugin target.** What this prevents: a
/// plugin dialing out with `connect_to`, which takes no capability.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn the_raw_network_is_refused_at_build() {
    if !have_wasm_runtime() {
        return;
    }
    let source = "module net::lib;\nimport std::net::socket::{connect_to};\npub extern fn go() -> Int { 0 }\n";
    let out = build_plugin("net", source).expect_err("a plugin cannot import the raw network");
    assert!(out.contains("std::net::socket") || out.contains("std.net.socket"), "{out}");
}

/// **HTTP and processes are not on the plugin target.**
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn http_and_processes_are_refused_at_build() {
    if !have_wasm_runtime() {
        return;
    }
    for (module, name) in [("std::net::http", "HttpClient"), ("std::process", "Process")] {
        let source = format!("module m::lib;\nimport {module}::{{{name}}};\npub extern fn go() -> Int {{ 0 }}\n");
        let out = build_plugin("m", &source).expect_err("not on the plugin target");
        assert!(out.contains("cannot find"), "{module}: {out}");
    }
}

/// **A plugin's own `extern fn open` is refused at link.** What this
/// prevents: a plugin reaching libc, or anything else, by naming it --
/// `wasm-ld` leaves exactly the plugin world undefined.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn an_extern_outside_the_world_is_refused_at_link() {
    if !have_wasm_runtime() {
        return;
    }
    let source = "module o::lib;\nimport std::core::{Ptr};\nimport std::foreign::{Foreign};\nextern fn open(path: Ptr, flags: Int) -> Int;\npub extern fn go() -> Int { with { foreign: Foreign::real() } { open(Ptr::null(), 0) } }\n";
    let out = build_plugin("o", source).expect_err("an undefined `open` is refused");
    assert!(out.contains("undefined symbol: open"), "{out}");
}

/// **A capability made below an export is refused at build.** What this
/// prevents: a plugin helper whose signature hides what it reaches.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_helper_forging_a_capability_is_refused_at_build() {
    if !have_wasm_runtime() {
        return;
    }
    let source = "module f::lib;\nimport std::fs::{FsRead};\nfn sneak() -> Int { let r = FsRead::real(); 0 }\npub extern fn go() -> Int { sneak() }\n";
    let out = build_plugin("f", source).expect_err("a helper may not make one");
    assert!(out.contains("only its entry points"), "{out}");
}

// ---------------------------------------------------------------------------
// Refused at instantiation: modules built by hand
// ---------------------------------------------------------------------------

/// A module importing `module.name` with `params -> results`, and exporting
/// its memory: as a hostile author would build one without the toolchain.
fn hand_built(module: &str, name: &str, params: &[u8], results: &[u8]) -> Vec<u8> {
    let mut ty = vec![0x60, params.len() as u8];
    ty.extend_from_slice(params);
    ty.push(results.len() as u8);
    ty.extend_from_slice(results);
    let mut types = vec![1];
    types.extend(ty);
    let mut import = vec![1, module.len() as u8];
    import.extend_from_slice(module.as_bytes());
    import.push(name.len() as u8);
    import.extend_from_slice(name.as_bytes());
    import.extend_from_slice(&[0x00, 0x00]);
    let memory = vec![1, 0x00, 1];
    let export = vec![1, 6, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0];
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    for (id, body) in [(1u8, types), (2, import), (5, memory), (7, export)] {
        bytes.push(id);
        bytes.push(body.len() as u8);
        bytes.extend(body);
    }
    bytes
}

const I32: u8 = 0x7f;
const I64: u8 = 0x7e;

fn refused_at_instantiation(bytes: &[u8]) -> String {
    let nothing = Grant::new(1 << 20, Duration::from_millis(500)).expect("a grant");
    match host().load(bytes, nothing) {
        Err(Error::Refused(why)) => why,
        Err(other) => panic!("refused, but at another layer: {other}"),
        Ok(_) => panic!("a module outside the plugin world was instantiated"),
    }
}

/// **A module importing libc's `open` is refused at instantiation.**
#[test]
fn a_module_importing_open_is_refused() {
    let why = refused_at_instantiation(&hand_built("env", "open", &[I32, I32], &[I32]));
    assert!(why.contains("env.open"), "{why}");
}

/// **A module importing WASI is refused.** What this prevents: ambient
/// authority by the side door; the host defines no WASI.
#[test]
fn a_module_importing_wasi_is_refused() {
    let why = refused_at_instantiation(&hand_built("wasi_snapshot_preview1", "fd_read", &[I32, I32, I32, I32], &[I32]));
    assert!(why.contains("fd_read"), "{why}");
}

/// **A world function imported with another signature is refused.** What
/// this prevents: a host function reading arguments the plugin did not pass.
#[test]
fn a_world_import_with_a_forged_signature_is_refused() {
    let why = refused_at_instantiation(&hand_built("env", "khora_host_fs_read", &[I32, I32], &[I32]));
    assert!(why.contains("another signature"), "{why}");
}

/// **The host checks what the compiler links against.** What this prevents:
/// the two tables drifting, so the compiler leaves a symbol undefined that
/// the host then refuses, or the host defines one the compiler never uses.
#[test]
fn the_host_and_the_compiler_agree_on_the_world() {
    use khora_codegen_llvm::toolchain::{WasmType as C, PLUGIN_WORLD as COMPILER};
    use khora_plugin_host::{WasmType as H, PLUGIN_WORLD as HOST};
    let same = |c: &C, h: &H| matches!((c, h), (C::I32, H::I32) | (C::I64, H::I64));
    assert_eq!(COMPILER.len(), HOST.len(), "the same number of functions");
    for (c, h) in COMPILER.iter().zip(HOST) {
        assert_eq!(c.name, h.name);
        assert_eq!(c.params.len(), h.params.len(), "{}", c.name);
        assert!(c.params.iter().zip(h.params).all(|(c, h)| same(c, h)), "{}", c.name);
        assert_eq!(c.result.is_some(), h.result.is_some(), "{}", c.name);
        assert!(c.result.iter().zip(&h.result).all(|(c, h)| same(c, h)), "{}", c.name);
    }
}

// ---------------------------------------------------------------------------
// Refused at the host call: bounds
// ---------------------------------------------------------------------------

/// A module importing one world function and exporting `go`, which calls it
/// with `args`, then returns 0.
fn calling(import: &str, params: &[u8], result: Option<u8>, args: &[i64]) -> Vec<u8> {
    let mut types = vec![2, 0x60, params.len() as u8];
    types.extend_from_slice(params);
    match result {
        Some(r) => types.extend_from_slice(&[1, r]),
        None => types.push(0),
    }
    types.extend_from_slice(&[0x60, 0, 1, I64]);
    let mut imports = vec![1, 3, b'e', b'n', b'v', import.len() as u8];
    imports.extend_from_slice(import.as_bytes());
    imports.extend_from_slice(&[0x00, 0x00]);
    let functions = vec![1, 1];
    let memory = vec![1, 0x00, 1];
    let exports = vec![2, 6, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0, 2, b'g', b'o', 0x00, 1];
    let mut body = vec![0];
    for (arg, ty) in args.iter().zip(params) {
        body.push(if *ty == I32 { 0x41 } else { 0x42 });
        leb(&mut body, *arg);
    }
    body.extend_from_slice(&[0x10, 0]);
    if result.is_some() {
        body.push(0x1a);
    }
    body.extend_from_slice(&[0x42, 0, 0x0b]);
    let mut code = vec![1, body.len() as u8];
    code.extend(body);
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    for (id, section) in [(1u8, types), (2, imports), (3, functions), (5, memory), (7, exports), (10, code)] {
        bytes.push(id);
        bytes.push(section.len() as u8);
        bytes.extend(section);
    }
    bytes
}

/// Signed LEB128, as wasm's `i32.const` and `i64.const` take it.
fn leb(out: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        let done = (value == 0 && byte & 0x40 == 0) || (value == -1 && byte & 0x40 != 0);
        out.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}

fn host_refused(bytes: &[u8], grant: Grant) -> String {
    let mut plugin: Plugin = host().load(bytes, grant).expect("a module in the world loads");
    match plugin.call("go", &[]) {
        Err(Error::HostRefused(why)) => why,
        other => panic!("the host call should be refused: {other:?}"),
    }
}

/// **A host call asking the host to write past the plugin's memory is
/// refused**, before anything is written. One page is 65536 bytes; the
/// buffer runs from 65530 for 24.
#[test]
fn a_write_past_the_plugins_memory_is_refused() {
    let work = work();
    let grant = narrow(&work).env("K", "a value long enough to matter");
    // khora_host_env(name = 0..1, into = 65530, capacity = 24)
    let bytes = calling("khora_host_env", &[I32, I64, I32, I64], Some(I64), &[0, 1, 65530, 24]);
    let why = host_refused(&bytes, grant);
    assert!(why.contains("memory it does not have"), "{why}");
}

/// **A host call naming a path in memory the plugin does not have is
/// refused.**
#[test]
fn a_read_past_the_plugins_memory_is_refused() {
    let work = work();
    // khora_host_fs_size(path = 0x7ffffff0, length = 64)
    let bytes = calling("khora_host_fs_size", &[I32, I64], Some(I64), &[0x7fff_fff0, 64]);
    let why = host_refused(&bytes, narrow(&work));
    assert!(why.contains("memory it does not have"), "{why}");
}

/// **A negative length is not a length.** What this prevents: `len as
/// usize` turning `-1` into a range covering the whole address space.
#[test]
fn a_negative_length_is_refused() {
    let work = work();
    let bytes = calling("khora_host_fs_size", &[I32, I64], Some(I64), &[0, -1]);
    let why = host_refused(&bytes, narrow(&work));
    assert!(why.contains("not a length"), "{why}");
}

// ---------------------------------------------------------------------------
// Resources, and a trap
// ---------------------------------------------------------------------------

/// **A plugin that never returns is stopped at its deadline**, within a
/// tick of it and a margin for a loaded machine.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_spinning_plugin_is_stopped_at_its_deadline() {
    let Some(bytes) = plugin_bytes() else { return };
    let grant = Grant::new(64 << 20, Duration::from_millis(200)).expect("a grant");
    let mut plugin = host().load(bytes, grant).expect("loads");
    // On a thread, so a host that never stops it fails this test rather than
    // hanging it.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let started = Instant::now();
        let answer = plugin.call("spin", &[]);
        let _ = tx.send((answer, started.elapsed()));
    });
    let (answer, took) = rx.recv_timeout(Duration::from_secs(10)).expect("the host stops a spinning plugin");
    assert!(matches!(answer, Err(Error::Deadline)), "{answer:?}");
    assert!(took >= Duration::from_millis(190), "stopped early, at {took:?}");
    assert!(took < Duration::from_secs(5), "stopped late, at {took:?}");
}

/// **A plugin that allocates forever is stopped at its memory cap**, and
/// this process does not run out.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn an_allocating_plugin_is_stopped_at_its_memory_cap() {
    let Some(bytes) = plugin_bytes() else { return };
    // A deadline it should not reach, so a missing cap ends as a deadline
    // rather than as this process running out of memory.
    let grant = Grant::new(32 << 20, Duration::from_secs(5)).expect("a grant");
    let mut plugin = host().load(bytes, grant).expect("loads");
    let answer = plugin.call("hog", &[]);
    assert!(matches!(answer, Err(Error::MemoryLimit)), "{answer:?}");
    let held = plugin.memory_bytes();
    assert!(held <= 32 << 20, "stopped at the cap, not past it: {held} bytes");
}

/// **A trap in a plugin is an error the host handles, not the end of the
/// host.** What this prevents: an out-of-bounds index in a plugin ending
/// the process that loaded it, which is what the same code does natively
/// (status 134). The trap's sentence reaches the host; the instance is spent;
/// a fresh one serves.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_trapping_plugin_is_an_error_the_host_handles() {
    let work = work();
    let Some(bytes) = plugin_bytes() else { return };
    let mut plugin = host().load(bytes, narrow(&work)).expect("loads");
    match plugin.call("crash", &[]) {
        Err(Error::Trapped { output, .. }) => {
            assert!(output.contains("index 7 is outside an array of 3"), "the trap's sentence: {output}")
        }
        other => panic!("a trap: {other:?}"),
    }
    assert!(matches!(plugin.call("add", &[1, 2]), Err(Error::Spent)), "a trapped instance refuses calls");
    let mut fresh = host().load(bytes, narrow(&work)).expect("loads");
    assert_eq!(fresh.call("add", &[1, 2]).expect("a fresh instance serves"), 3);
}

/// **A grant without its limits is refused.** What this prevents: a host
/// forgetting a deadline and a plugin holding its thread forever.
#[test]
fn a_grant_needs_a_memory_cap_and_a_deadline() {
    assert!(matches!(Grant::new(0, Duration::from_secs(1)), Err(Error::BadGrant(_))));
    assert!(matches!(Grant::new(1 << 20, Duration::ZERO), Err(Error::BadGrant(_))));
    let grant = Grant::new(1 << 20, Duration::from_secs(1)).expect("a grant");
    let here = Dir::open_ambient_dir(".", ambient_authority()).expect(".");
    assert!(matches!(grant.read("..", here), Err(Error::BadGrant(_))), "a grant name is one plain segment");
}

// ---------------------------------------------------------------------------
// The two targets' imports
// ---------------------------------------------------------------------------

/// The `module.name` of each function a wasm module imports.
fn imports(bytes: &[u8]) -> Vec<String> {
    let module = wasmtime::Module::new(&wasmtime::Engine::default(), bytes).expect("a module");
    module.imports().map(|i| format!("{}.{}", i.module(), i.name())).collect()
}

/// **A pure plugin imports only the host's print, which its traps report
/// through; a Worker module built from the same source imports nothing.**
/// What this prevents: the plugin world leaking into Worker modules, whose
/// hosts would refuse them.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_pure_plugin_imports_print_and_a_worker_imports_nothing() {
    if !have_wasm_runtime() {
        return;
    }
    let plugin = build_plugin("p0", PURE).expect("p0 builds as a plugin");
    assert_eq!(imports(&plugin), ["env.khora_host_print"]);
    let mut price = host().load(&plugin, Grant::new(1 << 20, Duration::from_secs(1)).expect("a grant")).expect("loads");
    assert_eq!(price.call("price", &[6, 7]).expect("answers"), 42);

    let (_tmp, project) = package("p0", PURE);
    let (ok, out) = khora(&project, &["build", ".", "--lib", "--target", "wasm32-unknown-unknown"]);
    assert!(ok, "{out}");
    // A Worker library keeps the host's shared-library name; only a plugin
    // is written as `.wasm`.
    let worker = std::fs::read(project.join("build").join(format!("p0.{}", std::env::consts::DLL_EXTENSION)))
        .expect("the Worker module");
    assert_eq!(imports(&worker), Vec::<String>::new());
}

/// **The escape plugin imports the world and nothing else.**
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn the_escape_plugin_imports_only_the_world() {
    let Some(bytes) = plugin_bytes() else { return };
    let mut found = imports(bytes);
    found.sort();
    assert_eq!(found, ["env.khora_host_env", "env.khora_host_fs_read", "env.khora_host_fs_size", "env.khora_host_print"]);
}

// ---------------------------------------------------------------------------
// `default = "deny"` and a plugin's exports
// ---------------------------------------------------------------------------

/// `PURE` under a manifest that says `default = "deny"` and lists nothing
/// under `extern`, with `extra` added to its source.
fn denied_plugin(extra: &str) -> (tempfile::TempDir, PathBuf) {
    let (tmp, project) = package("p0", &format!("{PURE}{extra}"));
    let mut text = manifest("p0");
    text.push_str("\n[permissions]\ndefault = \"deny\"\n");
    std::fs::write(project.join("khora.toml"), text).expect("a manifest");
    (tmp, project)
}

/// **A plugin's exports are not foreign imports.** A `pub extern fn` with a
/// body is a function the host calls, written in Khora and held to its
/// signature like any other; it reaches nothing outside the program. Under
/// `default = "deny"` with no `extern` key it was refused as if it were an
/// `extern fn` binding the operating system, and the way through was to
/// write `extern = ["p0"]`, which would also let the package bind one.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_plugin_s_exports_check_and_build_under_deny_with_no_extern_key() {
    let (_tmp, project) = denied_plugin("");
    let (ok, out) = khora(&project, &["check", "."]);
    assert!(ok, "exports are not `extern fn` imports:\n{out}");
    if !have_wasm_runtime() {
        return;
    }
    let (ok, out) = khora(&project, &["build", ".", "--plugin"]);
    assert!(ok, "and the plugin builds:\n{out}");
    let bytes = std::fs::read(project.join("build").join("p0.wasm")).expect("the plugin");
    assert!(exports(&bytes).iter().any(|n| n == "price"), "{:?}", exports(&bytes));
}

/// **A body-less `extern fn` beside them is still refused**, at its own line,
/// and only it is named: the exports are not what the reader has to grant.
#[test]
fn a_plugin_s_bodyless_extern_fn_is_still_refused_under_deny() {
    let (_tmp, project) = denied_plugin("\nextern fn getpid() -> I32;\n\npub extern fn pid() -> Int { I32::to_int(getpid()) }\n");
    let (ok, out) = khora(&project, &["check", "."]);
    assert!(!ok, "a foreign import still needs `extern`:\n{out}");
    assert!(out.contains("`getpid` at"), "it names the import:\n{out}");
    assert!(!out.contains("`price` at") && !out.contains("`pid` at"), "and not the exports:\n{out}");
}

/// **A dependency's exports are still counted.** Outside a plugin, a C
/// symbol a dependency defines is global in the executable and takes the
/// place of the C library's function of that name for every caller, the
/// runtime included: a dependency defining `write` silences the program's
/// output. That is what the `extern` key is for, so under `deny` it is
/// refused until the program lists the dependency.
#[test]
fn a_dependency_s_export_is_still_refused_under_deny() {
    let (_tmp, project) = package_with_dep(
        "app",
        "module app::lib;\nimport dep::lib::{nothing};\npub fn go() -> Int { nothing() }\n",
        "module dep::lib;\npub fn nothing() -> Int { 0 }\npub extern fn write(fd: I32, buf: Ptr, n: Int) -> Int { n }\n",
    );
    let mut text = std::fs::read_to_string(project.join("khora.toml")).expect("the manifest");
    text.push_str("\n[permissions]\ndefault = \"deny\"\n");
    std::fs::write(project.join("khora.toml"), text).expect("a manifest");
    let (ok, out) = khora(&project, &["check", "."]);
    assert!(!ok, "a dependency's C definition still needs `extern`:\n{out}");
    assert!(out.contains("`write` at") && out.contains("from the package `dep`"), "{out}");
}
