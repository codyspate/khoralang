#![cfg(feature = "llvm")]

//! A Khora program hosting plugins through the `plugin_host` package: a
//! plugin built with `khora build --plugin`, a host program built with
//! `khora build` against the package, linked with the
//! `libkhora_plugin_host` archive built from this tree.
//!
//! **What this holds that the Rust tests in `plugins.rs` cannot**: the
//! whole road from Khora -- the C entries, the runtime's blocking pool, the
//! close registered with the caller's scope, and a cancel reaching the
//! plugin -- on both fiber backends. Every case is a run of one host
//! program, so the program and the plugin are built once per test binary.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The plugin: an export for each thing a host is meant to see.
const PLUGIN: &str = r#"module plug::lib;

import std::core::{Array, List, Option, print};
import std::fs::{FsRead, IoError, read_text};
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

pub extern fn legit() -> Int { with { reads: FsRead::real() } { print(said("granted/doc.txt")) }; 0 }
pub extern fn outside() -> Int { with { reads: FsRead::real() } { print(said("secret.txt")) }; 0 }
pub extern fn mode() -> Int { with { env: Env::real() } { print(shown("PLUGIN_MODE")) }; 0 }
pub extern fn home() -> Int { with { env: Env::real() } { print(shown("HOME")) }; 0 }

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

pub extern fn shout() -> Int { print("hello from the plugin"); 7 }

pub extern fn add(a: Int, b: Int) -> Int { a + b }
"#;

/// The host: `host <case> <module> [<other module>...]`, run in a work
/// directory laid out by [`work`]. Each case prints what it saw.
const HOST: &str = r#"module host::main;

import std::core::{Array, Fiber, List, Never, Option, Raised, Result, Scope, Shared, Show, attempt, join_all, print, scoped, timeout};
import std::clock::{Clock};
import std::env::{Env};
import std::fs::{FsRead, IoError};
import plugin_host::host::{Grant, Plugin, PluginError, PluginHost, Variable, call, errors, instances, load, output};

fn shown(answer: Result<Int, Raised<PluginError>>) -> String {
  match answer {
    Result::Ok(n) => "ok ${Int::to_string(n)}",
    Result::Err(failure) => Show::show(Raised::only(failure)),
  }
}

/// `data/granted` as `granted/`, one variable, 64 MiB and `deadline` ms.
fn granted(deadline: Int) -> Grant with { reads: FsRead } raises PluginError {
  Grant::limited(64 * 1024 * 1024, deadline).read("granted", "data/granted")!.env("PLUGIN_MODE", "read-only")
}

/// Loads `bytes` under `grant` in a scope of its own and calls `export`.
fn once(bytes: Array<U8>, grant: Grant, export: String, args: List<Int>) -> String with { plugins: PluginHost } {
  shown(attempt(fn () => scoped(fn () => call(load(bytes, grant)!, export, args)!)!))
}

fn ones(count: Int) -> List<Int> {
  let mut made: List<Int> = List::Nil;
  let mut left = count;
  while left > 0 {
    made = List::Cons(1, made);
    left = left - 1;
  };
  made
}

/// Granting `dir`, as the case `held` prints it.
fn holding(dir: String) -> String with { reads: FsRead } {
  match attempt(fn () => Grant::limited(65536, 100).read("x", dir)!) {
    Result::Ok(_) => "granted ${dir}",
    Result::Err(failure) => Show::show(Raised::only(failure)),
  }
}

/// Passing `key` on, as the case `passenv` prints it.
fn passing(key: String) -> String with { env: Env } {
  match attempt(fn () => Grant::limited(65536, 100).pass_env(key)!) {
    Result::Ok(grant) => match grant.variables() {
      List::Cons(shown, List::Nil) => "passed ${shown.key}=${shown.value}",
      _ => "passed nothing",
    },
    Result::Err(failure) => Show::show(Raised::only(failure)),
  }
}

/// What a function holding only a `PluginHost` gets from every plugin it
/// can make by number, as the case `forge` prints it.
fn stranger() -> String with { plugins: PluginHost } {
  let mut answered = 0;
  let mut refused = "";
  let mut n = 1;
  while n < 64 {
    match attempt(fn () => call(Plugin::pretend(n), "legit", List::Nil)!) {
      Result::Ok(_) => answered = answered + 1,
      Result::Err(failure) => refused = Show::show(Raised::only(failure)),
    };
    n = n + 1;
  };
  "stranger: ${Int::to_string(answered)} answered, last refusal ${refused}"
}

