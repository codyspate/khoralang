//! `extern fn khora_*` outside the standard library: only the runtime
//! symbols a program may declare, each with the runtime's own signature.
//!
//! **What this prevents: a call compiled against a signature the runtime
//! does not have.** A C symbol has no module, so `extern fn
//! khora_live_count(label: String) -> String;` binds the runtime's counter,
//! and every call to it passes a pointer where nothing is read and reads a
//! pointer where a number comes back -- undefined behavior that compiles,
//! links, and fails somewhere else. The runtime's names all start `khora_`,
//! so a program declaring one is reaching into the runtime, and this makes
//! it say exactly what the runtime defines or be refused.
//!
//! **The table is what a program may declare**, not what the runtime has:
//! [`RUNTIME_EXTERNS`] lists the symbols programs declare today, the
//! allocation counters a leak check reads, the monotonic clock and the
//! foreign-job runner the plugin host uses, with the
//! signatures the runtime defines. `khora-types/tests/runtime_externs.rs`
//! reads each entry against the runtime's own `extern "C"` definition, so a
//! change to the runtime that the table does not follow fails a test rather
//! than a program.
//!
//! **A definition is refused whatever its name in the table.** `pub extern
//! fn khora_live_count() -> Int { 0 }` would *be* the runtime's symbol, and a
//! link that met both would keep one or refuse both; neither is the program
//! the reader wrote.
//!
//! **Not for a compilation nothing resolved.** With no
//! [`khora_db::DependencyFiles`] declared -- a test harness handing over
//! every file itself -- the harness wrote every declaration it compiles, as
//! the forging rule assumes; `khora check`, every command that builds, the
//! editor and the MCP server declare, so this is the answer a program meets.
//!
//! What it costs: a string comparison per `extern fn` in a file that is not
//! the standard library's, and a lookup in a four-entry table for the ones
//! that start `khora_`. The `khora_host_` symbols are the plugin host's and
//! have their own rule, which refuses every one of them.

use crate::{Signature, Type};

/// A value a runtime symbol takes or returns, as a program spells it.
///
/// Only the spellings the table uses: a new entry needing another adds it
/// here, and the test that reads the runtime maps it to the Rust type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeValue {
    /// `Int`, an `i64` in the runtime.
    Int,
    /// `Ptr`, any raw pointer in the runtime: `*const T`, `*mut T`,
    /// `*mut c_void`. The pointee is the runtime's business and crosses the C
    /// ABI as one address, so the table promises only that it is a pointer.
    Ptr,
}

impl RuntimeValue {
    /// The type a declaration has to write here.
    pub fn ty(self) -> Type {
        match self {
            RuntimeValue::Int => Type::Int,
            RuntimeValue::Ptr => Type::Ptr,
        }
    }
}

/// One runtime symbol a program may declare, with its signature.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeExtern {
    /// The C symbol.
    pub name: &'static str,
    /// What it takes, in order.
    pub params: &'static [RuntimeValue],
    /// What it returns; `None` for nothing.
    pub ret: Option<RuntimeValue>,
}

impl RuntimeExtern {
    /// `extern fn khora_live_count() -> Int`, as a declaration writes it.
    pub fn written(&self) -> String {
        let params: Vec<String> = self.params.iter().map(|p| format!("_: {}", p.ty())).collect();
        let ret = match self.ret {
            Some(value) => format!(" -> {}", value.ty()),
            None => String::new(),
        };
        format!("extern fn {}({}){ret}", self.name, params.join(", "))
    }

    /// Whether `signature` is this symbol's.
    ///
    /// The parameters' names are the declaration's own and are not compared;
    /// their types and the return are. Nothing returned and `()` are one C
    /// return.
    fn matches(&self, signature: &Signature) -> bool {
        let params: Vec<Type> = self.params.iter().map(|p| p.ty()).collect();
        let ret = match self.ret {
            Some(value) => value.ty(),
            None => Type::Unit,
        };
        let declared_ret = match &signature.ret {
            Type::Never => &Type::Unit,
            other => other,
        };
        signature.generics.is_empty() && signature.params == params && declared_ret == &ret
    }
}

/// Every runtime symbol a program outside the standard library may declare.
///
/// **Each is one a program declares today**, and none is a promise about the
/// runtime's internals: the counters are what the documented leak check
/// reads, the clock is the one `packages/postgres` takes its deadlines
/// from, and `khora_blocking_foreign_in` is how `packages/plugin-host` runs
/// its native library's long work on a pool of its own without holding a
/// scheduler worker, stopping it when the waiting fiber is canceled. It
/// reaches no capability: what the job does is the native library's, and
/// the package that declares it is the one that may.
pub const RUNTIME_EXTERNS: [RuntimeExtern; 4] = [
    RuntimeExtern { name: "khora_live_count", params: &[], ret: Some(RuntimeValue::Int) },
    RuntimeExtern { name: "khora_alloc_count", params: &[], ret: Some(RuntimeValue::Int) },
    RuntimeExtern { name: "khora_monotonic_millis", params: &[], ret: Some(RuntimeValue::Int) },
    RuntimeExtern {
        name: "khora_blocking_foreign_in",
        params: &[RuntimeValue::Ptr, RuntimeValue::Int, RuntimeValue::Int, RuntimeValue::Int, RuntimeValue::Ptr],
        ret: Some(RuntimeValue::Int),
    },
];

/// The table entry for `name`.
pub fn runtime_extern(name: &str) -> Option<&'static RuntimeExtern> {
    RUNTIME_EXTERNS.iter().find(|e| e.name == name)
}

/// Why `extern fn name` with `signature` (a definition when `defines`) may
/// not be written outside the standard library, or `None` when it may.
pub(crate) fn refusal(name: &str, signature: &Signature, defines: bool) -> Option<String> {
    if !name.starts_with("khora_") {
        return None;
    }
    let declarable = || {
        let names: Vec<String> = RUNTIME_EXTERNS.iter().map(|e| format!("`{}`", e.name)).collect();
        names.join(", ")
    };
    if defines {
        return Some(format!(
            "`{name}` starts with `khora_`, which names the runtime's own C symbols, so a \
             program cannot export a function under it. Give the exported function another \
             name"
        ));
    }
    match runtime_extern(name) {
        None => Some(format!(
            "`{name}` starts with `khora_`, which names the runtime's own C symbols, and it is \
             not one a program may declare: those are {}. A C function of your own needs \
             another name",
            declarable()
        )),
        Some(entry) if !entry.matches(signature) => Some(format!(
            "`{name}` is the runtime's, and the runtime defines it as `{}`. A declaration with \
             another signature would call it with arguments it does not read, or read a \
             result it does not return. Declare it as `{}`",
            entry.written(),
            entry.written()
        )),
        Some(_) => None,
    }
}
