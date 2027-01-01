//! Assembling one LLVM module, and turning it into an executable.
//!
//! This owns everything that is per *module* — the runtime declarations, the
//! variant tag assignment, the function table, the per-type `drop_fields`
//! routines and the C entry point. Per *function* lowering lives in
//! [`crate::lower`].
//!
//! # Symbol names
//!
//! Khora functions are emitted as `kh$<module>$<name>` — `kh$std$fs$close`.
//! Two reasons for the prefix, both load-bearing:
//!
//! - Khora's `main` is not C's `main`. The executable needs a C `main`
//!   returning `i32`, and it calls the Khora one, so the two cannot share a
//!   symbol.
//! - An unprefixed name would collide with the C library the executable links
//!   against — a Khora `fn read` or `fn open` quietly becoming someone else's.
//!
//! `$` is legal in COFF and ELF symbols and is not something a C library
//! exports, which makes the prefix collision-proof from both directions.
//!
//! # Functions declared without a body
//!
//! `docs/errata.md` #5 makes a function's body optional, so `fn print(v: Int);`
//! is a declaration with no definition. Those are treated as **externs** and
//! called by their unmangled C symbol, which is what makes the runtime reachable
//! from Khora source at all. `print` is the exception: an intrinsic dispatched
//! on its argument type, since there is no prelude to declare three
//! differently-typed printers.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::{
    CodeModel, FileType, InitializationConfig, RelocMode, Target, TargetMachine,
    TargetTriple,
};
use inkwell::types::{BasicMetadataTypeEnum, BasicType, BasicTypeEnum, FunctionType};
use inkwell::values::{BasicMetadataValueEnum,BasicValueEnum, FunctionValue, PointerValue};
use inkwell::{AddressSpace, OptimizationLevel};

use khora_db::{Db, SourceFile, SourceRoot};
use khora_hir::HirError;
use khora_perceus::is_boxed;
use khora_types::{Signature, Type, TypeMap, VariantInfo};
use text_size::TextRange;

use crate::runtime::{self, Runtime};
use crate::staging::Staging;
use crate::toolchain;
use crate::toolchain::Profile;

/// Why a build stopped, and where.
///
/// **What the file prevents: an error shown in a file it is not in.** A build
/// is whole-program, so a range alone could be an offset into any source in
/// it, and `khora build` drew every one of these in whichever file sorted
/// first: a mistake in `main.kh` was reported on a blank line of
/// `std/clock_native.kh`. The front end's `HirError` needs no file because
/// whoever asks for one asks about a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildError {
    /// What to tell whoever wrote the program.
    pub message: String,
    /// The offending source, or empty where there is no file.
    pub range: TextRange,
    /// The file `range` is in. `None` for what belongs to no file: a missing
    /// `main`, LLVM, the linker.
    pub file: Option<SourceFile>,
}

impl BuildError {
    /// An error the front end reported in `file`.
    fn in_file(file: SourceFile, error: &HirError) -> BuildError {
        BuildError { message: error.message.clone(), range: error.range, file: Some(file) }
    }
}

/// CPU and feature set to generate for.
///
/// Deliberately generic rather than the host's, matching `spike.rs`. §6.1
/// requires bit-for-bit reproducible builds, which host-specific instruction
/// selection would break — CPU tuning belongs behind an explicit target flag,
/// never a silent default.
const CPU: &str = "generic";
const FEATURES: &str = "";

/// Compiles one file to a native executable at `out`.
///
/// Type checking comes first and is absolute: anything `khora_types::diagnostics`
/// reports is returned and nothing is emitted. Every stage below assumes a
/// well-typed program and would otherwise turn a type error into a
/// miscompilation.
///
/// The same errors are how the backend reports what it cannot lower, carrying
/// the source range of the offending expression and the file it is in. Failures
/// in LLVM or the linker have neither.
///
/// # What it writes
///
/// The executable at `out`, and the object it was linked from at `out` with
/// `.o` appended. The object is kept, because disassembling it is the first
/// thing anyone does when a generated program misbehaves. `KHORA_EMIT_LLVM`
/// also writes the module as `.ll`, *before* verification, so one that fails to
/// verify can still be read.
///
/// # What it needs on disk
///
/// `clang` under `LLVM_SYS_221_PREFIX`, and `khora-rt`'s static archive, which
/// [`crate::toolchain::runtime_archive`] locates. A missing archive is an error
/// naming the command that produces it, not a link failure full of undefined
/// symbols from Rust's `std`.
pub fn compile(db: &dyn Db, root: SourceRoot, out: &Path) -> Result<(), Vec<BuildError>> {
    compile_with(db, root, out, Profile::from_env())
}