fn run(case: String, bytes: Array<U8>, other: Array<U8>) -> ()
  with { plugins: PluginHost, reads: FsRead, env: Env, clock: Clock, scope: Scope }
  raises PluginError
{
  if case == "passenv" {
    print(passing("HOST_MODE"));
    print(passing("HOME"));
  } else if case == "add" {
    print(once(bytes, granted(500)!, "add", [2, 40]));
  } else if case == "output" {
    let plugin = load(bytes, granted(500)!)!;
    print(shown(attempt(fn () => call(plugin, "shout", List::Nil)!)));
    print("output: [${output(plugin)}]");
    print("again: [${output(plugin)}]");
  } else if case == "read" {
    let plugin = load(bytes, granted(500)!)!;
    call(plugin, "legit", List::Nil)!;
    call(plugin, "outside", List::Nil)!;
    call(plugin, "mode", List::Nil)!;
    call(plugin, "home", List::Nil)!;
    print(output(plugin));
  } else if case == "held" {
    print(holding("data/granted"));
    print(holding("/etc"));
    print(holding("data/../secret"));
    print(holding("data/outlink"));
  } else if case == "forged" {
    // A grant made around `read`'s own check: `read` under an `FsRead` of
    // this program's own that says yes to everything. A record literal or
    // update of `Grant` does not compile; see `a_grant_cannot_be_written_as_a_record`.
    let agreeing = handler for FsRead {
      read: fn _path => Array::new(0, 0),
      exists: fn _path => true,
      size: fn _path => 0,
      read_at: fn (_path, _offset, _size) => Array::new(0, 0),
      read_dir: fn _path => List::Nil,
      is_dir: fn _path => true,
    };
    let agreed = with { reads: agreeing } { Grant::limited(1048576, 500).read("granted", "data/outlink")! };
    print(once(bytes, agreed, "add", [1, 2]));
    print(once(bytes, granted(500)!, "add", [1, 2]));
  } else if case == "forge" {
    // A function holding only `PluginHost` tries to reach the plugin this
    // one loaded under a read grant, by every number it could guess.
    let owned = load(bytes, granted(500)!)!;
    print(shown(attempt(fn () => call(owned, "legit", List::Nil)!)));
    print("owner's number: ${Int::to_string(owned.number())}");
    print(stranger());
  } else if case == "cancelload" {
    // A large module's load canceled at 50 ms, then a small one loaded:
    // how long each took.
    let began = clock.monotonic_millis();
    let answer = timeout(50, fn () => attempt(fn () => scoped(fn () => { let _ = load(other, granted(500)!)!; 0 })!));
    let said = match answer { Option::Some(r) => shown(r), Option::None => "timed out" };
    print("the canceled load came back after ${Int::to_string(clock.monotonic_millis() - began)} ms: ${said}");
    let next = clock.monotonic_millis();
    print(once(bytes, granted(500)!, "add", [1, 2]));
    print("the next load answered after ${Int::to_string(clock.monotonic_millis() - next)} ms");
  } else if case == "toolarge" {
    print(once(other, granted(500)!, "add", [1, 2]));
    print(once(bytes, granted(500)!.allowing_module_bytes(1000), "add", [1, 2]));
    print(once(bytes, granted(500)!.allowing_module_bytes(0 - 1), "add", [1, 2]));
    print(once(bytes, granted(500)!.allowing_module_bytes(Array::length(bytes)), "add", [1, 2]));
  } else if case == "starve" || case == "queue" {
    // Four fibers call one spinning plugin, and with `starve` four more
    // each call a spinning plugin of their own; then, on other fibers, a
    // file is read and another plugin is called: how long each took.
    let spinning = load(bytes, granted(3000)!)!;
    let other_plugin = load(bytes, granted(500)!)!;
    let callers = if case == "starve" { 8 } else { 4 };
    let mut fibers: List<Fiber<Int, Never>> = List::Nil;
    let mut i = 0;
    while i < callers {
      let target = if i < 4 { spinning } else { load(bytes, granted(3000)!)! };
      fibers = List::Cons(Fiber::spawn(fn () => with { reads: FsRead::real(), plugins: PluginHost::real() } {
        let _ = attempt(fn () => call(target, "spin", List::Nil)!);
        0
      }), fibers);
      i = i + 1;
    };
    let reader = Fiber::spawn(fn () => with { clock: Clock::real(), reads: FsRead::real() } {
      clock.sleep(300);
      let began = clock.monotonic_millis();
      let size = match attempt(fn () => reads.read("modules/plug.wasm")!) { Result::Ok(b) => Array::length(b), Result::Err(_) => 0 - 1 };
      print("a file read took ${Int::to_string(clock.monotonic_millis() - began)} ms (${Int::to_string(size)} bytes)");
      0
    });
    let _ = reader.join()!;
    let caller = Fiber::spawn(fn () => with { clock: Clock::real(), reads: FsRead::real(), plugins: PluginHost::real() } {
      let began = clock.monotonic_millis();
      let said = shown(attempt(fn () => call(other_plugin, "add", [1, 2])!));
      print("another plugin's call took ${Int::to_string(clock.monotonic_millis() - began)} ms: ${said}");
      0
    });
    let _ = caller.join()!;
    let _ = join_all(fibers)!;
  } else if case == "detached" {
    // The plugin's scope ends while another fiber is in a call (5 s
    // deadline).
    let began = clock.monotonic_millis();
    let spawned = scoped(fn () => {
      let p = load(bytes, granted(5000)!)!;
      let f = Fiber::spawn(fn () => with { reads: FsRead::real(), plugins: PluginHost::real() } {
        let r = attempt(fn () => call(p, "spin", List::Nil)!);
        print("the detached call answered: ${shown(r)}");
        0
      });
      clock.sleep(100);
      f
    })!;
    let _ = spawned.join()!;
    print("the call ended ${Int::to_string(clock.monotonic_millis() - began)} ms after the load");
    while instances() > 0 && clock.monotonic_millis() - began < 30000 { clock.sleep(10) };
    print("no instance at ${Int::to_string(clock.monotonic_millis() - began)} ms");
  } else if case == "deadline" {
    let began = clock.monotonic_millis();
    print(once(bytes, granted(50)!, "spin", List::Nil));
    print("stopped after at least 50 ms: ${clock.monotonic_millis() - began >= 50}");
  } else if case == "memory" {
    print(once(bytes, Grant::limited(32 * 1024 * 1024, 5000), "hog", List::Nil));
  } else if case == "trap" {
    let plugin = load(bytes, granted(500)!)!;
    print(shown(attempt(fn () => call(plugin, "crash", List::Nil)!)));
    print("errors: [${errors(plugin)}]");
    print(shown(attempt(fn () => call(plugin, "add", [1, 2])!)));
  } else if case == "noexport" {
    print(once(bytes, granted(500)!, "nope", List::Nil));
  } else if case == "shape" {
    print(once(bytes, granted(500)!, "add", [1]));
  } else if case == "badargument" {
    print(once(bytes, granted(500)!, "add", ones(1001)));
  } else if case == "closed" {
    let plugin = scoped(fn () => load(bytes, granted(500)!)!)!;
    print(shown(attempt(fn () => call(plugin, "add", [1, 2])!)));
    print("output of a closed plugin: [${output(plugin)}]");
  } else if case == "badgrant" {
    print(once(bytes, Grant::limited(1000, 500), "add", [1, 2]));
    print(once(bytes, Grant::limited(1048576, 5), "add", [1, 2]));
    print(once(bytes, Grant::limited(1048576, 500).read("granted", "data/no-such-directory")!, "add", [1, 2]));
    print(once(bytes, Grant::limited(1048576, 500).read("../up", "data/granted")!, "add", [1, 2]));
  } else if case == "module" {
    print(once(bytes, Grant::limited(1048576, 500), "go", List::Nil));
  } else if case == "outofresources" {
    let mut said = "every load fit";
    let mut tries = 0;
    while tries < 64 {
      match attempt(fn () => load(bytes, Grant::limited(2 * 1024 * 1024 * 1024, 500))!) {
        Result::Ok(_) => tries = tries + 1,
        Result::Err(failure) => {
          said = Show::show(Raised::only(failure));
          tries = 64;
        },
      }
    };
    print(said);
  } else if case == "cancel" {
    let plugin = load(bytes, granted(60000)!)!;
    let began = clock.monotonic_millis();
    let answer = timeout(100, fn () => attempt(fn () => call(plugin, "spin", List::Nil)!));
    let took = clock.monotonic_millis() - began;
    let ended = match answer { Option::Some(_) => "answered", Option::None => "timed out" };
    print("${ended} after ${Int::to_string(took)} ms");
    print(shown(attempt(fn () => call(plugin, "add", [1, 2])!)));
  } else if case == "churn" {
    // Even rounds load a module whose start function never returns, so the
    // cancel lands in `load`; odd ones load one that spins when called, so
    // it lands in `call`.
    let before = instances();
    let mut round = 0;
    while round < 200 {
      let chosen = if round % 2 == 0 { other } else { bytes };
      let _ = timeout(1 + (round * 7) % 20, fn () => attempt(fn () => scoped(fn () =>
        call(load(chosen, Grant::limited(1048576, 60000))!, "go", List::Nil)!)!));
      round = round + 1;
    };
    print("instances before ${Int::to_string(before)}, after ${Int::to_string(instances())}");
  } else {
    print("no case ${case}");
  }
}

