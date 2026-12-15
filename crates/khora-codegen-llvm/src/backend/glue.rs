//! `drop_fields`: what an object releases when its count reaches zero.
//!
//! One routine per *type* rather than per variant, switching on the tag,
//! because a drop site usually knows only the static type of what it is
//! releasing — and a routine that assumed one variant's fields would read past
//! the end of a smaller sibling.
//!
//! Read at *this* instantiation, never as declared: a generic field is a
//! parameter, a parameter is never boxed, so asking the declaration whether
//! `Box<A>` owns anything always answers no and every `Box<String>` leaks.

use super::*;
use super::driver::CLOSURE_GLUE;

impl<'ctx> Backend<'ctx> {
    /// The `drop_fields` argument for dropping a value of this type.
    ///
    /// Returns a null function pointer for anything that owns no references —
    /// a `String`, an `Int`, or an ADT whose every field is a machine word.
    /// The runtime treats null as "nothing to release", so a drop site never
    /// needs to know which case it is in.
    pub fn drop_glue(&mut self, ty: &Type) -> PointerValue<'ctx> {
        if matches!(ty, Type::Fn { .. }) {
            return self.closure_glue();
        }
        // A tuple gets the generic path: it owns whatever its elements own, and
        // `instantiated_variants` describes it the same way it describes a
        // record. Without this it took a null `drop_fields` and every boxed
        // element it held was freed with nobody releasing it.
        let name: &str = match ty {
            Type::Adt { name, .. } => name,
            // No runtime type has a tuple's shape, so none of the special cases
            // below can match, and an empty name is the honest way to say so.
            Type::Tuple(_) => "",
            _ => return self.null_pointer(),
        };

        // **The runtime's own types are the opaque ones.** Each of the seven
        // below is declared `pub type Region;` -- a name with no body, which
        // is what says the runtime owns the layout and Khora cannot look
        // inside. A program declaring its own `Region` declares a record, and
        // matching on the bare name handed that record the runtime's region
        // teardown: `khora_region_release` walked two integers as a finalizer
        // list and recursed until the stack ran out, on a program that never
        // mentioned regions.
        //
        // Asking whether the type has fields is the whole of the distinction
        // and needs no module to be threaded here. `docs/errata.md` 46 is the
        // same family: a name is not an identity.
        let is_the_runtimes = self.variants_for(ty).is_empty();

        // A region's release is the runtime's, not one generated from a field
        // layout: its finalizers live Rust-side because deferring grows the
        // list, and nothing in Khora grows a value in place. Everything else
        // about a region is ordinary — reference counted, released by the same
        // `khora_drop` every other object goes through — which is what makes
        // its finalizers run on the paths that already release a local.
        if is_the_runtimes && name == runtime::REGION_TYPE {
            return self.rt.region_release.as_global_value().as_pointer_value();
        }

        // A fiber handle's release joins the fiber. Same reasoning as a
        // region's, and the same payoff: the paths that already release a
        // binding are the paths a child has to be waited for on.
        if is_the_runtimes && name == runtime::FIBER_TYPE {
            return self.rt.fiber_release.as_global_value().as_pointer_value();
        }

        // A nursery's release cancels its children and waits for them.
        if is_the_runtimes && name == runtime::FIBERS_TYPE {
            return self.rt.fibers_release.as_global_value().as_pointer_value();
        }

        // A cell's release lets go of what is in it. The runtime's, because
        // the value sits behind a lock it owns, and it was told how to release
        // it when the cell was opened rather than here — generated code cannot
        // reach through a `Mutex`.
        if is_the_runtimes && name == runtime::SHARED_TYPE {
            return self.rt.shared_release.as_global_value().as_pointer_value();
        }

        // A channel's release frees the queue and everything abandoned in it,
        // for the same reason: the values are behind a lock the runtime owns.
        // A hand-off is the same queue.
        if is_the_runtimes && (name == runtime::CHANNEL_TYPE || name == runtime::HANDOFF_TYPE) {
            return self.rt.channel_release.as_global_value().as_pointer_value();
        }

        // A selection's release lets go of the channels it holds, which are
        // behind a pointer the runtime owns.
        if is_the_runtimes && name == runtime::SELECTION_TYPE {
            return self
                .rt
                .selection_release
                .as_global_value()
                .as_pointer_value();
        }

        // An array's release loops over its elements. The loop is the
        // runtime's because the length is a run-time value; what to do with
        // one element is generated, and travels in the object.
        if is_the_runtimes && name == runtime::ARRAY_TYPE {
            return self.rt.array_release.as_global_value().as_pointer_value();
        }