/// [`compile`], for a caller that knows which profile it wants.
///
/// The plain [`compile`] reads `KHORA_PROFILE`, which is what a build reached
/// from a test or an editor should do. `khora build --release` has been *told*,
/// and telling is not the same as arranging for a variable to be read later —
/// the linker asks the same question, and it has to get the same answer.
pub fn compile_with(
    db: &dyn Db,
    root: SourceRoot,
    out: &Path,
    profile: Profile,
) -> Result<(), Vec<BuildError>> {
    build(db, root, out, Entry::Main, Stop::AtExecutable, profile, None)
}

/// Compiles the program's `pub extern fn`s into a shared library.
///
/// No `main`, and **never single-threaded**: the host decides which of its
/// threads calls in, so reference counting has to be atomic whether or not
/// this program can spawn a fiber of its own. That falls out of `Entry`
/// rather than being asserted here, and `build` says so where it decides.
///
/// A C header is written beside `out`, from the same signatures the checker
/// validated — generated rather than written, because a header that can drift
/// from its source is a header that will.
pub fn compile_library(db: &dyn Db, root: SourceRoot, out: &Path) -> Result<(), Vec<BuildError>> {
    compile_library_with(db, root, out, Profile::from_env())
}

/// [`compile_library`], for a caller that knows which profile it wants.
pub fn compile_library_with(
    db: &dyn Db,
    root: SourceRoot,
    out: &Path,
    profile: Profile,
) -> Result<(), Vec<BuildError>> {
    build(db, root, out, Entry::Library, Stop::AtExecutable, profile, None)
}

/// Generates and verifies a module, and stops before writing anything.
///
/// For checking that code generation works for a platform this host cannot
/// link for. Which `std` files a build selects is a per-target decision, so a
/// bug can live in a combination of modules that only one platform compiles --
/// `std::fs` and `socket_linux.kh` both declare `close`, and
/// `socket_windows.kh` does not, which hid a symbol collision from everyone
/// working on Windows until CI ran on a Mac.
///
/// Set `KHORA_TARGET` to choose the target. Verification is genuinely the last
/// portable step: an unresolved symbol or a wrong calling convention still
/// needs the real platform, and CI still builds on all three.
pub fn verify_for_target(db: &dyn Db, root: SourceRoot) -> Result<(), Vec<BuildError>> {
    build(db, root, Path::new("verify-only"), Entry::Main, Stop::AtVerification, Profile::from_env(), None)
}

/// Compiles and links every concrete function in the program, whether or not
/// `main` reaches it.
///
/// **What this prevents: a `std` function that cannot link going unnoticed.**
/// A build emits only what its entry points reach, so an `extern fn` in `std`
/// naming a symbol the runtime archive lacks fails only a program that calls
/// it, and none of the suite may. This links all of `std` against the runtime
/// the way every build did when every concrete function was a root, so the
/// suite fails at once instead.
///
/// For the host only: linking needs the target's libraries. Debug profile,
/// because what is checked is that each symbol resolves, not how fast the
/// result runs.
pub fn link_everything(db: &dyn Db, root: SourceRoot, out: &Path) -> Result<(), Vec<BuildError>> {
    build(db, root, out, Entry::Main, Stop::EverythingLinked, Profile::Debug, None)
}

/// Compiles the program's *tests* to an executable that runs them.
///
/// The same program, with a different entry point: instead of calling `main`,
/// it registers every `test` block and hands them to the runner, which gives
/// each one a fiber of its own. Everything else — the same monomorphization,
/// the same lowering — is shared, because a test body is a function body.
pub fn compile_tests(db: &dyn Db, root: SourceRoot, out: &Path) -> Result<(), Vec<BuildError>> {
    build(db, root, out, Entry::Tests, Stop::AtExecutable, Profile::from_env(), None)
}

/// [`compile_tests`], running only the `test` blocks written in `own`.
///
/// **What this prevents: a dependency's tests running under somebody else's
/// manifest.** A dependency's files are in the compilation because the
/// package uses its code, and its `test` blocks came along with them. They
/// then ran with the *dependent's* `[permissions]` compiled in, so whether a
/// library's suite passed depended on who was testing it: `postgres`'s own
/// wire tests dial loopback, and under a service granted only its database
/// port they were refused and then waited for ever on the accept. `khora
/// test` of a package means that package's tests, as `khora check` lints
/// only that package's files. The dependency's suite is `khora test` in the
/// dependency, under its own manifest.
///
/// What it costs: nothing a dependent could rely on. A dependency's tests
/// still run, in their own package; they are no longer also part of every
/// dependent's run, which made each dependent's suite slower and repeated.
pub fn compile_tests_of(
    db: &dyn Db,
    root: SourceRoot,
    out: &Path,
    own: &[SourceFile],
) -> Result<(), Vec<BuildError>> {
    build(db, root, out, Entry::Tests, Stop::AtExecutable, Profile::from_env(), Some(own))
}