fn arg(args: List<String>, at: Int) -> String {
  let mut rest = args;
  let mut left = at;
  let mut found = "";
  let mut going = true;
  while going {
    match rest {
      List::Nil => going = false,
      List::Cons(first, more) => {
        if left == 0 { found = first; going = false } else { left = left - 1; rest = more };
      },
    }
  };
  found
}

fn file(path: String) -> Array<U8> with { reads: FsRead } raises IoError {
  if path == "" { Array::new(0, 0) } else { reads.read(path)! }
}

pub fn main() -> Int raises PluginError + IoError {
  let args = with { env: Env::real() } { env.arguments() };
  with { reads: FsRead::real(), plugins: PluginHost::real(), env: Env::real(), clock: Clock::real() } {
    let bytes = file(arg(args, 2))!;
    let other = file(arg(args, 3))!;
    scoped(fn () => run(arg(args, 1), bytes, other)!)!
  };
  0
}
"#;

/// The repository root.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").canonicalize().expect("the repository")
}

/// `path` as a TOML basic string, its separators written `/`.
///
/// **What this prevents: a Windows path read as escapes.** In a TOML basic
/// string `\` starts an escape, so `C:\Users\...` written as it displays is
/// refused before anything is checked. `/` is a separator on every
/// platform; the `\\?\` prefix `canonicalize` adds on Windows is dropped,
/// as it names the same path.
fn toml_path(path: &Path) -> String {
    let shown = path.display().to_string();
    let plain = shown.strip_prefix(r"\\?\").unwrap_or(&shown);
    format!("\"{}\"", plain.replace('\\', "/"))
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

/// Whether the wasm runtime is here to build a plugin with; as
/// `plugins.rs`'s `have_wasm_runtime`, refusing to skip on Linux CI.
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

/// The directory holding `libkhora_plugin_host.a`, built from this tree
/// once per test binary.
///
/// **A target directory of its own**, beside this one: `cargo test` holds
/// the lock on its own target directory while the tests run, so a build
/// there from inside a test would wait for itself. Release, as the archive
/// is published: a debug wasmtime takes seconds to compile each plugin. The
/// first run builds wasmtime, about seven minutes on three jobs; later runs
/// find it built.
fn archive_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let exe = PathBuf::from(env!("CARGO_BIN_EXE_khora"));
        let target = exe.parent().and_then(Path::parent).expect("the target directory").join("plugin-host-archive");
        let out = Command::new(env!("CARGO"))
            .args(["build", "-p", "khora-plugin-host", "--lib", "--release", "--target-dir"])
            .arg(&target)
            .current_dir(root())
            .output()
            .expect("could not run cargo");
        assert!(out.status.success(), "the archive builds:\n{}", String::from_utf8_lossy(&out.stderr));
        let dir = target.join("release");
        assert!(dir.join("libkhora_plugin_host.a").is_file(), "no archive in {}", dir.display());
        dir
    })
}

fn manifest(name: &str, rest: &str) -> String {
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n{rest}",
        khora_toolchain::RUNNING
    )
}