        // **A shared function *is* its closure at run time**, so it is
        // released as one. Asked by the wrapper's name, the generic path
        // below finds a type with no fields and answers null, and every
        // `SharedFn` was freed without releasing what it captured.
        if is_the_runtimes && name == runtime::SHARED_FN_TYPE {
            return self.closure_glue();
        }

        // A failure value releases the error it holds, by its id, and its
        // note.
        if is_the_runtimes && khora_types::raised_row(ty).is_some() {
            return self.raised_glue();
        }

        let key = type_key(ty);

        if let Some(cached) = self.drop_glue.get(&key) {
            return match cached {
                Some(f) => f.as_global_value().as_pointer_value(),
                None => self.null_pointer(),
            };
        }

        // Read the fields at *this* instantiation. A generic type's declared
        // field is a parameter, which is never boxed, so asking the declaration
        // whether `Box<A>` owns anything always answers no — and every
        // `Box<String>` in the program leaks its contents.
        // And ask whether a field *owns* something rather than whether it is a
        // pointer: a field held inline is not counted itself and still holds
        // whatever its own fields hold, so an object with nothing but inline
        // fields was freed with no glue at all -- and everything inside those
        // fields leaked, once per object.
        let variants = self.instantiated_variants(ty);
        if !variants.iter().any(|v| v.fields.iter().any(|t| self.owns_a_reference(t))) {
            self.drop_glue.insert(key, None);
            return self.null_pointer();
        }

        let void = self.ctx.void_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let f = self.module.add_function(
            &format!("kh$drop_fields${}", mangle_type(ty)),
            void.fn_type(&[ptr.into()], false),
            Some(Linkage::Internal),
        );
        // Recorded before the body exists so a recursive type — a list whose
        // tail is a list — reaches this cache instead of declaring itself
        // again forever.
        self.drop_glue.insert(key, Some(f));
        self.pending_glue.push(ty.clone());
        let _ = name;
        f.as_global_value().as_pointer_value()
    }

    /// Gives every queued `drop_fields` routine its body.
    ///
    /// Must run after all function bodies: emitting one repositions the shared
    /// builder, and inkwell's builder carries its insertion point as hidden
    /// state, so doing this mid-body would silently append a caller's next
    /// instruction to the glue routine instead.
    pub(super) fn emit_pending_drop_glue(&mut self) {
        while let Some(ty) = self.pending_glue.pop() {
            match &ty {
                Type::Adt { name, .. } if name == CLOSURE_GLUE => self.emit_closure_glue(),
                _ => self.emit_drop_glue(&ty),
            }
        }
    }

    /// An ADT's variants with this instantiation's arguments substituted in.
    ///
    /// `Box<String>` has a `String` field; the *declaration* only says `A`.
    ///
    /// The declared field of a generic type is a parameter, and a parameter is
    /// never boxed — so anything that reads the declaration instead of this
    /// sees `V` where the instantiation has a `String`. Drop glue got that
    /// wrong first and leaked; field access got it wrong second and loaded a
    /// pointer as an integer.
    pub(crate) fn instantiated_variants(&self, ty: &Type) -> Vec<VariantInfo> {
        // A tuple has one shape and no declaration to look it up in, so its
        // layout *is* its type: the elements, in order, as positional fields.
        // Answering here is what gives it drop glue, field loads and pattern
        // binding without any of them learning that tuples exist.
        if let Type::Tuple(items) = ty {
            return vec![VariantInfo {
                type_name: ty.to_string(),
                home: None,
                name: ty.to_string(),
                fields: items.clone(),
                labels: (0..items.len()).map(|i| i.to_string()).collect(),
                mutable: vec![false; items.len()],
                public: Vec::new(),
            }];
        }
        let Type::Adt { name, args, home } = ty else { return Vec::new() };
        let declared = self.variants_for(ty);
        // **By module, and only by module.** `adts` is keyed by name alone
        // and the whole-program merge keeps whichever declaration it met
        // first, so a program with a `Pair` of its own left `std`'s
        // `Pair<K, V>` with no parameters -- and a field declared `K` was laid
        // out as the machine word an unsubstituted variable gets, then read
        // as a `String`. Every declaration is in `adts_in` under the key its
        // variants carry; a type with no recorded home failed to resolve,
        // was reported, and gets no namesake's parameters.
        let generics = self
            .types
            .adts_in
            .get(&(name.clone(), home.clone()))
            .cloned()
            .unwrap_or_default();
        if args.is_empty() || generics.is_empty() {
            return declared;
        }
        let mapping: HashMap<&str, Type> = generics
            .iter()
            .map(String::as_str)
            .zip(args.iter().cloned())
            .collect();
        declared
            .into_iter()
            .map(|mut v| {
                v.fields = v
                    .fields
                    .iter()
                    .map(|f| khora_types::unify::substitute(f, &mapping))
                    .collect();
                v
            })
            .collect()
    }

    /// Emits one type's `drop_fields`.
    ///
    /// **One routine per type, switching on the tag** — never one per variant.
    /// A drop site knows only the static type of what it is releasing, so a
    /// routine that assumed one variant's fields would read past the end of a
    /// smaller sibling: `Nil` has no tail to load, and the byte after it
    /// belongs to the allocator. The runtime documentation says this outright,
    /// and it is the single most expensive mistake available here.
    pub(super) fn emit_drop_glue(&mut self, ty: &Type) {
        let f = match self.drop_glue.get(&type_key(ty)) {
            Some(Some(f)) => *f,
            _ => return,
        };
        let object = f.get_nth_param(0).expect("drop_fields takes an object").into_pointer_value();

        let entry = self.ctx.append_basic_block(f, "entry");
        let done = self.ctx.append_basic_block(f, "done");

        let mut cases = Vec::new();
        for (tag, variant) in self.instantiated_variants(ty).into_iter().enumerate() {
            let (at, _) = self.field_layout(&variant.fields);
            // **Owning is not the same as being a pointer.** A field held
            // inline is not itself counted and still holds what its own fields
            // hold, so an object whose `Step` is laid out flat releases that
            // `Step`'s `List` and nothing releases it otherwise.
            let owned: Vec<(u64, Type)> = variant
                .fields
                .iter()
                .enumerate()
                .filter(|(_, ty)| self.owns_a_reference(ty))
                .map(|(i, ty)| (at[i], ty.clone()))
                .collect();
            // A variant with nothing to release needs no case at all: the
            // switch's default already falls through to the return.
            if owned.is_empty() {
                continue;
            }

            let block = self.ctx.append_basic_block(f, &format!("drop.{}", variant.name));
            cases.push((self.ctx.i32_type().const_int(tag as u64, false), block));
            self.builder.position_at_end(block);

            for (index, field_ty) in owned {
                let slot = runtime::field_pointer(self.ctx, &self.builder, object, index);
                let held = self
                    .llvm_type(&field_ty)
                    .unwrap_or_else(|| self.ctx.ptr_type(AddressSpace::default()).into());
                let value =
                    self.builder.build_load(held, slot, "child").expect("loading an owned field");
                self.adjust_held(value, &field_ty, Adjust::Down);
            }
            self.builder.build_unconditional_branch(done).expect("branch to the return");
        }

        self.builder.position_at_end(entry);
        let tag = runtime::load_tag(self.ctx, &self.builder, object);
        self.builder.build_switch(tag, done, &cases).expect("switching on a tag");

        self.builder.position_at_end(done);
        self.builder.build_return(None).expect("returning from drop_fields");
    }

    // -----------------------------------------------------------------------
    // Entry point
    // -----------------------------------------------------------------------
}