/// Compiles the program's `bench` blocks to an executable that times them.
///
/// A third entry point rather than a flag on the test one, because a build
/// containing both would register each block with a harness that then has to
/// decide which it is — and the decision already exists, in
/// `khora_hir::TestKind`, at compile time.
pub fn compile_benches(db: &dyn Db, root: SourceRoot, out: &Path) -> Result<(), Vec<BuildError>> {
    build(db, root, out, Entry::Benches, Stop::AtExecutable, Profile::from_env(), None)
}

/// [`compile_benches`], timing only the `bench` blocks written in `own`, for
/// the reason [`compile_tests_of`] runs only a package's own tests.
pub fn compile_benches_of(
    db: &dyn Db,
    root: SourceRoot,
    out: &Path,
    own: &[SourceFile],
) -> Result<(), Vec<BuildError>> {
    build(db, root, out, Entry::Benches, Stop::AtExecutable, Profile::from_env(), Some(own))
}

/// How far to take a build.
///
/// Verification is the last step that is the same on every platform. Writing an
/// object needs a target machine that can encode for the target, and linking
/// needs that target's libraries -- so a host can check another platform's code
/// generation but cannot produce a program from it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Verify, write the object, link the executable.
    AtExecutable,
    /// Verify the module and stop. See [`crate::verify_for_target`].
    AtVerification,
    /// Link an executable of every concrete function, reached or not. See
    /// [`crate::link_everything`].
    EverythingLinked,
}

/// Which entry point an executable gets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// Call `main`, and its result is the exit status.
    Main,
    /// Run every test, and whether they all passed is the exit status.
    Tests,
    /// Time every `bench` block and report the distribution.
    Benches,
    /// No entry point at all: a shared library whose `pub extern fn`s are
    /// the only way in. `docs/design/c-export.md`.
    Library,
}

// One module per backend responsibility. This was 2,306 lines in one file, and
// its banners had the same problem the rest of the crate's did — an empty
// "Drop glue" heading immediately followed by "Closures", with the glue filed
// under the latter. Roadmap 9.6.2.
//
// Rust lets an inherent impl be split across modules of one crate, so each file
// opens `impl<'ctx> Backend<'ctx>` again. The struct, `new`, `error`, `finish`
// and the small predicates other modules ask about stay here.
mod closures;
mod counts;
pub(crate) mod can_stop;
mod driver;
mod entry;
mod exports;
mod functions;
mod glue;
mod handoff;
mod inline;
mod plugin;
use inline::Adjust;
pub(crate) mod header;
pub(crate) mod raised;
mod shims;
mod statics;
mod thunks;
mod types;

use driver::build;

// `foreign_obstacle` and `foreign_signature_obstacle` moved to `khora-types`
// when the export surface needed them: what may cross the C ABI is a fact
// about types, and the *checker* has to report it now that a function can be
// exported. Reached here through the re-export below.
pub(crate) use khora_types::{can_raise, foreign_signature_obstacle};

/// The capabilities a signature requires, in the order they are passed.
///
/// Sorted by label, which `Type::row` already guarantees, so the caller and
/// the callee agree on the order without it being recorded anywhere.
pub(crate) fn evidence_of(signature: &Signature) -> Vec<(String, Type)> {
    match &signature.requires {
        Type::Row { fields, .. } => fields.clone(),
        _ => Vec::new(),
    }
}

/// A type as it appears in a generated symbol name.
fn mangle_type(ty: &Type) -> String {
    ty.to_string().replace(['<', '>', '(', ')', ',', ' '], "$").replace("$$", "$")
}

/// The tag an adapter closure carries. Far above any real closure site, so the
/// shared `drop_fields` switch never has a case for it — which is right, since
/// an adapter captures nothing.
pub(crate) const CLOSURE_ADAPTER_TAG: u64 = u32::MAX as u64;

/// A closure's field 0 is its function pointer; captures start after it.
pub(crate) const CLOSURE_CAPTURE_BASE: usize = 1;