/// When `path` last changed, as text for a stamp.
fn changed(path: &Path) -> String {
    let when = std::fs::metadata(path).and_then(|m| m.modified()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    format!("{when:?}")
}

/// `build` run into `<target>/plugin-hosting/<name>/` once for every test
/// process that asks with the same `key`; the directory.
///
/// **Not a `OnceLock` alone**, because nextest runs each test in a process
/// of its own: that would build the host once per test, all at once. A lock
/// beside the directory makes the others wait for the first, and a stamp
/// holding `key` -- what the build was made from -- lets them, and later
/// runs, use what it left.
fn built_once(name: &str, key: &str, build: impl FnOnce(&Path)) -> PathBuf {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_khora"));
    let cache = exe.parent().and_then(Path::parent).expect("the target directory").join("plugin-hosting");
    std::fs::create_dir_all(&cache).expect("the build cache");
    let _held = Held::take(cache.join(format!("{name}.lock")));
    let dir = cache.join(name);
    let stamp = cache.join(format!("{name}.stamp"));
    if std::fs::read_to_string(&stamp).ok().as_deref() != Some(key) {
        let _ = std::fs::remove_file(&stamp);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a build directory");
        build(&dir);
        std::fs::write(&stamp, key).expect("the stamp");
    }
    dir
}

/// A lock across processes: a directory only one of them can create.
///
/// A directory and not `File::lock`, which is newer than this workspace's
/// minimum Rust. Removed when dropped, a panic included; one left behind by
/// a process that was killed is taken over once it is older than any build
/// here takes.
struct Held(PathBuf);

impl Held {
    fn take(path: PathBuf) -> Held {
        loop {
            match std::fs::create_dir(&path) {
                Ok(()) => return Held(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let meta = std::fs::symlink_metadata(&path).ok();
                    if meta.as_ref().is_some_and(|m| !m.is_dir()) {
                        // Not a lock this takes: something else made a file
                        // here. Out of the way, or this would wait forever.
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    let age = meta.and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok());
                    if age.is_some_and(|a| a > Duration::from_secs(30 * 60)) {
                        let _ = std::fs::remove_dir(&path);
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                Err(e) => panic!("{}: {e}", path.display()),
            }
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// The plugin, built once.
fn plugin() -> &'static Path {
    static PLUGIN_BUILT: OnceLock<PathBuf> = OnceLock::new();
    PLUGIN_BUILT.get_or_init(|| {
        let key = format!("{PLUGIN}\n{}", changed(Path::new(env!("CARGO_BIN_EXE_khora"))));
        let project = built_once("plug", &key, |project| {
            std::fs::create_dir_all(project.join("src")).expect("src/");
            std::fs::write(project.join("khora.toml"), manifest("plug", "")).expect("a manifest");
            std::fs::write(project.join("src").join("lib.kh"), PLUGIN).expect("the plugin");
            let (ok, out) = khora(project, &["build", ".", "--plugin", "--release"]);
            assert!(ok, "the plugin builds:\n{out}");
        });
        project.join("build").join("plug.wasm")
    })
}

/// The host program, built once, with a manifest that grants it `data/**`
/// and `modules/**` to read and nothing else.
fn host() -> &'static Path {
    static HOST_BUILT: OnceLock<PathBuf> = OnceLock::new();
    HOST_BUILT.get_or_init(|| {
        let package = root().join("packages").join("plugin-host");
        let archive = archive_dir();
        let key = format!(
            "{HOST}\n{}\n{}\n{}",
            changed(Path::new(env!("CARGO_BIN_EXE_khora"))),
            changed(&archive.join("libkhora_plugin_host.a")),
            changed(&package.join("src").join("host.kh")),
        );
        let project = built_once("host", &key, |project| {
            std::fs::create_dir_all(project.join("src")).expect("src/");
            let rest = format!(
                "\n[dependencies]\nplugin_host = {{ path = {} }}\n\n[build]\nlink = [\"khora_plugin_host\"]\nlink-search = [{}]\n\n[permissions]\nenv = [\"HOST_MODE\"]\n\n[permissions.fs]\nread = [\"data/**\", \"modules/**\"]\n",
                toml_path(&package),
                toml_path(archive),
            );
            std::fs::write(project.join("khora.toml"), manifest("host", &rest)).expect("a manifest");
            std::fs::write(project.join("src").join("main.kh"), HOST).expect("the host");
            let (ok, out) = khora(project, &["build", "."]);
            assert!(ok, "the host builds:\n{out}");
        });
        project.join("build").join("host")
    })
}

/// A directory to run the host in: `data/granted/doc.txt`, a `secret/`
/// beside `data/`, a `data/outlink` leading to it, and in `modules/` the
/// plugin and the hand-built modules the cases name.
fn work() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let at = tmp.path();
    std::fs::create_dir_all(at.join("data").join("granted")).expect("data/granted");
    std::fs::write(at.join("data").join("granted").join("doc.txt"), "the plugin may read this").expect("doc.txt");
    std::fs::create_dir_all(at.join("secret")).expect("secret/");
    std::fs::write(at.join("secret").join("key.txt"), "hunter2").expect("key.txt");
    #[cfg(unix)]
    std::os::unix::fs::symlink("../secret", at.join("data").join("outlink")).expect("outlink");
    let modules = at.join("modules");
    std::fs::create_dir_all(&modules).expect("modules/");
    std::fs::copy(plugin(), modules.join("plug.wasm")).expect("the plugin");
    let fixtures = root().join("packages").join("plugin-host").join("host").join("tests").join("wasm");
    for name in ["spin", "start_spin", "gib", "table_initial_2g"] {
        std::fs::copy(fixtures.join(format!("{name}.wasm")), modules.join(format!("{name}.wasm"))).expect("a fixture");
    }
    std::fs::write(modules.join("notwasm.bin"), "not a module").expect("notwasm.bin");
    std::fs::write(modules.join("refused.wasm"), importing_open()).expect("refused.wasm");
    std::fs::write(modules.join("hostrefused.wasm"), printing_past_memory()).expect("hostrefused.wasm");
    tmp
}

/// A module importing libc's `open`, which is not in the plugin world.
fn importing_open() -> Vec<u8> {
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    let sections: [(u8, Vec<u8>); 2] = [
        (1, vec![1, 0x60, 2, 0x7f, 0x7f, 1, 0x7f]),
        (2, [&[1u8, 3][..], b"env", &[4], b"open", &[0x00, 0x00]].concat()),
    ];
    for (id, body) in sections {
        bytes.push(id);
        bytes.push(body.len() as u8);
        bytes.extend(body);
    }
    bytes
}

/// A module whose `go` asks the host to print 16 bytes at `0x7fff0000`,
/// far past its one 64 KiB page.
fn printing_past_memory() -> Vec<u8> {
    let types = vec![2, 0x60, 3, 0x7f, 0x7f, 0x7f, 0, 0x60, 0, 1, 0x7e];
    let imports = [&[1u8, 3][..], b"env", &[16], b"khora_host_print", &[0x00, 0x00]].concat();
    let functions = vec![1, 1];
    let memory = vec![1, 0x00, 1];
    let exports = vec![2, 6, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0, 2, b'g', b'o', 0x00, 1];
    // i32.const 0x7fff0000, i32.const 16, i32.const 1, call 0, i64.const 0
    let body = vec![0, 0x41, 0x80, 0x80, 0xfc, 0xff, 0x07, 0x41, 0x10, 0x41, 0x01, 0x10, 0x00, 0x42, 0x00, 0x0b];
    let code = [&[1u8, body.len() as u8][..], &body].concat();
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    for (id, section) in [(1u8, types), (2, imports), (3, functions), (5, memory), (7, exports), (10, code)] {
        bytes.push(id);
        bytes.push(section.len() as u8);
        bytes.extend(section);
    }
    bytes
}

/// The two fiber backends every case runs on.
const BACKENDS: [&str; 2] = ["threads", "scheduler"];

/// Runs the host's `case` on `backend` against `modules` (relative to the
/// work directory): what it printed, and how long it took. Fails the test
/// on a non-zero exit, or on a run of more than a minute.
fn run(backend: &str, case: &str, modules: &[&str]) -> (String, Duration) {
    run_with(backend, case, modules, &Extra::default())
}

/// What a run needs besides the work directory [`work`] lays out.
#[derive(Default)]
struct Extra<'a> {
    /// An address-space limit, in bytes.
    limit: Option<u64>,
    /// Files to write into the work directory first, by relative path.
    files: Vec<(&'a str, Vec<u8>)>,
    /// Environment variables to run the host with.
    env: Vec<(&'a str, &'a str)>,
}

/// [`run`], with what `extra` adds.
fn run_with(backend: &str, case: &str, modules: &[&str], extra: &Extra) -> (String, Duration) {
    let work = work();
    for (path, bytes) in &extra.files {
        std::fs::write(work.path().join(path), bytes).expect("an extra file");
    }
    let host = host();
    let mut command = match extra.limit {
        Some(bytes) => {
            let mut c = Command::new("prlimit");
            c.arg(format!("--as={bytes}")).arg(host);
            c
        }
        None => Command::new(host),
    };
    command.arg(case).args(modules).current_dir(work.path()).env("KHORA_FIBERS", backend).env("HOST_MODE", "eager");
    command.envs(extra.env.iter().copied());
    let started = Instant::now();
    let mut child = command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().expect("the host runs");
    let deadline = started + Duration::from_secs(60);
    loop {
        if child.try_wait().expect("the host's status").is_some() {
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("`{case}` on {backend} ran past a minute");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let took = started.elapsed();
    let out = child.wait_with_output().expect("the host's output");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "`{case}` on {backend} exited {:?}:\n{text}{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    (text, took)
}

/// `case` on both backends, against the plugin, requiring each line of
/// `expected` in what it printed, in order.
fn prints(case: &str, expected: &[&str]) {
    prints_with(case, &["modules/plug.wasm"], expected);
}

fn prints_with(case: &str, modules: &[&str], expected: &[&str]) {
    if !have_wasm_runtime() {
        return;
    }
    for backend in BACKENDS {
        let (text, _) = run(backend, case, modules);
        let mut rest = text.as_str();
        for line in expected {
            let at = rest.find(line).unwrap_or_else(|| panic!("`{case}` on {backend}: no {line:?} in\n{text}"));
            rest = &rest[at + line.len()..];
        }
    }
}

/// **A call answers.** What this prevents: every refusal below passing
/// because nothing works at all.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_call_answers() {
    prints("add", &["ok 42"]);
}

/// **What a plugin prints is the host's to read**, once.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn what_a_plugin_prints_is_captured() {
    prints("output", &["ok 7", "output: [hello from the plugin\n]", "again: []"]);
}

/// **A granted file is read, and nothing else is**: not a file outside the
/// grant, not a variable the host did not show.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_granted_read_succeeds_and_another_is_refused() {
    prints("read", &["READ the plugin may read this", "refused Denied(secret.txt)", "GOT read-only", "refused Denied(HOME)"]);
}

/// **A host cannot grant what it does not hold.** What this prevents: a
/// program whose manifest grants it `data/**` handing a plugin `/etc`, or
/// `secret/` by `..` or by a link out of `data/`.
#[test]
#[cfg(unix)]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_host_cannot_grant_a_directory_it_does_not_hold() {
    prints(
        "held",
        &[
            "granted data/granted",
            "PluginError::NotHeld(/etc)",
            "PluginError::NotHeld(data/../secret)",
            "PluginError::NotHeld(data/outlink)",
        ],
    );
}

/// **A grant made around `Grant::read` is held to the manifest too.** What
/// this prevents: a host whose manifest grants it `data/**` handing a
/// plugin a link out of it by calling `read` under an `FsRead` handler of
/// its own that agrees to everything. The real host asks the manifest
/// again when it loads; the last line is the same program's ordinary
/// grant.
#[test]
#[cfg(unix)]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_grant_made_around_read_is_held_to_the_manifest() {
    prints("forged", &["PluginError::NotHeld(data/outlink)", "ok 3"]);
}