/// A key that tells apart two types which *print* the same.
///
/// **`Display` is for people and deliberately leaves the module out.**
/// `Request` reads better than `std.net.http.Request` in a type error, and
/// that is the right call for a message. It is the wrong call for a cache key
/// about a *layout*.
///
/// Two modules exporting a type of the same name is ordinary --
/// `examples/ledger_service` imports `std::net::http`'s `Request` and
/// `postgres::db`'s in the same file -- and keying drop glue by the printed
/// name gave them one routine. One record's fields were then released through
/// the other's field list, which is memory corruption reported several frames
/// away from anything that looks related: the crash that found this named
/// `#Tracer::none` as the drop routine of a database request.
///
/// The arguments are keyed the same way, recursively, so `Channel<Request>`
/// separates on the same grounds its element does.
pub fn type_key(ty: &Type) -> String {
    match ty {
        Type::Adt { name, home, args } => {
            let mut key = String::new();
            if let Some(home) = home {
                key.push_str(&home.to_string());
                key.push('.');
            }
            key.push_str(name);
            if !args.is_empty() {
                let inner: Vec<String> = args.iter().map(type_key).collect();
                key.push('<');
                key.push_str(&inner.join(", "));
                key.push('>');
            }
            key
        }
        // A tuple has no name to collide, but its elements do.
        Type::Tuple(items) => {
            let inner: Vec<String> = items.iter().map(type_key).collect();
            format!("({})", inner.join(", "))
        }
        other => other.to_string(),
    }
}