/// Everything shared by every function in the module under construction.
pub(crate) struct Backend<'ctx> {
    /// Whether this program can ever have two threads.
    ///
    /// False when nothing reachable mentions `Fiber::spawn`, which is the only
    /// way a Khora program creates a thread. Reference counting is then plain
    /// arithmetic rather than a pair of atomics — worth 7% of an HTTP parse and
    /// 10% of a browser's, and it is D10's escape analysis in the degenerate
    /// case where there is only one fiber to escape from.
    ///
    /// **The generated `main` tells the runtime**, which aborts if a spawn ever
    /// happens anyway. Being wrong here is a data race rather than a crash, and
    /// a data race in a reference count is memory corruption a long way from
    /// its cause, so it is worth one branch on a call that starts a thread to
    /// turn it into a message. `docs/design/reuse.md` §4.
    pub single_threaded: bool,
    /// Whether every count of a local object also calls the owner check.
    ///
    /// **What this finds: a runtime entry that published a value without
    /// marking it shared.** The object then reaches a second fiber with its
    /// maker's id still in the count word, and the first count there traps
    /// naming both fibers. Debug builds of a program with threads only. The
    /// check runs beside the count, which is atomic unless
    /// [`Self::local_counts`] made a local object's count plain; then the
    /// check is what sees a missed mark before the heap does. It costs a
    /// call per count, which is why release has none.
    pub check_owners: bool,
    /// Whether a count of an object with neither flag bit set is plain.
    ///
    /// **Set only in a program with threads, and only by
    /// `KHORA_RC_LOCAL=1`** ([`crate::local_counts_enabled`]). A program with
    /// none is [`Self::single_threaded`] and already counts everything plain.
    /// See `backend/counts.rs` for what it rests on: every runtime entry that
    /// publishes a value marks it shared first.
    pub local_counts: bool,
    /// Khora functions that keep their plain return, because
    /// [`can_stop`] found no cancellation point they can reach.
    ///
    /// **Every other infallible Khora function returns `{ which, answer }`**,
    /// so a cancellation has a way out of it whatever its `raises` row says.
    /// Getting this set wrong in the small direction is a miscompile: a caller
    /// reading a pair as a value. So it is filled once, before anything is
    /// declared, and nothing edits it afterwards.
    pub(crate) untagged: HashSet<String>,
    /// Functions that poll when they are entered: members of a named call
    /// cycle, and every function that calls through a function value.
    ///
    /// **Recursion is a loop with no back-edge**, and recursion through a
    /// closure or a function-typed field is invisible to the named call
    /// graph -- `k.f(k, n - 1)` inside `walk` never names `walk`. Such a cycle
    /// ran 28 s after a cancel and then reported that it had not been stopped.
    /// Every cycle the call graph cannot see passes through an indirect call,
    /// and the body holding that call is in the cycle, so polling at the entry
    /// of every body that makes one puts a cancellation point on every trip
    /// round it. What it costs is one poll -- a load and a branch -- per call
    /// of such a function.
    pub(crate) poll_at_entry: HashSet<String>,
    /// Functions whose own body, lambdas included, calls through a function
    /// value. A lambda lifted out of one of these polls when it is entered,
    /// for the reason [`Self::poll_at_entry`] gives: a lambda that calls
    /// itself through its own binding is the same invisible cycle.
    ///
    /// **Every such lambda polls, finalizers included.** An entry poll asks
    /// `khora_entry_canceled`, which answers 0 while a finalizer is running,
    /// so a finalizer under `Fiber::abort` is not stopped by its own entry
    /// poll, by a wrapper's (`acquire`'s `fn () => release(value)`), or by
    /// the entry poll of anything it calls. It stops at the first back-edge,
    /// `!` or blocking wait in the code it runs. Outside a finalizer the
    /// entry poll stops a canceled fiber as any cancellation point does.
    pub(crate) lambdas_poll_in: HashSet<String>,
    /// The specializations of `std::core::acquire`, entered with no poll. Each
    /// takes the hold on the `Scope` handler's entry poll when it is entered
    /// and gives it back on every way out (`Cleanup::AcquireHold`), so a
    /// handler unwound by a stop cannot leave the hold standing behind it.
    /// Never one that polls on entry: its own poll would take its hold.
    pub(crate) acquire_holds: HashSet<String>,
    /// Which types are held inline rather than behind a header.
    ///
    /// Whole-program, because it is a property of a type's declaration and
    /// every module has to agree: two files disagreeing about whether a `Step`
    /// is a pointer would pass one to a function expecting the other.
    pub(crate) unboxed: std::rc::Rc<khora_types::unboxed::Unboxed>,
    /// The target's layout, kept because field offsets are computed from it.
    ///
    /// **Asking LLVM how wide a value is, rather than deriving it.** An
    /// object's field slots are spaced by the width of what they hold, and a
    /// second answer to "how wide is this" is a second answer that can be
    /// wrong -- so the one that decides the aggregate decides the spacing too.
    pub(crate) target_data: inkwell::targets::TargetData,
    pub ctx: &'ctx Context,
    pub module: Module<'ctx>,
    pub builder: Builder<'ctx>,
    /// The bare C names this module publishes, for a linker that has to be
    /// told each one. See [`crate::toolchain`] on why `--export-dynamic` is
    /// the wrong answer on a platform with a size limit.
    pub(crate) c_exports: Vec<String>,
    /// DWARF line tables, or `None` when `KHORA_DEBUG=0`. See [`crate::debug`].
    pub(crate) debug: Option<crate::debug::Debug<'ctx>>,
    /// The text of the file whose body is being emitted.
    ///
    /// **Kept whatever the profile is**, which is the point. `enter_debug_scope`
    /// already reads this text and hands it to the debug builder, and returns
    /// early when there is no debug information to build — so a release build
    /// had the file in hand and threw it away. An `assert` needs one number out
    /// of it, and needs it in both profiles.
    ///
    /// Empty when nothing is being emitted, and between bodies.
    pub(crate) source: String,
    /// The path of that file, as the build was given it. For an `assert` to
    /// name, in a release build too, which has no line tables to ask. A test's
    /// executable therefore holds the paths of its test files.
    pub(crate) source_path: String,
    pub rt: Runtime<'ctx>,
    /// Every type, variant and trait in the program, merged across files.
    ///
    /// Its `signatures` are empty: function signatures are keyed by what they
    /// name, in `instance_signatures` and `foreign_signatures`, and never by
    /// bare name. See `merged_types` in the driver.
    pub types: TypeMap,
    /// Khora function name to the LLVM function, whether definition or extern.
    functions: HashMap<String, FunctionValue<'ctx>>,
    /// Which names the file actually defines. Anything else it declares is an
    /// extern.
    defined: HashSet<String>,
    /// Specialized signatures, by mangled symbol. See `signature_of`.
    instance_signatures: HashMap<String, Signature>,
    /// `extern fn` declarations, by the C symbol they name.
    ///
    /// Kept apart from `instance_signatures` because two modules may
    /// legitimately use one name for different things. `std::fs` declares a
    /// Khora `close(file: Ptr)`; `socket_linux.kh` declares `extern fn
    /// close(handle: I32)`, which is POSIX's. Merged into one map keyed by
    /// bare name, the first one won by accident of file order, and every
    /// POSIX build compiled a call to the wrong one.
    ///
    /// They do not really share a namespace: a Khora function is emitted as
    /// `kh$std$fs$close` and a C symbol as `close`. This map is that
    /// distinction, made where the lookup happens.
    foreign_signatures: HashMap<String, Signature>,
    /// Per-ADT `drop_fields` routines. `None` records a type that owns no
    /// references, so drop sites pass a null callback rather than calling a
    /// routine that would do nothing.
    ///
    /// Keyed by the *instantiated* type, not the type's name. `Box<String>`
    /// owns a reference and `Box<Int>` does not, so one routine per name would
    /// be wrong for whichever of them it was not written for.
    drop_glue: HashMap<String, Option<FunctionValue<'ctx>>>,
    /// Glue routines declared but not yet given a body. Emitting one while a
    /// function body is being lowered would move the builder out from under
    /// the caller, so the work is queued instead — see
    /// [`Backend::emit_pending_drop_glue`].
    pending_glue: Vec<Type>,
    /// Every lambda site in the program, in discovery order. A site's index in
    /// this list is the tag its closure objects carry, which is how the shared
    /// closure drop routine knows which captures a given closure holds.
    closures: Vec<ClosureSite>,
    /// The closure sites belonging to one emitted function, by its symbol.
    closures_by_owner: HashMap<String, Vec<usize>>,
    /// Adapters that let a named function be used as a value, by the symbol
    /// each one forwards to.
    thunks: HashMap<String, FunctionValue<'ctx>>,
    /// Adapters declared but not yet given a body, for the same reason
    /// `pending_glue` exists.
    pending_thunks: Vec<String>,
    /// Forwarders declared but not yet emitted. See [`Backend::forwarder`].
    pending_forwarders: Vec<Forwarder>,
    /// Trampolines that take a tagged return apart, by how many arguments the
    /// callee takes. See [`Backend::tagged_trampoline`].
    trampolines: HashMap<usize, FunctionValue<'ctx>>,
    /// Keyed by the *return* type as well as the arity, because unlike a
    /// tagged return -- always `{ i32, i64 }` -- a plain one is whatever
    /// the callee answers, and calling an `f64`-returning function through
    /// an `i64`-returning pointer reads the wrong register.
    plain_trampolines: HashMap<(usize, String), FunctionValue<'ctx>>,
    /// One change shim per value type, keyed by how the type prints.
    change_shims: HashMap<String, FunctionValue<'ctx>>,
    /// The routine that releases what a value held inline holds, by type key.
    ///
    /// `None` for a type that holds nothing counted, which is most of them.
    /// See [`Backend::inline_release`].
    inline_releases: HashMap<String, Option<FunctionValue<'ctx>>>,
    /// The same, for adding a reference. [`Backend::inline_retain`].
    inline_retains: HashMap<String, Option<FunctionValue<'ctx>>>,
    /// `drop_fields` for the box an inline value crosses a word boundary in.
    ///
    /// Keyed by the type held rather than by the box, which has no type of its
    /// own. See [`Backend::spill_glue`].
    spill_glue: HashMap<String, Option<FunctionValue<'ctx>>>,
    /// One `String` object per distinct literal, shared by every mention.
    static_strings: HashMap<String, PointerValue<'ctx>>,
    /// One object per field-less constructor, shared by every mention.
    static_variants: HashMap<String, PointerValue<'ctx>>,
    /// The same, for the pair of types `Shared::modify` moves.
    modify_shims: HashMap<String, FunctionValue<'ctx>>,
    /// A program-wide id for each error type, assigned on first sight. It is
    /// the `which` of a tagged return, so 1 is the lowest: 0 means the call
    /// did not raise. See `docs/design/effect-runtime.md` §2.
    ///
    /// **Keyed on the instantiated type, not the name.** `Gx<Int>` and
    /// `Gx<Big>` lay out differently, and every consumer of an id --
    /// [`Backend::release_error`], [`Backend::take_error`], a `catch` arm --
    /// decides a layout from it. Under one id for both, the releaser freed a
    /// `Gb<String>` as though it were boxed and leaked the `String`, and two
    /// joiners of one failed fiber freed it twice. [`Backend::error_id`].
    error_ids: HashMap<Type, u32>,
    /// The releaser a wildcard `catch` calls, declared on first use.
    ///
    /// `khora.release_error(which, word)`. See [`Backend::release_error`].
    error_releaser: Option<FunctionValue<'ctx>>,
    /// What a joiner calls to own a copy of a fiber's kept error, declared on
    /// first use. See [`Backend::take_error`].
    error_taker: Option<FunctionValue<'ctx>>,
    /// The routines a `Raised` failure value is built on. See
    /// `backend/raised.rs`.
    pub(crate) raised: raised::RaisedFns<'ctx>,
    /// Whether the program attaches context to a failure anywhere. See
    /// [`Backend::noted`].
    attaches_context: bool,
    /// The file whose body is being emitted, which is the file a range handed
    /// to [`Backend::error`] is in. `None` between bodies.
    pub(crate) file: Option<SourceFile>,
    pub errors: Vec<BuildError>,
}