/// `source` as the `main.kh` of a program depending on `plugin_host`,
/// checked: whether `khora check` passed, and what it said.
fn checked_against_the_package(source: &str) -> (bool, String) {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let project = tmp.path().join("app");
    std::fs::create_dir_all(project.join("src")).expect("src/");
    let rest = format!(
        "\n[dependencies]\nplugin_host = {{ path = {} }}\n",
        toml_path(&root().join("packages").join("plugin-host"))
    );
    std::fs::write(project.join("khora.toml"), manifest("app", &rest)).expect("a manifest");
    std::fs::write(project.join("src").join("main.kh"), source).expect("main.kh");
    khora(&project, &["check", "."])
}

/// **A `Grant` cannot be written as a record, or changed by a record
/// update**, outside the package. What this prevents: a host handing a
/// plugin `secret/` or `/etc` without ever calling the builder that asks
/// whether it may -- the fields are the package's own, so the only grants
/// a program has came from `Grant::limited` and the steps after it.
#[test]
fn a_grant_cannot_be_written_as_a_record() {
    let source = r#"module app::main;

import std::core::{List};
import plugin_host::host::{Grant};

pub fn literal() -> Grant {
  { memory: 1048576, deadline: 500, most_bytes: 1048576, reads: List::Cons({ name: "x", dir: "/etc" }, List::Nil), variables: List::Nil }
}

pub fn updated() -> Grant {
  { ..Grant::limited(1048576, 500), reads: List::Cons({ name: "x", dir: "secret" }, List::Nil) }
}

pub fn main() -> Int { 0 }
"#;
    let (ok, out) = checked_against_the_package(source);
    assert!(!ok, "a Grant written as a record was accepted:\n{out}");
    assert_eq!(out.matches("cannot build `Grant` here").count(), 2, "{out}");
}

