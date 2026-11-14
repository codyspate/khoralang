//! What a WebAssembly module's runtime writes its text through.
//!
//! **What this prevents: a plugin's `print` and trap message reaching
//! nobody.** `wasm32-unknown-unknown` has no standard output, so `khora-rt`
//! sends every byte it would write -- `print`, `eprint`, a trap's sentence --
//! to `khora_wasm_out`, a function this module defines in every wasm module.
//! The runtime archive is one archive for both wasm targets and cannot know
//! which it is in; the compiler does.
//!
//! - **On the plugin target** it forwards to `env.khora_host_print`, a name
//!   in the plugin world, so the host receives the text and decides where it
//!   goes.
//! - **On the Worker target** it does nothing. A Worker module imports nothing
//!   -- that is what lets it run on a platform that provides nothing -- so its
//!   text still goes nowhere, as the supported-targets page says.
//!
//! What it costs: one small function per wasm module, and on the plugin
//! target one import that every plugin carries whether or not it prints,
//! because a trap may need it.

use inkwell::module::Linkage;
use inkwell::AddressSpace;

use super::Backend;

impl<'ctx> Backend<'ctx> {
    /// Defines `void khora_wasm_out(ptr, i64 len, i32 stream)`.
    ///
    /// `to_host` says which body it gets: the plugin target's call to
    /// `khora_host_print`, or the Worker target's nothing. The host import
    /// takes the length as an `i32`, the width of a wasm32 pointer offset, so
    /// a length past 4 GB -- which no wasm32 memory holds -- is cut there
    /// rather than passed as a value the host would misread; the host
    /// bounds-checks the range either way.
    pub(crate) fn emit_wasm_out(&mut self, to_host: bool) {
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let i64t = self.ctx.i64_type();
        let i32t = self.ctx.i32_type();
        let void = self.ctx.void_type();
        let shape = void.fn_type(&[ptr.into(), i64t.into(), i32t.into()], false);
        let out = self.module.add_function("khora_wasm_out", shape, Some(Linkage::External));
        let entry = self.ctx.append_basic_block(out, "entry");
        let here = self.builder.get_insert_block();
        self.builder.position_at_end(entry);
        self.builder.unset_current_debug_location();
        if to_host {
            let host = self.module.add_function(
                "khora_host_print",
                void.fn_type(&[ptr.into(), i32t.into(), i32t.into()], false),
                Some(Linkage::External),
            );
            let text = out.get_nth_param(0).expect("the text");
            let length = out.get_nth_param(1).expect("its length").into_int_value();
            let stream = out.get_nth_param(2).expect("the stream");
            let narrow =
                self.builder.build_int_truncate(length, i32t, "length").expect("narrowing the length");
            self.builder
                .build_call(host, &[text.into(), narrow.into(), stream.into()], "")
                .expect("handing the text to the host");
        }
        self.builder.build_return(None).expect("returning");
        if let Some(block) = here {
            self.builder.position_at_end(block);
        }
    }
}