/// A function with no Khora body, taken as a value: the body that forwards
/// to it, waiting to be emitted. See [`Backend::forwarder`].
pub(crate) struct Forwarder {
    /// The forwarder's own symbol.
    name: String,
    /// What its one call site calls.
    target: String,
    body: khora_hir::body::Body,
    types: khora_types::BodyTypes,
    /// Where the function was taken as a value, for an error in lowering this.
    file: Option<SourceFile>,
}

/// One `(x) => ..` in the program, lifted to a function of its own.
#[derive(Clone)]
pub(crate) struct ClosureSite {
    /// The symbol of the emitted function the lambda was written inside. A
    /// lambda in a generic function appears once per specialization, because
    /// its captures have different types in each.
    pub owner: String,
    pub expr: khora_hir::body::ExprId,
    pub symbol: String,
    pub ret: Type,
    /// What the body can raise. A closure cannot charge its failures to
    /// whoever wrote it — by the time it is called that function has returned
    /// — so the row is part of its type, and a non-empty one means the lifted
    /// function returns the tagged pair like any other fallible one.
    pub raises: Type,
    /// What the closure is *handed*, as opposed to what it captured.
    ///
    /// Usually empty — a capability in scope where the lambda was written is
    /// captured like any other binding. What lands here is one that did not
    /// exist yet at that point, supplied by whoever calls the closure:
    /// `nursery(fn () => serve()!)`. `docs/design/capability-passing.md`.
    pub requires: Type,
    pub captures: Vec<(khora_hir::body::LocalId, Type)>,
}