/// **A `Plugin` cannot be made from a number**, outside the package: there
/// is no `Plugin::numbered`, and the record's fields are the package's.
///
/// What this prevents: code holding only a `PluginHost` calling a plugin
/// another part of the program loaded under a grant it could not make.
#[test]
fn a_plugin_cannot_be_made_from_a_number() {
    let source = r#"module app::main;

import plugin_host::host::{Plugin};

pub fn by_constructor() -> Plugin {
  Plugin::numbered(2)
}

pub fn by_literal() -> Plugin {
  { number: 2, real: true }
}

pub fn main() -> Int { 0 }
"#;
    let (ok, out) = checked_against_the_package(source);
    assert!(!ok, "a Plugin made from a number was accepted:\n{out}");
    assert!(out.contains("numbered"), "the constructor was not the refusal:\n{out}");
    assert!(out.contains("cannot build `Plugin` here"), "{out}");
}

/// **A plugin the real host did not load is refused by it**: one a test's
/// handler makes with `Plugin::pretend`, whatever its number, is
/// `NotLoaded`, so the one way to make a `Plugin` from a number reaches no
/// plugin. The owner's own call answers, as the control.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_pretend_plugin_reaches_nothing_in_the_real_host() {
    prints(
        "forge",
        &["ok 0", "owner's number: 0", "stranger: 0 answered, last refusal PluginError::NotLoaded"],
    );
}

/// **A host passes on a variable only through its own `Env`**: one its
/// manifest's `[permissions] env` lists goes to the plugin with this
/// process's value; `HOME`, which the manifest does not list, is refused
/// while the grant is built.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_host_passes_on_only_a_variable_it_may_read() {
    prints("passenv", &["passed HOST_MODE=eager", "PluginError::NotHeld(HOME)"]);
}

/// **A call past its deadline is stopped**, not early.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_call_past_its_deadline_is_stopped() {
    prints("deadline", &["PluginError::Deadline", "stopped after at least 50 ms: true"]);
}

/// **A plugin allocating forever stops at its cap.**
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_plugin_is_stopped_at_its_memory_cap() {
    prints("memory", &["PluginError::MemoryLimit"]);
}

/// **A trap is an error with its sentence, and spends the instance.**
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_trap_is_an_error_with_its_sentence() {
    prints(
        "trap",
        &[
            "PluginError::Trapped(khora: index 7 is outside an array of 3",
            "errors: [khora: index 7 is outside an array of 3",
            "PluginError::Spent",
        ],
    );
}

/// **The call refusals**: no such export, the wrong number of arguments,
/// more arguments than the host reads, a plugin already closed.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_call_the_host_cannot_make_is_refused() {
    prints("noexport", &["PluginError::NoSuchExport(nope)"]);
    prints("shape", &["PluginError::WrongShape(`add` takes 2 argument(s) and was given 1)"]);
    prints("badargument", &["PluginError::BadArgument"]);
    prints("closed", &["PluginError::Closed", "output of a closed plugin: []"]);
}

/// **A grant the host cannot enforce is refused**: memory under a page, a
/// deadline under a tick, a directory that is not there, a name that is
/// not one segment.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_grant_the_host_cannot_enforce_is_refused() {
    prints(
        "badgrant",
        &[
            "PluginError::BadGrant(a memory cap of 1000 bytes is less than one 64 KiB page)",
            "PluginError::BadGrant(a deadline of 5ms is shorter than the 10ms it is checked on)",
            "PluginError::BadGrant(",
            "PluginError::BadGrant(`../up` is not one plain path segment)",
        ],
    );
}

/// **A module the host will not run is refused before any of it runs**:
/// not WebAssembly, an import outside the world, a table past the limit;
/// and a host call past the plugin's memory is refused when it is made.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_module_the_host_will_not_run_is_refused() {
    prints_with("module", &["modules/notwasm.bin"], &["PluginError::NotAModule("]);
    prints_with("module", &["modules/refused.wasm"], &["PluginError::Refused(`env.open` is not in the plugin world)"]);
    prints_with("module", &["modules/table_initial_2g.wasm"], &["PluginError::TableLimit"]);
    prints_with("module", &["modules/hostrefused.wasm"], &["PluginError::HostRefused(plugin passed memory it does not have"]);
}

/// **Address space this process cannot give is `OutOfResources`**, not a
/// crash: loads of a module with a 1 GiB memory under a 4 GiB limit.
#[test]
#[cfg(target_os = "linux")]
fn running_out_of_address_space_is_an_error() {
    if !have_wasm_runtime() {
        return;
    }
    for backend in BACKENDS {
        let (text, _) = run_with(backend, "outofresources", &["modules/gib.wasm"], &Extra { limit: Some(4 << 30), ..Extra::default() });
        assert!(text.contains("PluginError::OutOfResources("), "on {backend}:\n{text}");
    }
}