impl ClosureSite {
    /// The requirement row, as the thing `evidence_of` reads.
    ///
    /// A shim rather than a second copy of the field access, so the closure and
    /// the named function ask the same function what order the labels go in.
    pub(crate) fn requires_signature(&self) -> Signature {
        Signature {
            is_extern: false,
            generics: Vec::new(),
            bounds: Vec::new(),
            requires: self.requires.clone(),
            raises: Type::empty_row(),
            params: Vec::new(),
            ret: Type::Unit,
            names: Vec::new(),
        }
    }
}

impl<'ctx> Backend<'ctx> {
    fn new(
        ctx: &'ctx Context,
        name: &str,
        types: TypeMap,
        machine: &TargetMachine,
    ) -> Backend<'ctx> {
        let module = ctx.create_module(name);
        module.set_triple(&machine.get_triple());
        // Bind the target data rather than chaining: the `DataLayout` borrows
        // it, and a temporary here is a use-after-free the borrow checker
        // cannot see through the FFI.
        let target_data = machine.get_target_data();
        module.set_data_layout(&target_data.get_data_layout());

        let rt = Runtime::declare(ctx, &module, &target_data);
        Backend {
            target_data,
            // Set by `build` once the reachable set is known. Assuming threads
            // until told otherwise is the safe direction.
            single_threaded: false,
            check_owners: false,
            local_counts: false,
            untagged: HashSet::new(),
            poll_at_entry: HashSet::new(),
            lambdas_poll_in: HashSet::new(),
            acquire_holds: HashSet::new(),
            unboxed: std::rc::Rc::new(khora_types::unboxed::Unboxed::default()),
            ctx,
            module,
            builder: ctx.create_builder(),
            c_exports: Vec::new(),
            // Installed by `build`, which is where the entry file's path is
            // known. `Backend::new` has a module name and not a path.
            debug: None,
            source: String::new(),
            source_path: String::new(),
            rt,
            types,
            functions: HashMap::new(),
            defined: HashSet::new(),
            instance_signatures: HashMap::new(),
            foreign_signatures: HashMap::new(),
            drop_glue: HashMap::new(),
            pending_glue: Vec::new(),
            closures: Vec::new(),
            closures_by_owner: HashMap::new(),
            thunks: HashMap::new(),
            pending_thunks: Vec::new(),
            pending_forwarders: Vec::new(),
            trampolines: HashMap::new(),
            plain_trampolines: HashMap::new(),
            change_shims: HashMap::new(),
            inline_releases: HashMap::new(),
            inline_retains: HashMap::new(),
            spill_glue: HashMap::new(),
            static_strings: HashMap::new(),
            static_variants: HashMap::new(),
            modify_shims: HashMap::new(),
            error_ids: HashMap::new(),
            error_releaser: None,
            error_taker: None,
            raised: raised::RaisedFns::default(),
            attaches_context: false,
            file: None,
            errors: Vec::new(),
        }
    }

    // -----------------------------------------------------------------------
    // Diagnostics
    // -----------------------------------------------------------------------

    pub fn error(&mut self, message: impl Into<String>, range: TextRange) {
        self.errors.push(BuildError { message: message.into(), range, file: self.file });
    }

    // -----------------------------------------------------------------------
    // Debug information
    // -----------------------------------------------------------------------

    /// Closes the current function's debug scope, and clears the builder with
    /// it.
    ///
    /// **Both halves, or neither is any use.** `Debug::leave` forgets the
    /// subprogram, but the *builder* keeps the last location it was given, and
    /// the next function's prologue — the `alloca`s `allocate_slots` emits
    /// before a single expression is lowered — inherits it. LLVM's verifier
    /// calls that "!dbg attachment points at wrong subprogram", which is a
    /// failed build rather than a wrong backtrace, and is the right thing for
    /// it to do: a location naming another function's scope is not a slightly
    /// worse answer, it is a corrupt one.
    pub(crate) fn end_debug_scope(&mut self) {
        if self.debug.is_none() {
            return;
        }
        self.builder.unset_current_debug_location();
        if let Some(debug) = self.debug.as_mut() {
            debug.leave();
        }
    }

    /// Points the builder at `range` for the instructions that follow.
    ///
    /// A no-op with debug info off, and a no-op inside the helpers the backend
    /// emits for itself — those have no Khora source, and `Debug::location`
    /// declines rather than inventing one.
    pub(crate) fn at(&mut self, range: TextRange) {
        let Some(debug) = self.debug.as_ref() else { return };
        match debug.location(self.ctx, range) {
            Some(location) => self.builder.set_current_debug_location(location),
            // **Cleared rather than left standing.** A location belonging to a
            // function that is no longer being emitted is attached to whatever
            // instruction comes next, and LLVM's verifier rejects that — which
            // is how a stale scope turns into a failed build rather than a
            // wrong backtrace.
            None => self.builder.unset_current_debug_location(),
        }
    }

    // -----------------------------------------------------------------------
    // Types
    // -----------------------------------------------------------------------

    /// Verifies the module, and unless `stop` says otherwise writes an object
    /// and links an executable, or a library when there is a `header` for it.
    ///
    /// **Everything is written in a [`Staging`] directory and moved when it is
    /// whole**, the program last: until then the previous one is there and
    /// works. The object moves before the link, which reads it from its own
    /// place, because on macOS a program's debug information *is* that path.
    /// So a link that fails leaves the new object beside the old program.
    fn finish(
        self,
        machine: &TargetMachine,
        out: &Path,
        stop: Stop,
        header: Option<String>,
        profile: Profile,
    ) -> Result<(), Vec<BuildError>> {
        // Dumped before verification, so that a module which fails to verify is
        // still there to be read — that is precisely when it is wanted.
        if crate::emit_llvm_wanted() {
            self.write_ir(&with_suffix(out, ".ll"));
        }

        self.module.verify().map_err(|e| {
            vec![backend_error(format!(
                "the generated module is not valid LLVM IR, which is a compiler bug:\n{e}"
            ))]
        })?;

        if stop == Stop::AtVerification {
            return Ok(());
        }

        // **After verification, before the object.** A debug build runs
        // nothing here and never has: what a target machine does on its own is
        // instruction selection, so the IR reaching it is what was written.
        //
        // The pipeline is named rather than assembled pass by pass. LLVM's
        // `default<O2>` is maintained by people who measure it, changes with
        // every release, and is the thing every other front end runs — a
        // hand-picked list is a promise to keep picking, and the first
        // regression is silent.
        //
        // Verified again afterwards, in release only, because a pass that
        // breaks the module is a compiler bug this should catch rather than
        // hand to the assembler. It costs a walk of the module on a build that
        // has already spent longer optimizing it.
        if let Some(pipeline) = profile.pipeline() {
            let _phase = crate::timings::Phase::start("optimize");
            let options = PassBuilderOptions::create();
            self.module.run_passes(pipeline, machine, options).map_err(|e| {
                vec![backend_error(format!(
                    "the `{pipeline}` pipeline failed, which is a compiler bug:
{e}"
                ))]
            })?;
            self.module.verify().map_err(|e| {
                vec![backend_error(format!(
                    "optimization produced invalid LLVM IR, which is a compiler bug:
{e}"
                ))]
            })?;
            if crate::emit_llvm_wanted() {
                self.write_ir(&with_suffix(out, ".opt.ll"));
            }
        }

        let cannot = |path: &Path, why: &dyn std::fmt::Display| {
            vec![backend_error(format!("writing {}: {why}", path.display()))]
        };
        let staging = Staging::beside(out).map_err(|e| cannot(out, &e))?;
        let object = with_suffix(out, ".o");
        {
            let _phase = crate::timings::Phase::start("object");
            let name = object.file_name().unwrap_or_default();
            // Written by us and not by LLVM, which ends the process when the
            // disk refuses it, naming no file and leaving the directory. It
            // costs the object's size in memory for as long.
            let bytes = machine
                .write_to_memory_buffer(&self.module, FileType::Object)
                .map_err(|e| cannot(&object, &e))?;
            std::fs::write(staging.path(name), bytes.as_slice()).map_err(|e| cannot(&object, &e))?;
            staging.publish(name, &object).map_err(|e| cannot(&object, &e))?;
        }

        let _phase = crate::timings::Phase::start("link");
        let name = out.file_name().unwrap_or_default();
        let to = toolchain::Destination { staged: &staging.path(name), out };
        toolchain::link_with_runtime(&[&object], to, header.is_some(), &self.c_exports, profile)
            .map_err(|e| vec![backend_error(e)])?;

        if let Some(text) = header {
            let path = out.with_extension("h");
            let name = path.file_name().unwrap_or_default();
            // Reported, and no reason to withhold the library: whoever cannot
            // write a header next to it has a directory problem rather than a
            // compilation one. Silence would leave a library, no prototypes
            // and no reason why.
            let written = std::fs::write(staging.path(name), text).and_then(|()| staging.publish(name, &path));
            if let Err(e) = written {
                eprintln!("khora: the library was built but its header was not: {}: {e}", path.display());
            }
        }
        for beside in crate::outputs::beside_the_link(out, profile.debug_info()) {
            let name = beside.file_name().unwrap_or_default();
            if staging.path(name).exists() {
                staging.publish(name, &beside).map_err(|e| cannot(&beside, &e))?;
            }
        }
        staging.publish(name, out).map_err(|e| cannot(out, &e))
    }

    /// Writes the module as text to `path`.
    ///
    /// Best-effort: it is read by somebody looking into the compiler, and no
    /// program depends on it.
    fn write_ir(&self, path: &Path) {
        let name = path.file_name().unwrap_or_default();
        if let Ok(staging) = Staging::beside(path) {
            if self.module.print_to_file(staging.path(name)).is_ok() {
                let _ = staging.publish(name, path);
            }
        }
    }
}


/// The symbol a Khora function is emitted under. See the module documentation.
fn mangle(name: &str) -> String {
    format!("kh${name}")
}

/// `out` with a suffix appended to the whole file name.
///
/// Appended rather than substituted for the extension: `app.exe` must become
/// `app.exe.o`, not `app.o`, or a program named `app.o` would overwrite its own
/// object file halfway through being linked from it.
pub(crate) fn with_suffix(out: &Path, suffix: &str) -> PathBuf {
    let mut name = out.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// A failure with no source position: LLVM, the linker, or a missing entry
/// point.
///
/// No file and no range, so a renderer has only the message to show and the
/// message has to carry the detail.
fn backend_error(message: impl Into<String>) -> BuildError {
    BuildError { message: message.into(), range: TextRange::empty(0.into()), file: None }
}