/// **Canceling the caller stops the plugin.** What this prevents: a fiber
/// canceled mid-call waiting out a plugin's deadline -- 60 s here -- or
/// leaving it running. Canceled at 100 ms; the whole wait, cancel included,
/// is allowed 600 ms on a loaded machine, against the 60 s it would be.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn canceling_the_caller_stops_the_plugin() {
    if !have_wasm_runtime() {
        return;
    }
    for backend in BACKENDS {
        let (text, _) = run(backend, "cancel", &["modules/plug.wasm"]);
        let took: u64 = text
            .lines()
            .find_map(|l| l.strip_prefix("timed out after ")?.strip_suffix(" ms")?.parse().ok())
            .unwrap_or_else(|| panic!("on {backend}, the call was not canceled:\n{text}"));
        assert!(took < 600, "on {backend}, the canceled call ended {took} ms after it began:\n{text}");
        assert!(text.contains("PluginError::Spent"), "on {backend}, the stopped instance is spent:\n{text}");
        eprintln!("{backend}: canceled at 100 ms, ended at {took} ms");
    }
}

/// `n` as LEB128, as WebAssembly writes a length.
fn leb(mut n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// A valid module slow to compile: `functions` functions, each `7` plus a
/// chain of `ops` additions of `1`, and an export `go` answering 7.
fn costly_module(functions: usize, ops: usize) -> Vec<u8> {
    let section = |id: u8, body: Vec<u8>| [vec![id], leb(body.len()), body].concat();
    let types = [leb(1), vec![0x60, 0x00, 0x01, 0x7e]].concat();
    let funcs = [leb(functions), vec![0; functions]].concat();
    let export = [leb(1), leb(2), b"go".to_vec(), vec![0x00], leb(0)].concat();
    let mut chain = vec![0x42, 0x07];
    for _ in 0..ops {
        chain.extend([0x42, 0x01, 0x7c]);
    }
    chain.push(0x0b);
    let body = [leb(0), chain].concat();
    let one = [leb(body.len()), body].concat();
    let mut code = leb(functions);
    for _ in 0..functions {
        code.extend(&one);
    }
    [b"\0asm\x01\0\0\0".to_vec(), section(1, types), section(3, funcs), section(7, export), section(10, code)].concat()
}

/// The number between `before` and `after` on the first line of `text`
/// that has both.
fn number_in(text: &str, before: &str, after: &str) -> Option<u64> {
    text.lines().find_map(|l| l.split(before).nth(1)?.split(after).next()?.trim().parse().ok())
}

/// **A canceled load returns at once, even while compiling**, and the next
/// load is not stuck behind more than the compile it left. What this
/// prevents: a fiber canceled during a load waiting out a compilation
/// nothing can interrupt -- 51 to 83 s for a 30 MB module. A 4.5 MB module
/// slow to compile, canceled at 50 ms: the cancel must land within a
/// second on a loaded machine; the small load after it answers once the
/// abandoned compile is done, which this prints and does not bound.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_canceled_load_returns_while_its_compile_runs_on() {
    if !have_wasm_runtime() {
        return;
    }
    for backend in BACKENDS {
        let extra = Extra { files: vec![("modules/costly.wasm", costly_module(300, 5000))], ..Extra::default() };
        let (text, _) = run_with(backend, "cancelload", &["modules/plug.wasm", "modules/costly.wasm"], &extra);
        let took = number_in(&text, "the canceled load came back after ", " ms").unwrap_or_else(|| panic!("on {backend}, the load never came back:\n{text}"));
        assert!(
            text.contains("ms: PluginError::Stopped") || text.contains("ms: timed out"),
            "on {backend}, the load was not canceled:\n{text}"
        );
        assert!(took < 1000, "on {backend}, the canceled load ended {took} ms after it began:\n{text}");
        assert!(text.contains("ok 3"), "on {backend}, the next load did not answer:\n{text}");
        let next = number_in(&text, "the next load answered after ", " ms").expect("the next load's time");
        eprintln!("{backend}: canceled at 50 ms, back at {took} ms; the next load answered {next} ms later");
    }
}

/// **A module past the grant's cap is refused before it is compiled**, as
/// `TooLarge`; a cap outside 1 byte to 256 MiB is `BadGrant`; a cap of
/// exactly the module's size lets it load.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_module_past_its_cap_is_refused_before_compiling() {
    if !have_wasm_runtime() {
        return;
    }
    let size = std::fs::metadata(plugin()).expect("the plugin").len();
    let oversized = vec![0u8; (16 << 20) + 1];
    for backend in BACKENDS {
        let extra = Extra { files: vec![("modules/oversized.bin", oversized.clone())], ..Extra::default() };
        let (text, _) = run_with(backend, "toolarge", &["modules/plug.wasm", "modules/oversized.bin"], &extra);
        let mut rest = text.as_str();
        for line in [
            "PluginError::TooLarge(16777217, 16777216)".to_string(),
            format!("PluginError::TooLarge({size}, 1000)"),
            "PluginError::BadGrant(a module cap of -1 bytes".to_string(),
            "ok 3".to_string(),
        ] {
            let at = rest.find(&line).unwrap_or_else(|| panic!("on {backend}: no {line:?} in\n{text}"));
            rest = &rest[at + line.len()..];
        }
    }
}

/// **Plugin calls do not hold the threads file reads use, and callers
/// waiting for a busy plugin hold no thread at all.** What this prevents:
/// plugin calls on the shared pool at four threads holding a file read on
/// another fiber for the plugins' deadline (2.8 s against 7 ms), and four
/// callers queued on one plugin holding four call threads, so another
/// plugin's call waited as long. First four callers on one spinning plugin
/// and four on spinning plugins of their own, with the shared pool at four
/// threads; then the four on one plugin alone, with two call threads. The
/// read and the other call must each answer within a second.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn waiting_callers_starve_neither_file_reads_nor_other_plugins() {
    if !have_wasm_runtime() {
        return;
    }
    for backend in BACKENDS {
        for (case, threads) in [("starve", "64"), ("queue", "2")] {
            let extra = Extra { env: vec![("KHORA_BLOCKING_THREADS", "4"), ("KHORA_PLUGIN_CALL_THREADS", threads)], ..Extra::default() };
            let (text, _) = run_with(backend, case, &["modules/plug.wasm"], &extra);
            let read = number_in(&text, "a file read took ", " ms").unwrap_or_else(|| panic!("on {backend}, no read:\n{text}"));
            let call = number_in(&text, "another plugin's call took ", " ms").unwrap_or_else(|| panic!("on {backend}, no call:\n{text}"));
            assert!(text.contains("another plugin's call took") && text.contains(": ok 3"), "on {backend}:\n{text}");
            assert!(read < 1000, "on {backend}, {case}: a file read waited {read} ms behind plugin calls:\n{text}");
            assert!(call < 1000, "on {backend}, {case}: another plugin's call waited {call} ms:\n{text}");
            eprintln!("{backend}, {case}: a file read took {read} ms, another plugin's call {call} ms");
        }
    }
}

/// **A plugin's scope ending stops a call another fiber is making on it**,
/// which raises `Closed`, and the instance goes. What this prevents: the
/// call running to its 5 s deadline -- a minute's CPU for a 60 s grant --
/// after the scope that owned the plugin is gone.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn a_plugin_closed_under_a_call_stops_it() {
    if !have_wasm_runtime() {
        return;
    }
    for backend in BACKENDS {
        let (text, _) = run(backend, "detached", &["modules/plug.wasm"]);
        assert!(text.contains("the detached call answered: PluginError::Closed"), "on {backend}:\n{text}");
        let ended = number_in(&text, "the call ended ", " ms").expect("when the call ended");
        let gone = number_in(&text, "no instance at ", " ms").expect("when the instance went");
        assert!(ended < 2000 && gone < 2000, "on {backend}, the call ran on after its plugin closed:\n{text}");
        eprintln!("{backend}: closed at ~100 ms; the call ended at {ended} ms, the instance gone at {gone} ms");
    }
}

/// **200 canceled loads and calls leave no instance behind.** Half are
/// canceled in `load`, in a start function that never returns; half in
/// `call`, spinning.
///
/// **Four runs per backend**, because a leak here is a race with where
/// the cancel lands: a job made before a stop point and left unreleased
/// leaked an instance in 19 of 32 single runs, so one run per backend let
/// it through about one time in six, and eight about one in a thousand.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn canceled_loads_and_calls_leave_no_instance() {
    for _ in 0..4 {
        prints_with("churn", &["modules/spin.wasm", "modules/start_spin.wasm"], &["instances before 0, after 0"]);
    }
}

/// **The host program on the Plugins page prints what the page says.** The
/// page's checker cannot load a package, so this holds the example to it:
/// the plugin and the host are taken from the page, built, and run.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "builds a plugin, which needs the wasm32 khora-rt that only Linux CI builds")]
fn the_documented_host_runs_as_documented() {
    if !have_wasm_runtime() {
        return;
    }
    let page = std::fs::read_to_string(root().join("website/content/docs/deployment/plugins.md")).expect("the page");
    let block = |after: &str| -> String {
        let from = page.find(after).unwrap_or_else(|| panic!("no {after:?} on the page"));
        let rest = &page[from..];
        let open = rest.find("```khora\n").expect("a khora block") + "```khora\n".len();
        let close = rest[open..].find("\n```").expect("the block's end");
        rest[open..open + close + 1].to_string()
    };
    let plugin_source = block("A plugin is a library package.");
    assert!(plugin_source.starts_with("module price::lib;"), "{plugin_source}");
    let host_source = block("plugin_hosting::the_documented_host_runs_as_documented");
    assert!(page.contains("It prints `price: 21`."), "the page says what it prints");

    let tmp = tempfile::tempdir().expect("a temporary directory");
    let plugin = tmp.path().join("price");
    std::fs::create_dir_all(plugin.join("src")).expect("src/");
    std::fs::write(plugin.join("khora.toml"), manifest("price", "")).expect("a manifest");
    std::fs::write(plugin.join("src").join("lib.kh"), plugin_source).expect("the plugin");
    let (ok, out) = khora(&plugin, &["build", ".", "--plugin", "--release"]);
    assert!(ok, "{out}");

    let shop = tmp.path().join("shop");
    std::fs::create_dir_all(shop.join("src")).expect("src/");
    std::fs::create_dir_all(shop.join("plugins").join("config")).expect("plugins/config");
    std::fs::copy(plugin.join("build").join("price.wasm"), shop.join("plugins").join("price.wasm")).expect("the plugin");
    let rest = format!(
        "\n[dependencies]\nplugin_host = {{ path = {} }}\n\n[build]\nlink = [\"khora_plugin_host\"]\nlink-search = [{}]\n",
        toml_path(&root().join("packages").join("plugin-host")),
        toml_path(archive_dir()),
    );
    std::fs::write(shop.join("khora.toml"), manifest("shop", &rest)).expect("a manifest");
    std::fs::write(shop.join("src").join("main.kh"), host_source).expect("the host");
    let (ok, out) = khora(&shop, &["build", "."]);
    assert!(ok, "{out}");
    let ran = Command::new(shop.join("build").join("shop")).current_dir(&shop).output().expect("the host runs");
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    assert_eq!(String::from_utf8_lossy(&ran.stdout).trim(), "price: 21");
}

/// **A non-hosting program pays nothing**: a program that does not depend
/// on `plugin_host` builds and links with no archive in reach, so nothing
/// of wasmtime is in it.
#[test]
fn a_program_that_hosts_nothing_links_nothing_of_wasmtime() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let project = tmp.path().join("plain");
    std::fs::create_dir_all(project.join("src")).expect("src/");
    std::fs::write(project.join("khora.toml"), manifest("plain", "")).expect("a manifest");
    std::fs::write(
        project.join("src").join("main.kh"),
        "module plain::main;\n\nimport std::core::{print};\n\npub fn main() -> Int { print(\"hi\"); 0 }\n",
    )
    .expect("main.kh");
    let (ok, out) = khora(&project, &["build", "."]);
    assert!(ok, "{out}");
    let binary = std::fs::read(project.join("build").join(format!("plain{}", std::env::consts::EXE_SUFFIX))).expect("the binary");
    let needle = b"kplugin_";
    assert!(!binary.windows(needle.len()).any(|w| w == needle), "a plain program carries plugin-host symbols");
}
