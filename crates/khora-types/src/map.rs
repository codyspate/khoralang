//! What every type name in a file refers to.
//!
//! Built per file and then merged across imports, which is where declaration
//! identity is enforced: a type carries the module that declares it, so two
//! modules may each have a `Point` and neither is handed the other's layout.
//! Errata 46.

use super::*;

/// Signatures and ADT shapes for one file.
///
/// Read from the syntax tree rather than from `ItemMap`, which records what
/// exists but not what shape it has. Keeping that in one place avoids growing a
/// HIR type layer before generics force its shape.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypeMap {
    pub signatures: HashMap<String, Signature>,
    pub variants: Vec<VariantInfo>,
    /// Bodies this module never named, reachable from the ones it did: from
    /// an imported type's fields and methods, and from the types an imported
    /// function's signature names.
    ///
    /// **Whether a type is shareable is a fact about the type, not about the
    /// importer.** `std::db`'s `Cell` holds a `Decimal`, so answering "may two
    /// fibers hold a `Cell`" means looking inside `Decimal` — and a module that
    /// imported `Cell` alone cannot, so it would get two different answers to
    /// one question depending on an unrelated import line.
    ///
    /// Kept apart from [`TypeMap::variants`] because these names are
    /// deliberately *not in scope*: a record literal must not infer as a type
    /// the file cannot name, and `Decimal::scaled` must still be an unknown
    /// path. Only [`TypeMap::bodies_of`] reads this.
    pub(crate) reachable: Vec<VariantInfo>,
    /// The type parameters of those bodies.
    ///
    /// Needed for the same reason and kept apart for the same reason. Without
    /// it `Row`'s `List<Cell>` found `List`'s body but not that its parameter
    /// is called `A`, so the substitution was empty, `A` stayed a type the
    /// caller chooses, and a list of anything was unshareable.
    pub(crate) reachable_adts: HashMap<String, Vec<String>>,
    /// Generic parameters of each declared type, by name.
    pub adts: HashMap<String, Vec<String>>,
    /// The same, by the module that declares the type as well as its name.
    ///
    /// **A name is not enough to find a type's parameters.** Two modules may
    /// each declare a `Pair`, and the whole-program merge keeps whichever it
    /// saw first -- so a program declaring its own `Pair` gave `std`'s
    /// `Pair<K, V>` no parameters at all. Nothing substituted `K`, the field
    /// stayed a type variable, and a `String` was loaded as the machine word a
    /// variable is laid out as. The compiler then asked a pointer of an
    /// integer, inside a closure in `std::schema`, about a declaration in a
    /// file that never mentioned it.
    ///
    /// Keyed rather than replacing `adts` because the name-keyed map is what
    /// twenty other places want -- they ask about a type the file in hand can
    /// see, where the name is unambiguous. This one is for the places holding
    /// a `Type`, which knows its module.
    pub adts_in: HashMap<(String, Option<khora_hir::ModulePath>), Vec<String>>,
    /// The traits and impls this file declares.
    pub traits: traits::Traits,
    /// The kind of every named type, so an impl can be checked against the
    /// kind its trait requires.
    pub kinds: HashMap<String, traits::Kind>,
    /// The type names this file declares itself, before any import.
    ///
    /// The one question an orphan rule needs, and `adts` cannot answer it: an
    /// imported type is in there too. `docs/design/sharing.md`.
    pub declared_here: HashSet<String>,
    /// What each type name written in this file refers to.
    ///
    /// Carried on the map because everything that turns a name into a
    /// [`Type`] needs it, and because the checker asks the same question about
    /// a mention that `type_map` asked about a declaration.
    pub homes: TypeHomes,
    /// The names declared with `effect` rather than `type`.
    ///
    /// An effect is a record of function types, so the closure rule would make
    /// every capability unshareable and no fiber could ever be handed one. It
    /// is shareable instead, paid for by a check where each handler is
    /// *written*. `docs/design/sharing.md`.
    pub effects: HashSet<String>,
    /// The module this file declares, which is "here" when a field's
    /// privacy is asked: a private field is visible exactly when this equals
    /// the field's `VariantInfo::home`.
    pub module: Option<khora_hir::ModulePath>,
    /// `std::core`'s `Iterable` impls, each with its `iter` signature, for
    /// the `for` loop to read and nothing else.
    ///
    /// **Kept apart from [`TypeMap::traits`] so that a loop reaches them and a
    /// name does not.** A loop over a `Vector` a call handed this file has to
    /// walk it without `Vector` or `Iterable` imported, as a loop over a
    /// `List` does. Joined to the file's impls, the same four reached every
    /// file by bare name: a program's own `type Map = { n: Int }` was told
    /// "`Map` takes 0 type argument(s), but 2 were given", and `v.iter()` on a
    /// trait of the program's own became ambiguous with a trait the file never
    /// imported. Here they are matched by the type's declaring module, in
    /// [`crate::check`]'s `walked`, and are invisible to every other lookup.
    pub(crate) core_iterables: Vec<(traits::ImplDef, Signature)>,
    /// The traits `std::core` declares whose names mean another trait here:
    /// `Show` in a module that declares or imports a `Show` of its own.
    ///
    /// **What it lets the checker tell apart: a program without `std`, and a
    /// program that hides part of it.** A `${..}` hole, `==` and `<` call
    /// `Show::show`, `Eq::eq` and `Ord::cmp` by those names, so in a module
    /// whose `Show` is its own they would call its trait instead of
    /// `std::core`'s -- with its signature, whatever that is. Where `std::core`
    /// is not compiled at all (a test's stand-in library declaring its own
    /// `Eq`), the module's trait is the only one, and is what they call.
    pub(crate) shadowed_core_traits: Vec<String>,
    /// `std::core`'s impls of a trait in [`Self::shadowed_core_traits`] that
    /// reached this file and were kept out of [`Self::traits`]: `impl Show
    /// for Int`, or a `derive(Show)` arriving with an imported type.
    ///
    /// **What it lets the checker tell apart: a value only the module's own
    /// trait answers for, and one `std::core`'s trait answers for too.** The
    /// first is what a `${..}` hole or `==` calls, as it would with no
    /// `std` compiled; the second is ambiguous and refused, because the
    /// program meant one of the two and nothing says which.
    pub(crate) shadowed_core_impls: Vec<traits::ImplDef>,
    /// The signature of an impl method whose key [`Self::signatures`] holds
    /// for another type: by the key and the module of the type the impl is
    /// for.
    ///
    /// **A method key names a type by its bare name**, `#Entry::tag` or
    /// `Describe#Entry::describe`, so a file holding `a::Entry` and
    /// `b::Entry` has two methods and one key. `signatures` keeps the file's
    /// own under the key, or the first imported; the second import overwrote
    /// the file's own, and a value of one `Entry` was then checked against the
    /// other's receiver: "expected `ns::a::Entry`, found `ns::b::Entry`".
    /// [`Self::method_signature`] reads this first.
    ///
    /// Only the namesakes that lost the key are here, and
    /// [`Self::method_homes`] says whose the key is: a copy of every method
    /// signature cost a sixth more memory on a program with no namesakes.
    pub(crate) methods_in: HashMap<(String, khora_hir::ModulePath), Signature>,
    /// For a method key that `signatures` holds for a declared type, that
    /// type's module.
    pub(crate) method_homes: HashMap<String, khora_hir::ModulePath>,
}

impl TypeMap {
    /// The signature of the method `key` of the impl for `ty`.
    ///
    /// `key` is a method key (`#Entry::tag`, `Describe#Entry::describe`) or
    /// any other signature key, which has one meaning and is read from
    /// [`Self::signatures`] as always. See [`Self::methods_in`] for why a
    /// method key needs the type as well.
    pub fn method_signature(&self, key: &str, ty: &Type) -> Option<&Signature> {
        self.method_signature_in(key, traits::home_of(ty).as_ref())
    }

    /// [`Self::method_signature`] for the type declared in `home`.
    pub(crate) fn method_signature_in(
        &self,
        key: &str,
        home: Option<&khora_hir::ModulePath>,
    ) -> Option<&Signature> {
        home.and_then(|home| self.methods_in.get(&(key.to_string(), home.clone())))
            .or_else(|| self.signatures.get(key))
    }

    /// [`Self::method_signature`], or `None` when `key` is a method only of
    /// another type of `ty`'s name.
    ///
    /// For a reader listing what `ty` offers -- an editor's completions --
    /// rather than resolving a call that has already found its impl: a
    /// method `main`'s `Entry` declares is not one `a::Entry` has.
    pub fn method_of(&self, key: &str, ty: &Type) -> Option<&Signature> {
        let Some(home) = traits::home_of(ty) else { return self.signatures.get(key) };
        if let Some(own) = self.methods_in.get(&(key.to_string(), home.clone())) {
            return Some(own);
        }
        match self.method_homes.get(key) {
            Some(holder) if holder != &home => None,
            _ => self.signatures.get(key),
        }
    }

    /// Files the signatures of an impl's methods, read from `exported`, under
    /// their keys -- or, where a key is another type's already, under the
    /// impl's type's module.
    ///
    /// The plain key keeps what it holds: this file's own impl, or the
    /// first imported. Overwriting it handed this file's own methods a
    /// namesake's signature to be checked against.
    fn take_methods(
        &mut self,
        exported: &TypeMap,
        keys: impl IntoIterator<Item = String>,
        home: Option<&khora_hir::ModulePath>,
    ) {
        for key in keys {
            let Some(signature) = exported.method_signature_in(&key, home) else { continue };
            if !self.signatures.contains_key(&key) {
                if let Some(home) = home {
                    self.method_homes.insert(key.clone(), home.clone());
                }
                self.signatures.insert(key, signature.clone());
                continue;
            }
            let Some(home) = home else { continue };
            if self.method_homes.get(&key) != Some(home) {
                self.methods_in.entry((key, home.clone())).or_insert_with(|| signature.clone());
            }
        }
    }

    pub(crate) fn variants_of(
        &self,
        home: Option<&khora_hir::ModulePath>,
        type_name: &str,
    ) -> Vec<&VariantInfo> {
        self.variants_named(home, type_name, None)
    }

    /// The variants of one type, never two.
    ///
    /// **A lookup with no home used to answer with every type of that name at
    /// once**, so two modules declaring a `Result` gave one list of `Ok`,
    /// `Err`, `Result`. A variant's index in that list is its tag, so the
    /// second module's record was built and matched as case 2 of a type with
    /// one case, and the field at that offset was read as whatever happened to
    /// be there. Naming a `Pair` or a `Result` is an ordinary thing to do and
    /// it crashed the compiler.
    ///
    /// Where the home is known this is the filter it always was. Where it is
    /// not, the groups are kept apart and the one holding `case` wins -- a
    /// case name is the evidence available about which type was meant --
    /// falling back to the first group, so the answer is one type's list
    /// either way.
    fn variants_named(
        &self,
        home: Option<&khora_hir::ModulePath>,
        type_name: &str,
        case: Option<&str>,
    ) -> Vec<&VariantInfo> {
        let matching = self.variants.iter().filter(|v| v.type_name == type_name);
        if let Some(wanted) = home {
            return matching.filter(|v| v.home.as_ref() == Some(wanted)).collect();
        }

        let mut groups: Vec<(Option<&khora_hir::ModulePath>, Vec<&VariantInfo>)> = Vec::new();
        for v in matching {
            let key = v.home.as_ref();
            match groups.iter_mut().find(|(h, _)| *h == key) {
                Some((_, group)) => group.push(v),
                None => groups.push((key, vec![v])),
            }
        }
        if let Some(case) = case {
            if let Some((_, group)) = groups.iter().find(|(_, g)| g.iter().any(|v| v.name == case))
            {
                return group.clone();
            }
        }
        groups.into_iter().next().map(|(_, g)| g).unwrap_or_default()
    }

    /// A constructor, found by the type it belongs to *and* its own name.
    ///
    /// Both halves are required: case names are not unique across a program,
    /// so looking one up by its bare name resolves `Maybe::Some` to
    /// `Option::Some` whenever `Option` was declared first — a wrong tag rather
    /// than an error.
    pub fn variant_of(
        &self,
        home: Option<&khora_hir::ModulePath>,
        type_name: &str,
        case: &str,
    ) -> Option<&VariantInfo> {
        self.variants_named(home, type_name, Some(case)).into_iter().find(|v| v.name == case)
    }

    /// A case as a pattern in this file names it: `Color::Red`, or the type
    /// alone for a record or a newtype, whose one case is named as it is.
    ///
    /// Not for a case of that name holding nothing, `type Stop = | Stop | ..`:
    /// with nothing after it the name alone binds.
    pub(crate) fn spelled(&self, variant: &VariantInfo) -> String {
        let owner = self.homes.spelling(variant.home.as_ref(), &variant.type_name);
        match variant.name == variant.type_name && !variant.fields.is_empty() {
            true => owner,
            false => format!("{owner}::{}", variant.name),
        }
    }

    /// The variant a type's own record shape is recorded as, found by identity.
    ///
    /// The lookup every field access wants: a `Type` knows its module, so
    /// there is no reason for it to ask by spelling.
    pub fn record_of(&self, ty: &Type) -> Option<&VariantInfo> {
        let Type::Adt { name, home, .. } = ty else { return None };
        self.variant_of(home.as_ref(), name, name)
    }

    /// Whether this file is the one that declares `ty`.
    pub fn declares(&self, ty: &Type) -> bool {
        match ty {
            Type::Applied { head, .. } => self.declares(head),
            Type::Adt { name, .. } => self.declared_here.contains(name),
            _ => false,
        }
    }

    /// Whether this compiler can see what `ty` holds.
    ///
    /// A declared type with no body cannot be looked into, which is the one
    /// place `impl Share` is allowed to speak. Everything else — a record, a
    /// variant, a tuple, a primitive — answers for itself.
    pub fn is_opaque(&self, ty: &Type) -> bool {
        match ty {
            Type::Applied { head, .. } => self.is_opaque(head),
            // Not `adts.contains_key`: an imported type reaches this map
            // through its impls but not its declaration, so treating an absent
            // name as *visible* would refuse `impl Share for Fibers` in every
            // file but the declaring one. A name that exists nowhere is
            // reported as unknown by resolution instead.
            Type::Adt { name, home, .. } => {
                self.bodies_of_type(name, home).next().is_none() && !self.effects.contains(name)
            }
            _ => false,
        }
    }

    /// Whether a value of this type may be handed to another fiber.
    ///
    /// False for anything that can be written, transitively: a record with a
    /// `mut` field, and anything holding one. Two fibers sharing a value they
    /// can both write is a data race, and refcount atomicity (D10) does not
    /// help — it protects the count, not the fields.
    ///
    /// A function type is never shareable, conservatively: a closure's captures
    /// are not in its type, so nothing here can see what it holds. Only a
    /// closure in a binding is affected — a named function referenced by path
    /// captures nothing.
    ///
    /// **An effect is the exception, and it has to be.** An effect *is* a
    /// record of function types, so the rule above would make every capability
    /// unshareable and no concurrent server could be written. What pays for it
    /// is [`Checker::check_handler_is_shareable`], which asks at the `handler
    /// for` literal, where the captures are visible, rather than at every spawn
    /// where they are not.
    ///
    /// **A type the caller chooses answers only if it was asked to.** A generic
    /// function cannot see what `A` will be, so `A` is shareable exactly when
    /// the signature wrote `A: Share`. Otherwise
    /// `fn launder<A>(v: A) -> Fiber { Fiber::spawn(fn () => sink(v)) }` hands
    /// a caller's mutable record to a fiber with nothing to say about it.
    /// `bounded` is the parameters of the enclosing signature carrying the
    /// bound, which the checker reads off `bounds_on`.
    ///
    /// `docs/design/memory.md` §5a and `docs/design/sharing.md`.
    pub fn is_shareable(&self, ty: &Type, bounded: &[String]) -> bool {
        self.shareable(ty, &mut Vec::new(), bounded)
    }

    /// Why a value of this type may not be handed to another fiber.
    ///
    /// Two different reasons wear the same refusal, and telling them apart is
    /// the difference between a fix and a hunt. A record with a `mut` field is
    /// a *race*: stop sharing it. A closure is refused because what it captured
    /// is not in its type — it may hold nothing at all — which is a language
    /// question rather than a change to the program.
    ///
    /// The message has to say which, or a reader whose capability was refused
    /// goes looking for a `mut` field that is not there.
    pub fn why_unshareable(&self, ty: &Type) -> String {
        self.why_not_shareable(ty, "two fibers writing one value is a race")
    }

    /// [`Self::why_unshareable`], said of `std::core::contain`'s body.
    ///
    /// **What this prevents: a refusal that gives the wrong reason.** A
    /// writable value is refused there for what a trap leaves behind, not for
    /// a race: `contain` is one fiber. The other reasons -- a closure, a type
    /// parameter, a value that stays on its fiber -- are the same sentences.
    pub fn why_not_containable(&self, ty: &Type) -> String {
        self.why_not_shareable(
            ty,
            "a trap part-way through writing it would leave it half-written, and the code \
             after `contain` would see that",
        )
    }

    /// The reasons both share; `written` finishes the sentence for a value
    /// that can be written.
    fn why_not_shareable(&self, ty: &Type, written: &str) -> String {
        if let Some((bound, subject)) = self.fiber_bound_inside(ty) {
            return stays_on_its_fiber_because(bound, &subject);
        }
        if let Type::Param(name) = ty {
            return format!(
                "`{name}` is a type the caller chooses, so nothing here can tell whether it \
                 can be written. Require it: `{name}: Share`"
            );
        }
        if let Type::Adt { name, home, .. } = ty {
            if self.bodies_of_type(name, home).next().is_none() && !self.effects.contains(name) {
                // **Advice only the declaring module can take is no advice
                // anywhere else.** `impl Share` is refused outside the module
                // that declares the type, so telling a program to write
                // `impl Share for Array` sent it to a fix the orphan rule then
                // refused. Here the reader can vouch; elsewhere the message
                // names who can, and a route that works without them.
                if self.declared_here.contains(name) {
                    return format!(
                        "`{ty}` is declared without a body, so nothing here can see whether it \
                         can be written — and `Array` and `Ptr` both can. A type that is safe \
                         for two fibers to hold at once says so with `impl Share for {name}`"
                    );
                }
                let owner = home.as_ref().map_or_else(
                    || "the module that declares it".to_string(),
                    |home| format!("`{}`", home.segments().join("::")),
                );
                let from_std_core =
                    home.as_ref().is_some_and(|home| home.segments() == ["std", "core"]);
                // **`Opaque` lives only inside a `Raised`**, so the `Handoff`
                // route below is itself refused for it, and so is sending the
                // `Raised`, which stays on the fiber that caught it. Its text
                // is what crosses: `Raised::only` would hand back the
                // `Opaque` itself, which is the thing that cannot.
                if from_std_core && name == "Opaque" {
                    return format!(
                        "`{ty}` is declared without a body, so nothing here can see whether it \
                         can be written, and only {owner} may vouch for it with `impl Share`. An \
                         `Opaque` is only ever held inside a `Raised`, which stays on the fiber \
                         that caught it; send its text instead, formatted where it was caught: \
                         `failure.show()`, a `String`"
                    );
                }
                let copy = if from_std_core && name == "Array" {
                    "; or copy what the other fiber needs into a value with nothing to write: \
                     `Array::to_list(a)` for a `List` of the elements or, for bytes that are \
                     text, a `String`"
                } else {
                    ""
                };
                return format!(
                    "`{ty}` is declared without a body, so nothing here can see whether it can \
                     be written, and only {owner} may vouch for it with `impl Share`. Give it \
                     away through a `Handoff` instead, which leaves the sender nothing to \
                     write it with{copy}"
                );
            }
        }
        if self.holds_a_closure(ty, &mut Vec::new()) {
            format!(
                "`{ty}` holds a closure, and what a closure captured is not in its type — so \
                 nothing here can tell whether *that* can be written. An effect is a record \
                 of function types, so this is every capability"
            )
        } else {
            format!("`{ty}` can be written, and {written}")
        }
    }

    /// The `Region`, `Scope` or `Db` that `ty` is or holds, if any.
    ///
    /// **Asked only to explain a refusal, never to make one.** A record
    /// holding a region is refused because the region is, and the generic
    /// ``Holds` does not implement `Share`` sends the reader looking for a
    /// `mut` field that is not there; the fix is `scoped` in the child (or a
    /// lease of its own, for a `Db`), and only this can say so.
    /// `crate::REGION_TYPE`, `crate::DB_EFFECT`.
    ///
    /// What it answers is which type it found, and the subject of
    /// [`stays_on_its_fiber_because`]'s sentence: "a `Region`" for std's own,
    /// and "std's `Region`" with the reason for a user's type of that name,
    /// which the rule catches by name. Without the second, the author of a
    /// record called `Region` is told their record stays on a fiber, and has
    /// no way to see why.
    ///
    /// **A `Raised` is found here too, and this is what refuses it at a
    /// `Handoff`.** `Handoff<A>` has no `Share` bound: its send walks the
    /// value and marks what it finds. A `Raised` has no body to walk, so the
    /// walk marked the box and stopped, and the error and note inside it
    /// crossed still counted by the sender: the debug owner check trapped
    /// (status 134), and a release build let two fibers write one `mut`
    /// record that the hand-off refuses when it is sent bare. The cost is
    /// that a failure cannot be handed over as one; its text or its error
    /// can, and the refusal says how. For a `Raised` the subject names the
    /// field it sits in, since the record that holds it is what the reader
    /// is looking at.
    pub fn fiber_bound_inside(&self, ty: &Type) -> Option<(crate::FiberBound, String)> {
        self.fiber_bound_in(ty, &mut Vec::new(), &mut Vec::new())
    }

    fn fiber_bound_in(
        &self,
        ty: &Type,
        visiting: &mut Vec<String>,
        via: &mut Vec<String>,
    ) -> Option<(crate::FiberBound, String)> {
        match ty {
            Type::Tuple(items) => items.iter().find_map(|t| self.fiber_bound_in(t, visiting, via)),
            Type::Applied { head, args } => self
                .fiber_bound_in(head, visiting, via)
                .or_else(|| args.iter().find_map(|t| self.fiber_bound_in(t, visiting, via))),
            Type::Adt { name, args, home } => {
                if crate::raised_row(ty).is_some() {
                    let subject = match via.as_slice() {
                        [] => "a `Raised`".to_string(),
                        held => format!("a `Raised` (in {})", held.join(", in ")),
                    };
                    return Some((crate::FiberBound::Raised, subject));
                }
                if let Some(bound) = crate::FiberBound::of(name) {
                    let stds = home.as_ref().is_none_or(|h| h.segments() == bound.home());
                    let subject = if stds {
                        format!("a `{name}`")
                    } else {
                        format!(
                            "std's `{name}` -- which the compiler knows by name, so a type of \
                             this module's called `{name}` is held to the same rule --"
                        )
                    };
                    return Some((bound, subject));
                }
                if let Some(found) = args.iter().find_map(|t| self.fiber_bound_in(t, visiting, via)) {
                    return Some(found);
                }
                if self.effects.contains(name) || visiting.iter().any(|n| n == name) {
                    return None;
                }
                visiting.push(name.clone());
                let found = self.bodies_of_type(name, home).find_map(|v| {
                    v.fields.iter().enumerate().find_map(|(i, t)| {
                        let field = match v.labels.get(i).filter(|l| !l.is_empty()) {
                            Some(label) => format!("`{name}`'s field `{label}`"),
                            None => format!("`{name}::{}`'s field {}", v.name, i + 1),
                        };
                        via.insert(0, field);
                        let found = self.fiber_bound_in(t, visiting, via);
                        via.remove(0);
                        found
                    })
                });
                visiting.pop();
                found
            }
            _ => None,
        }
    }

    fn holds_a_closure(&self, ty: &Type, visiting: &mut Vec<String>) -> bool {
        match ty {
            Type::Fn { .. } => true,
            Type::Tuple(items) => items.iter().any(|t| self.holds_a_closure(t, visiting)),
            Type::Applied { head, args } => {
                self.holds_a_closure(head, visiting)
                    || args.iter().any(|t| self.holds_a_closure(t, visiting))
            }
            Type::Adt { name, args, home } => {
                if args.iter().any(|t| self.holds_a_closure(t, visiting)) {
                    return true;
                }
                if self.effects.contains(name) {
                    return false;
                }
                if visiting.iter().any(|n| n == name) {
                    return false;
                }
                visiting.push(name.clone());
                let found = self
                    .bodies_of_type(name, home)
                    .any(|v| v.fields.iter().any(|t| self.holds_a_closure(t, visiting)));
                visiting.pop();
                found
            }
            _ => false,
        }
    }

    fn shareable(&self, ty: &Type, visiting: &mut Vec<String>, bounded: &[String]) -> bool {
        self.shareable_with(ty, visiting, bounded, false)
    }

    /// Every known body for `name`, in scope or merely reachable.
    ///
    /// See [`TypeMap::reachable`]'s note for why the two lists are separate,
    /// and read it before adding a caller: a name in here is deliberately not
    /// in scope, so nothing that *resolves* a name the source wrote may look
    /// here. Shareability may, because it is a fact about the type. So may a
    /// record literal that already knows which type it is — that is not
    /// resolution, it is a lookup of what the expected type holds.
    pub(crate) fn bodies_of<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a VariantInfo> + 'a {
        self.variants.iter().chain(self.reachable.iter()).filter(move |v| v.type_name == name)
    }

    /// The bodies of the type `name` declared in `home`: [`Self::bodies_of`],
    /// narrowed to that declaration when this map holds it.
    ///
    /// **What this prevents: one type judged by its namesake's fields.** A
    /// module that imports `b::Cell` and reaches `a::Cell` through a function
    /// it calls holds both bodies under `Cell`, and a spawn capturing a
    /// `b::Cell` was refused because `a::Cell` has a `mut` field. With no
    /// home, or none of the bodies from it, every namesake's body is asked,
    /// as before: an answer from all of them errs toward refusing.
    pub(crate) fn bodies_of_type<'a>(
        &'a self,
        name: &'a str,
        home: &'a Option<khora_hir::ModulePath>,
    ) -> impl Iterator<Item = &'a VariantInfo> + 'a {
        let exact = home.is_some() && self.bodies_of(name).any(|v| &v.home == home);
        self.bodies_of(name).filter(move |v| !exact || &v.home == home)
    }

    /// The type parameters of the type `name` declared in `home`, by its
    /// declaration when this map recorded it there; [`Self::params_of`]
    /// otherwise.
    fn params_of_type(&self, name: &str, home: &Option<khora_hir::ModulePath>) -> Vec<String> {
        match self.adts_in.get(&(name.to_string(), home.clone())) {
            Some(found) => found.clone(),
            None => self.params_of(name),
        }
    }

    /// The type parameters of the type `name` declared in `home`.
    ///
    /// For the checker, wherever a value's own type is in hand: a field read,
    /// a record literal. By identity first, because the bare name may be a
    /// namesake's -- see [`Self::params_of_type`].
    pub(crate) fn params_of_public(
        &self,
        name: &str,
        home: &Option<khora_hir::ModulePath>,
    ) -> Vec<String> {
        self.params_of_type(name, home)
    }

    /// The type parameters of `name`, in scope or merely reachable.
    fn params_of(&self, name: &str) -> Vec<String> {
        match self.adts.get(name) {
            Some(found) => found.clone(),
            None => self.reachable_adts.get(name).cloned().unwrap_or_default(),
        }
    }

    /// Whether this module may *assert* that two fibers can hold `ty`.
    ///
    /// Opaque, or blocked only by a `Ptr`. **A pointer is refused because the
    /// compiler cannot see behind it, and that is exactly the case where the
    /// declaring module can.** A `mut` field is the opposite: there the
    /// compiler *can* see, so an assertion would be overriding knowledge rather
    /// than supplying it, and it still refuses — as does a closure field, or a
    /// field of somebody else's unshareable type. The vouch covers only what
    /// this module itself put across the ABI.
    ///
    /// `std::net::tls` is why it exists: a `rustls` configuration behind an
    /// `Arc` is immutable and safe for any number of readers, and a server that
    /// cannot be handed to the fiber answering a connection is not a server.
    /// The alternative is smuggling it across as an `Int` — the same sharing,
    /// with no review and no diagnostic if it were wrong.
    pub fn may_vouch_for(&self, ty: &Type) -> bool {
        if self.is_opaque(ty) {
            return true;
        }
        // Of the *structure*, ignoring any impl on `ty` itself — consulting
        // that would let anything vouch for itself.
        //
        // The second half matters too: an assertion on a type the compiler can
        // already see is fine is not harmless, it tells a reader something is
        // dangerous when it is not.
        self.structurally_shareable(ty, true) && !self.structurally_shareable(ty, false)
    }

    /// Whether `ty`'s *contents* allow sharing, ignoring any assertion on `ty`.
    fn structurally_shareable(&self, ty: &Type, pointers_ok: bool) -> bool {
        let Type::Adt { name, args, home } = ty else { return false };
        let parameters = self.params_of_type(name, home);
        let mapping: HashMap<&str, Type> =
            parameters.iter().map(String::as_str).zip(args.iter().cloned()).collect();
        let mut visiting = vec![name.clone()];
        self.bodies_of_type(name, home).all(|v| {
            !v.has_mutable_field()
                && v.fields.iter().all(|t| {
                    let t = unify::substitute(t, &mapping);
                    self.shareable_with(&t, &mut visiting, &[], pointers_ok)
                })
        })
    }

    fn shareable_with(
        &self,
        ty: &Type,
        visiting: &mut Vec<String>,
        bounded: &[String],
        pointers_ok: bool,
    ) -> bool {
        match ty {
            // A row variable is not a value and carries none: `'e` is how a
            // function fails, and nobody hands a failure to a fiber. Only a
            // *type* the caller chooses has to be asked about.
            Type::Param(name) if name.starts_with('\'') => true,
            Type::Param(name) => bounded.iter().any(|b| b == name),
            Type::Fn { .. } => false,
            Type::Tuple(items) => {
                items.iter().all(|t| self.shareable_with(t, visiting, bounded, pointers_ok))
            }
            Type::Applied { head, args } => {
                self.shareable_with(head, visiting, bounded, pointers_ok)
                    && args
                        .iter()
                        .all(|t| self.shareable_with(t, visiting, bounded, pointers_ok))
            }
            Type::Adt { name, args, home } => {
                // Arguments included, because a type with no body does not
                // necessarily *hold* its parameters: `SharedFn<Request,
                // Response, 'e>` describes a call, and its `Request` is built
                // inside the fiber that answers it. Asking about them would
                // refuse the one thing the wrapper exists to allow. An impl
                // asserts for every instantiation, which is what makes it
                // something you have to be trusted to write.
                // `traits::check` refuses an impl the module was not allowed
                // to write, and a refused program is not compiled, so trusting
                // one here cannot outlive the diagnostic. By the name alone:
                // `Share` is the compiler's marker, the same one whichever
                // module's declaration of it a file holds.
                if self.traits.find_in(SHARE, None, &[], ty).is_some() {
                    return true;
                }
                if self.is_opaque(ty) {
                    return false;
                }
                if !args.iter().all(|t| self.shareable_with(t, visiting, bounded, pointers_ok)) {
                    return false;
                }
                // A type may contain itself, so an in-progress name answers
                // "yes" — anything genuinely unshareable in the cycle is found
                // by the field that is not the recursive one.
                if visiting.iter().any(|n| n == name) {
                    return true;
                }
                // **A `Scope` does not cross, though it is an effect.** Its
                // one operation defers into a region, and a region's
                // finalizers must run on the fiber that deferred them.
                // `crate::REGION_TYPE`. **Nor does a `Db`**, which drives a
                // connection its fiber writes: `crate::DB_EFFECT`. A
                // `Region` needs no line here: it is opaque and std declares
                // no `Share` for it, which refuses it above.
                if crate::stays_on_its_fiber(name) {
                    return false;
                }
                // A handler's operations are closures whose captures were
                // checked where the handler was written, so they are not asked
                // about again here — see the note above.
                if self.effects.contains(name) {
                    return true;
                }
                // **A type with no body has to say.** Nothing here can see
                // inside `pub type Array<A>;`, and "no mutable field is
                // visible" is the wrong default in the direction that matters:
                // `Array::set` writes, `Ptr` points at foreign memory, and a
                // runtime handle may hold a lock. Without this line, two fibers
                // writing one array compiles.
                //
                // So it is declared, with `impl Share for T` — the trade
                // `unsafe impl Sync` makes, minus a keyword this language does
                // not have. `docs/design/sharing.md`.
                // Declared field types speak in the *type's* parameters —
                // `Cons(A, List<A>)` — not the enclosing function's, so they
                // have to be substituted before anything is asked of them.
                // Reading `A` as a rigid parameter of the caller makes every
                // generic container unshareable, `List` included.
                let parameters = self.params_of_type(name, home);
                let mapping: HashMap<&str, Type> = parameters
                    .iter()
                    .map(String::as_str)
                    .zip(args.iter().cloned())
                    .collect();
                visiting.push(name.clone());
                let ok = self
                    .bodies_of_type(name, home)
                    .all(|v| {
                        !v.has_mutable_field()
                            && v.fields.iter().all(|t| {
                                let t = unify::substitute(t, &mapping);
                                self.shareable_with(&t, visiting, bounded, pointers_ok)
                            })
                    });
                visiting.pop();
                ok
            }
            // Foreign memory: nothing on this side of the ABI knows what is
            // behind it or who else writes there.
            //
            // `pointers_ok` is set only by `may_vouch_for`, which asks a
            // different question — not "is this shareable" but "is a pointer
            // the *only* reason it is not".
            Type::Ptr => pointers_ok,
            _ => true,
        }
    }

}

/// The sentence every refusal of a `Region`, `Scope` or `Db` crossing ends
/// with.
///
/// One function, because the spawn capture, the handler capture and the
/// `Share` bound each refuse the same crossing, and a reader who meets two of
/// them should be told the same fix: `scoped` inside the child for a region,
/// and a lease of its own for a `Db`.
///
/// **The fix it names works in any function**, including one with a `scope`
/// of its own: what `scoped` hands its body, a named function or a lambda,
/// shadows the enclosing `scope`. Before that held, a lambda there used the
/// enclosing one and was refused by this very message, which sent a reader
/// in a circle; `regions_stay_home::the_lambda_rewrite_compiles_inside_a_scope`
/// keeps it from coming back. `with_db`'s body is handed its `db` the same
/// way, and `db_stays_home::a_spawn_that_takes_its_own_lease_compiles` keeps
/// that rewrite compiling.
///
/// The `Db` rewrite names `postgres::pool::with_db`, the lease a reader is
/// most likely holding; a `Db` from anywhere else is refused the same, and
/// the sentence's first half is what applies to it.
pub fn stays_on_its_fiber_because(bound: crate::FiberBound, subject: &str) -> String {
    match bound {
        crate::FiberBound::Region | crate::FiberBound::Scope => format!(
            "{subject} stays on the fiber that opened it, so that its finalizers run on the \
             fiber that deferred them. To release something the child acquires, give the \
             child a scope of its own, `Fiber::spawn(fn () => scoped(work))`"
        ),
        crate::FiberBound::Db => format!(
            "{subject} stays on the fiber it was installed on, because it drives a connection \
             that fiber writes, and a fiber spawned inside a `with_db` body cannot use that \
             body's `db`: take a lease in the spawned fiber instead, \
             `Fiber::spawn(fn () => with_db(pool, work))`"
        ),
        crate::FiberBound::Raised => format!(
            "{subject} stays on the fiber that caught it, because the error and the note \
             inside it are counted by that fiber alone. Send what the other fiber needs from \
             it instead: its text, formatted where it was caught (`failure.show()`, a \
             `String`), or its error, `Raised::only(failure)`, when that error type is `Share`"
        ),
    }
}

/// One view of every type in the program in `files`.
///
/// **Not its signatures.** Keyed by bare name, two modules' functions of one
/// name collapse to whichever file comes first, and every reader of such a
/// map has been a namesake bug waiting for a program to name a function
/// `bind`. Code generation keys them by what they name instead, so
/// `signatures` here is empty, and stays that way for nobody to read.
///
/// Each file's own map already carries what it imported, so the union repeats
/// itself. Variants are deduplicated by type and case because a *tag is an
/// index into its type's variant list* — counting `Option::Some` twice would
/// renumber `None`.
///
/// Here rather than in code generation because layout is decided from it
/// ([`crate::unboxed::of_program`]), and the checker asks layout questions a
/// build would otherwise be the first to answer.
pub fn merged_types(db: &dyn Db, files: &[SourceFile]) -> TypeMap {
    let mut out = TypeMap::default();
    for file in files {
        let map = type_map(db, *file);
        for variant in &map.variants {
            // Keyed by the *declaration*, not by the spelling. Deduplicating on
            // `(type_name, name)` alone kept whichever module was merged first
            // and silently dropped the other, so a program with two `Point`s
            // compiled one of them twice. Errata 46.
            if !out.variants.iter().any(|v| {
                v.type_name == variant.type_name
                    && v.name == variant.name
                    && v.home == variant.home
            }) {
                out.variants.push(variant.clone());
            }
        }
        // **Keyed by module as well as name, and nothing keyed by name
        // alone.** Two modules declaring one type name each keep their own
        // parameters here. `adts`, `kinds` and `traits.traits` are left empty
        // on purpose: merged by bare name they hold whichever namesake's file
        // came first, so a reader of them gets a declaration chosen by file
        // order. Nothing that reads this map needs them -- layout and drop
        // glue ask `adts_in`, shareability asks the type's home, and impl
        // selection builds its own view (`mono`).
        for (key, generics) in &map.adts_in {
            out.adts_in.entry(key.clone()).or_insert_with(|| generics.clone());
        }
        for imp in &map.traits.impls {
            // By the *type*, not by its name. Two modules may each declare an
            // `Entry`, and deduplicating on the name kept one impl and dropped
            // the other -- so the call that needed the dropped one resolved to
            // the trait's bodyless method. Errata 62, and the same shape as
            // the variant rule above it.
            //
            // And by the trait's arguments, for the same reason on the other
            // side: `Convert<String>` and `Convert<Bool>` for one type are two
            // impls, and merging them by the trait's name kept one. And by the
            // trait's module: `a`'s `Describe` and `b`'s are two traits.
            if !out.traits.impls.iter().any(|o| {
                o.trait_key == imp.trait_key && o.trait_home == imp.trait_home && o.target() == imp.target()
            }) {
                out.traits.impls.push(imp.clone());
            }
        }
        for own in &map.traits.inherent {
            if !out.traits.inherent.iter().any(|o| {
                o.head == own.head
                    && traits::home_of(&o.self_type) == traits::home_of(&own.self_type)
                    && o.methods == own.methods
            }) {
                out.traits.inherent.push(own.clone());
            }
        }
    }
    out
}

/// [`merged_types`] over the program in `root`, once per change to it.
#[salsa::tracked(returns(ref))]
pub fn program_types(db: &dyn Db, root: khora_db::SourceRoot) -> TypeMap {
    merged_types(db, root.files(db))
}

#[salsa::tracked(returns(ref))]
pub fn type_map(db: &dyn Db, file: SourceFile) -> TypeMap {
    let parse = khora_db::parse(db, file);
    // What every type name in this file refers to, worked out before any of
    // them is read: a type is a declaration rather than a spelling, and this is
    // the only thing that knows which declaration. Errata 46.
    let homes = type_homes(db, file);
    // Everything this file declares is declared here, which is the home every
    // `VariantInfo` below is recorded under.
    let here = khora_hir::item_map(db, file).module.clone();
    let mut map = TypeMap { homes: homes.clone(), module: here.clone(), ..TypeMap::default() };
    // Which of each type's parameters are const, so `Matrix<const R, const C>`
    // gets the kind `Int -> Int -> *` rather than `* -> * -> *`.
    let mut consts: HashMap<String, Vec<bool>> = HashMap::new();

    for (index, decl) in parse.source_file().decls().enumerate() {
        match decl {
            // A test takes nothing, returns nothing, and can fail. The row is
            // *opened* where the body is checked, because a test may fail any
            // way it likes.
            // A bench has the same signature, and leaving it out fails
            // quietly: no signature, no registered instance, no declared body,
            // and the entry point finds nothing to point at. The build
            // succeeds and reports `no benchmarks`.
            ast::Decl::Test(_) | ast::Decl::Bench(_) => {
                map.signatures.insert(
                    khora_hir::test_key(index),
                    Signature {
                        is_extern: false,
                        generics: Vec::new(),
                        bounds: Vec::new(),
                        requires: Type::empty_row(),
                        raises: Type::row(vec![(FAILED.to_string(), Type::adt(FAILED))], None),
                        params: Vec::new(),
                        ret: Type::Unit,
                        names: Vec::new(),
                    },
                );
            }
            ast::Decl::Fn(f) => {
                let Some(name) = f.name().and_then(|n| n.ident()) else { continue };
                let generics = generic_names(f.type_params().as_ref());
                let bounds = bound_lists(f.type_params().as_ref(), &generics, homes);
                let params = f
                    .params()
                    .map(|list| {
                        list.params().map(|p| type_of_syntax(p.ty().as_ref(), &generics, homes)).collect()
                    })
                    .unwrap_or_default();
                let ret = f
                    .return_type()
                    .map_or(Type::Unit, |t| type_of_syntax(Some(&t), &generics, homes));
                let requires =
                    row_of_syntax(
                        f.with_clause().and_then(|c| c.row()).as_ref(),
                        crate::syntax::RowClause::Requires,
                        &generics,
                        homes,
                    );
                let requires = match f.is_extern() && f.body().is_none() {
                    true => crate::foreign_calls::with_foreign(db, file, requires),
                    false => requires,
                };
                let raises =
                    row_of_syntax(
                        f.raises_clause().and_then(|c| c.row()).as_ref(),
                        crate::syntax::RowClause::Raises,
                        &generics,
                        homes,
                    );
                map.signatures.insert(
                    name,
                    Signature {
                        is_extern: f.is_extern(),
                        generics,
                        bounds,
                        requires,
                        raises,
                        params,
                        ret,
                        names: Signature::names_of(&f),
                    },
                );
            }
            // What another module calls to get the constant's value. Never
            // looked up in this file, where a mention is the initializer.
            ast::Decl::Const(c) if khora_hir::is_importable_const(&c) => {
                let name = match c.pat() {
                    Some(ast::Pat::Ident(p)) => p.name().and_then(|n| n.ident()),
                    _ => None,
                };
                let Some(name) = name else { continue };
                map.signatures.insert(
                    name,
                    Signature {
                        is_extern: false,
                        generics: Vec::new(),
                        bounds: Vec::new(),
                        requires: Type::empty_row(),
                        raises: Type::empty_row(),
                        params: Vec::new(),
                        ret: type_of_syntax(c.ty().as_ref(), &[], homes),
                        names: Vec::new(),
                    },
                );
            }
            // An effect *is* a record of function types — `effect Ledger
            // { get: String -> Int }` and `type Ledger = { get: (String) -> Int }`
            // describe the same value. Collecting it as one keeps handlers,
            // field access and reference counting on the paths that already
            // work. `docs/design/effects.md` says as much: the shape "is a
            // record of function types".
            ast::Decl::Effect(e) => {
                let Some(name) = e.name().and_then(|n| n.ident()) else { continue };
                let generics = generic_names(e.type_params().as_ref());
                consts.insert(name.clone(), vec![false; generics.len()]);
                map.adts.insert(name.clone(), generics.clone());
                map.adts_in.insert((name.clone(), here.clone()), generics.clone());

                let mut labels = Vec::new();
                let mut fields = Vec::new();
                for op in e.operations() {
                    let Some(label) = op.name().and_then(|n| n.ident()) else { continue };
                    labels.push(label);
                    fields.push(type_of_syntax(op.ty().as_ref(), &generics, homes));
                }
                map.effects.insert(name.clone());
                map.declared_here.insert(name.clone());
                map.variants.push(VariantInfo {
                    type_name: name.clone(),
                    home: here.clone(),
                    name,
                    fields,
                    labels,
                    // An effect's operations are a handler's fields, and a
                    // handler is built once and read.
                    mutable: Vec::new(),
                    // Whoever supplies a handler builds one, from anywhere.
                    public: Vec::new(),
                });
            }
            ast::Decl::Type(t) => {
                let Some(type_name) = t.name().and_then(|n| n.ident()) else { continue };
                let generics = generic_names(t.type_params().as_ref());
                let is_const: Vec<bool> = t
                    .type_params()
                    .map(|p| p.params().map(|g| g.is_const()).collect())
                    .unwrap_or_default();
                consts.insert(type_name.clone(), is_const);
                map.adts.insert(type_name.clone(), generics.clone());
                map.adts_in.insert((type_name.clone(), here.clone()), generics.clone());
                map.declared_here.insert(type_name.clone());
                // `type Point = { x: Int, y: Int }` is one variant carrying
                // named fields — the same shape a constructor already has, so
                // field access, construction and drop glue are all reused.
                if let Some(ast::Type::Record(r)) = t.definition() {
                    let (labels, fields) = record_fields(&r, &generics, homes);
                    let mutable = r.fields().map(|f| f.is_mut()).collect();
                    // Which fields are `pub`. A record with no fields gets
                    // `[]`, "all public", and has nothing to hide.
                    let public: Vec<bool> = r.fields().map(|f| f.is_pub()).collect();
                    map.variants.push(VariantInfo {
                        type_name: type_name.clone(),
                        home: here.clone(),
                        name: type_name.clone(),
                        fields,
                        labels,
                        mutable,
                        public,
                    });
                }
                // **`type UserId = Int;` is a type of its own, and now has a
                // way in and out.**
                //
                // It was already distinct — nothing would accept a `UserId`
                // where an `Int` was wanted, which is the point — but it had
                // no constructor, no pattern and no field, so nothing could
                // convert either way and the type was uninhabitable. Somebody
                // reached for `type Books = Dict<Currency, Bucket>;`, got nine
                // errors, and wrote the two-parameter type out longhand at
                // eight call sites.
                //
                // One positional field, which is the shape a tuple-carrying
                // variant case already has — so `UserId(7)` to make one and
                // `match id { UserId(v) => v }` to take it apart both come
                // from machinery that was already there, and so do drop glue
                // and code generation.
                //
                // A declaration with *no* definition — `pub type Ptr;` — is
                // opaque and gets none of this, which is why the definition is
                // matched rather than assumed.
                match t.definition() {
                    Some(ast::Type::Record(_)) | Some(ast::Type::Variant(_)) | None => {}
                    Some(underlying) => {
                        let inner = type_of_syntax(Some(&underlying), &generics, homes);
                        map.variants.push(VariantInfo {
                            type_name: type_name.clone(),
                            home: here.clone(),
                            name: type_name.clone(),
                            fields: vec![inner],
                            labels: Vec::new(),
                            mutable: vec![false],
                            public: vec![t.is_open_newtype()],
                        });
                    }
                }
                if let Some(ast::Type::Variant(v)) = t.definition() {
                    for case in v.cases() {
                        let Some(name) = case.name().and_then(|n| n.ident()) else { continue };
                        let fields = case
                            .fields()
                            .map(|list| {
                                list.fields()
                                    .map(|f| type_of_syntax(f.ty().as_ref(), &generics, homes))
                                    .collect()
                            })
                            .or_else(|| {
                                case.tuple_fields().map(|list| {
                                    list.types()
                                        .map(|t| type_of_syntax(Some(&t), &generics, homes))
                                        .collect()
                                })
                            })
                            .unwrap_or_default();
                        let labels = case
                            .fields()
                            .map(|list| {
                                list.fields()
                                    .filter_map(|f| f.name().and_then(|n| n.ident()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mutable = case
                            .fields()
                            .map(|list| list.fields().map(|f| f.is_mut()).collect())
                            .unwrap_or_default();
                        map.variants.push(VariantInfo {
                            type_name: type_name.clone(),
                            home: here.clone(),
                            name,
                            fields,
                            labels,
                            mutable,
                            // A case's payload is public: matching on it is
                            // what a variant is for. A newtype over the
                            // variant is how its shape is hidden.
                            public: Vec::new(),
                        });
                    }
                }
            }
            _ => {}
        }
    }

    map.signatures.extend(traits::impl_signatures(&parse.source_file(), homes));
    map.traits = traits::collect(&parse.source_file(), homes);

    // What this file's `derive` clauses expanded to, read by the same two
    // functions that just read the written impls — nothing downstream can tell
    // the difference, which is the design. See `khora_hir::derive`.
    //
    // Appended rather than prepended, so a type that both derives `Eq` and
    // writes one gets the duplicate reported against the `derive`: the shorter
    // of the two things to delete.
    let expanded = khora_hir::derive::derived(db, file);
    map.signatures.extend(traits::impl_signatures(&expanded.source_file(), homes));
    let mut generated = traits::collect(&expanded.source_file(), homes);
    debug_assert_eq!(generated.impls.len(), expanded.impls.len());
    for (imp, from) in generated.impls.iter_mut().zip(&expanded.impls) {
        // The range it was collected with is an offset into generated text and
        // means nothing here. `khora_hir::derive` explains why the `derive` is
        // the right thing to point at instead.
        imp.range = from.at;
    }
    map.traits.impls.append(&mut generated.impls);

    // Every impl so far is this file's: where its bodies are, and whose
    // methods' signatures the keys in `signatures` are -- an imported
    // namesake's go to `methods_in` instead of overwriting them.
    for imp in &mut map.traits.impls {
        imp.written_in = here.clone();
    }
    let own: Vec<(Vec<String>, Option<khora_hir::ModulePath>)> = map
        .traits
        .impls
        .iter()
        .map(|imp| (trait_method_keys(imp), traits::home_of(&imp.self_type)))
        .chain(
            map.traits
                .inherent
                .iter()
                .map(|imp| (inherent_method_keys(imp, &imp.methods), traits::home_of(&imp.self_type))),
        )
        .collect();
    for (keys, home) in own {
        let Some(home) = home else { continue };
        for key in keys {
            if map.signatures.contains_key(&key) {
                map.method_homes.insert(key, home.clone());
            }
        }
    }

    // What this file imported, under the names it uses for them. Without this
    // a cross-module call resolves and then type checks against nothing, which
    // is a *false pass* — strictly worse than the unresolved-name error it
    // replaced.
    import_types(db, file, &mut map, &mut consts);
    trait_names_on_impls(&mut map);

    map.kinds = traits::kinds(&map.adts, &consts);
    map
}

/// Gives each trait impl's methods the *trait's* parameter names.
///
/// **An impl's parameter names are local to its body**, and the labels a
/// caller writes are the trait's -- otherwise `x.greet(loud: true)` and
/// `Conn::greet(x, shout: true)` could both be accepted for one function. The
/// checker cannot settle that at the call: `Conn::greet(c, ..)` reaches the
/// impl through the type alone, and a file that imported only `Conn` has no
/// `Greeter::greet` to read the names from. So they are settled here, in the
/// file that writes the impl, where the trait has to be in scope for the
/// `impl` to resolve at all; the signature carries them from then on, and
/// every import copies it whole.
///
/// A trait this file cannot see leaves the impl's own names. That impl is
/// already refused for naming an unknown trait, so its labels do not matter.
fn trait_names_on_impls(map: &mut TypeMap) {
    let settled: Vec<(String, Vec<Option<String>>)> = map
        .signatures
        .keys()
        .filter_map(|key| {
            let (trait_key, rest) = key.split_once('#')?;
            if trait_key.is_empty() {
                return None;
            }
            let trait_name = trait_key.split('<').next().unwrap_or(trait_key);
            let method = rest.rsplit("::").next().unwrap_or(rest);
            let declared = map.signatures.get(&format!("{trait_name}::{method}"))?;
            Some((key.clone(), declared.names.clone()))
        })
        .collect();
    for (key, names) in settled {
        if let Some(signature) = map.signatures.get_mut(&key) {
            signature.names = names;
        }
    }
}

/// Whether `head` names a type a program can write without importing it.
///
/// The list is short and closed: these are the types the language spells and
/// no module declares, so no `import` line could ever bring one in.
fn is_builtin_head(head: &str) -> bool {
    matches!(head, "Int" | "Float" | "Bool" | "Char" | "String" | "Ptr" | "()")
        || head.starts_with('I')
            && head[1..].parse::<u32>().is_ok()
        || head.starts_with('U')
            && head[1..].parse::<u32>().is_ok()
}

/// The signature keys of a trait impl's own methods: `Describe#Entry::describe`.
fn trait_method_keys(imp: &traits::ImplDef) -> Vec<String> {
    let Some(head) = imp.head() else { return Vec::new() };
    imp.methods.iter().map(|m| traits::method_key(&imp.trait_key, &head, m)).collect()
}

/// The signature keys of `methods` of an inherent impl: `#Entry::tag`.
fn inherent_method_keys(imp: &traits::InherentImpl, methods: &[String]) -> Vec<String> {
    methods.iter().map(|m| traits::method_key("", &imp.head, m)).collect()
}

/// Whether `map` already holds `imp`: the same trait, at the same
/// arguments, for the same type.
///
/// **The type and the trait, each with its module.** Compared by the
/// type's name, the second of two imported `Entry`s was taken for the first
/// and its impl dropped, and every use of it refused as "`Entry` does not
/// implement `Describe`".
fn holds_impl(map: &TypeMap, imp: &traits::ImplDef) -> bool {
    map.traits.impls.iter().any(|i| {
        i.trait_key == imp.trait_key && i.trait_home == imp.trait_home && i.target() == imp.target()
    })
}

/// Whether an impl from another module may join this file's impls.
///
/// **What this prevents: a `${..}` hole, operator or bound calling a trait it
/// does not mean.** `std::core`'s `impl Show for Int` reaches every file, and
/// in a module that declares a `Show` of its own the name means the module's
/// trait: joined, `std`'s impl answered for it, and `Show::show(n, 1, 2)` on
/// an `Int` would call `std`'s one-parameter `show`. So an impl of
/// `std::core`'s trait stays out where the trait's name means another one --
/// it is kept in [`TypeMap::shadowed_core_impls`], where the checker asks
/// whether it would have answered.
///
/// Every other impl joins, a namesake's included. `a::Entry`'s impl in a
/// file with an `Entry` of its own is the impl of a type that file can hold
/// under an alias or from a call, and keeping it out refused every use of
/// one: "`Entry` does not implement `Describe`". What keeps it from
/// answering for the file's own `Entry`, or for the file's own `Describe`,
/// is that every lookup compares modules ([`traits::Traits::find_in`]), and
/// what keeps it from being judged against them is that an impl is judged
/// where it is written ([`traits::check`]).
fn belongs_here(map: &TypeMap, imp: &traits::ImplDef) -> bool {
    let core = khora_hir::ModulePath::new(vec!["std".to_string(), "core".to_string()]);
    if imp.trait_home.as_ref() != Some(&core) {
        return true;
    }
    let trait_is_another = map.homes.is_trait(&imp.trait_name)
        && match map.homes.of(&imp.trait_name) {
            Some((here, _)) => here != core,
            None => false,
        };
    // **A trait this file holds without writing its name.** `std::core`'s
    // `Show` arrives with its impls on the builtins, so a `${..}` hole can
    // reach it; one of another module's arrives with that module's type.
    let held_is_another = map
        .traits
        .traits
        .get(&imp.trait_name)
        .is_some_and(|held| held.home.as_ref().is_some_and(|home| home != &core));
    !trait_is_another && !held_is_another
}

/// Copies `std::core`'s trait impls **on builtin types** into `map`.
///
/// **The same argument as [`import_inherent`], one level up.** An impl arrives
/// in a module with its trait or with its type, and both routes miss
/// `impl Ord for String`: `String` is a builtin, so no `import` line mentions
/// it, and that leaves importing `Ord` as the only way. So
///
/// ```khora
/// import std::core::{Dict};          // no `Ord`
/// fn lookup(t: Dict<String, Thing>, k: String) -> Bool { Dict::contains(t, k) }
/// ```
///
/// was told ``String` does not implement `Ord`` — about a type that has
/// implemented it since `std::core` was written, in a message a reader has no
/// way to act on except by guessing.
///
/// It was worse than a wrong message. Adding `Ord` to the import fixes it, and
/// then `unused-import` reports `Ord` as unused, because satisfying a bound is
/// not a *use* the lint counts — so following the compiler's own advice puts
/// the error back. Two people hit that loop independently.
///
/// Only builtin heads, and only from `std::core`. Bringing every impl across
/// would put methods within reach of a file that cannot name the type, which
/// is what the import rule is for everywhere else.
///
/// **And only where the trait's name means `std::core`'s trait.** A program
/// may declare its own `trait Show`, and these arrived by the bare name: each
/// of `std`'s twelve `impl Show` on a builtin was then judged against the
/// program's trait -- twelve errors at the end of a file whose own impl was
/// correct -- and, past that, answered for it, so `Show::show(n, 1, 2)` on an
/// `Int` would have called `std`'s one-parameter `show` with three arguments.
/// What it costs: in such a file the builtins have none of `std`'s impls of
/// that trait, which is what the file's own name for it says.
pub(crate) fn import_builtin_impls(exported: &TypeMap, map: &mut TypeMap) {
    let (arriving, kept_out): (Vec<traits::ImplDef>, Vec<traits::ImplDef>) = exported
        .traits
        .impls
        .iter()
        .filter(|i| i.head().is_some_and(|head| is_builtin_head(&head)))
        .cloned()
        .partition(|i| belongs_here(map, i));
    for imp in kept_out {
        // **Kept out of the trait, not out of the type.** `Int::cmp(a, b)`
        // names `Int`, and `std`'s `impl Ord for Int` is what answers it in a
        // module with an `Ord` of its own, as everywhere else; only a call
        // through the trait's name is the module's. So the impl's own method
        // signatures (`Ord#Int::cmp`) come across, never the trait's
        // (`Ord::cmp`, which here is the module's).
        if let Some(head) = imp.head() {
            let impl_prefix = format!("{}#{head}::", imp.trait_key);
            for (key, signature) in &exported.signatures {
                if key.starts_with(&impl_prefix) {
                    map.signatures.entry(key.clone()).or_insert_with(|| signature.clone());
                }
            }
        }
        note_kept_out(map, &imp);
    }
    for imp in arriving {
        if holds_impl(map, &imp) {
            continue;
        }
        let mut imp = imp;
        imp.local = false;
        map.traits.impls.push(imp);
    }

    // The trait definition travels with the impl. Without it `satisfies` finds
    // the impl and `check_bounds` skips the whole question, because a trait it
    // does not know is one it declines to report on -- so a *missing* impl
    // would go unreported instead. Both halves of the bug were the same gap.
    //
    // And so do the signatures, which is what makes the impl *callable* rather
    // than merely known. `Expr::Shown` -- the `${..}` hole the interpolation
    // desugaring writes -- resolves `Show::show` without the module having
    // named `Show`, and needs the trait's own signature to instantiate against
    // and the impl's to emit. Nothing here is reachable by writing a name, so
    // this cannot put a method within reach of a file that could not already
    // call it.
    for imp in &map.traits.impls {
        if let Some(def) = exported.traits.traits.get(&imp.trait_name) {
            map.traits
                .traits
                .entry(imp.trait_name.clone())
                .or_insert_with(|| def.clone());
        }
        let Some(head) = imp.head() else { continue };
        let trait_prefix = format!("{}::", imp.trait_name);
        let impl_prefix = format!("{}#{head}::", imp.trait_key);
        for (key, signature) in &exported.signatures {
            if key.starts_with(&trait_prefix) || key.starts_with(&impl_prefix) {
                map.signatures.entry(key.clone()).or_insert_with(|| signature.clone());
            }
        }
    }
}

/// Records `imp`, an impl kept out of `map` by [`belongs_here`], when it is
/// one of `std::core`'s traits; see [`TypeMap::shadowed_core_impls`].
fn note_kept_out(map: &mut TypeMap, imp: &traits::ImplDef) {
    let from_core = imp.trait_home.as_ref().is_some_and(|h| h.segments() == ["std", "core"]);
    let known = map
        .shadowed_core_impls
        .iter()
        .any(|i| i.trait_key == imp.trait_key && i.target() == imp.target());
    if from_core && !known {
        map.shadowed_core_impls.push(imp.clone());
    }
}

/// The traits `core` declares that `map`'s names resolve elsewhere; see
/// [`TypeMap::shadowed_core_traits`].
fn shadowed_core_traits(core: &TypeMap, map: &TypeMap) -> Vec<String> {
    let mut out: Vec<String> = core
        .traits
        .traits
        .iter()
        .filter(|(_, def)| def.home.as_ref() == core.module.as_ref())
        .filter(|(name, _)| {
            map.homes.is_trait(name)
                && map.homes.of(name).is_some_and(|(home, _)| Some(&home) != core.module.as_ref())
        })
        .map(|(name, _)| name.clone())
        .collect();
    out.sort();
    out
}

/// Whether `imp` is one of `std::core`'s own `Iterable` impls: `std::core`'s
/// trait, for a type `std::core` declares.
///
/// **These four travel with their trait and never with their type.** Every
/// other impl rides in with either half, so importing `Vector` brought
/// `Iterable for Vector` and the trait with it -- and a program's own
/// `trait Mine { fn iter(self) -> Int; }`, implemented for `Vector`, had its
/// `v.iter()` refused as ambiguous with a trait the file never named. A `for`
/// does not need them here: it reads [`TypeMap::core_iterables`]. What it
/// costs: `Vector::iter(v)` and `v.iter()` want `Iterable` imported, as a
/// trait's methods do whenever the trait is not reached through a type.
///
/// **The type's module as well as the trait's.** A program's own
/// `impl Iterable for Deck` is an ordinary impl and travels with `Deck`, as
/// `impl Show for Deck` does. Matched on the trait alone it was taken for one
/// of these four, and `Deck` was walkable in the file that wrote the impl and
/// nowhere else: "`Deck` is neither", in every module that imported it.
fn is_core_iterable(imp: &traits::ImplDef) -> bool {
    let core = khora_hir::ModulePath::new(vec!["std".to_string(), "core".to_string()]);
    imp.trait_name == crate::ITERABLE
        && imp.trait_home.as_ref() == Some(&core)
        && traits::home_of(&imp.self_type).as_ref() == Some(&core)
}

/// `std::core`'s impls of its own `Iterable`, each with its `iter` signature.
///
/// The trait's home as well as its name, because a `std::core` that declared
/// nothing of the kind -- a test's stub -- may still have a namesake impl.
/// See [`TypeMap::core_iterables`] for why these do not join the file's impls.
fn core_iterables(core: &TypeMap) -> Vec<(traits::ImplDef, Signature)> {
    core.traits
        .impls
        .iter()
        .filter(|i| is_core_iterable(i))
        .filter_map(|i| {
            let key = traits::method_key(&i.trait_key, &i.head()?, "iter");
            Some((i.clone(), core.signatures.get(key.as_str())?.clone()))
        })
        .collect()
}

/// Brings every inherent impl of an imported module into view.
///
/// Every one, not only the ones whose type was named in the import. A value can
/// arrive without its type ever being written down — `req.params` has type
/// `Params`, and `req.params.get(..)` should work whether or not the file
/// imported `Params` — and there is nothing to shadow, since an inherent impl
/// is not a name but a method reached by having a value.
///
/// **What gates it is `pub`, not the import.** The copy is marked `foreign`, so
/// `InherentImpl::visible` answers for another module and only exported methods
/// bring a signature across: a hidden method is not merely unreachable, its
/// type is not here to be read.
pub(crate) fn import_inherent(exported: &TypeMap, map: &mut TypeMap) {
    for imp in &exported.traits.inherent {
        // Marked before the duplicate check, or the same impl arrives once per
        // origin: the guard has to compare what would actually be pushed.
        let mut imp = imp.clone();
        imp.foreign = true;
        if map.traits.inherent.contains(&imp) {
            continue;
        }
        let keys = inherent_method_keys(&imp, &imp.exported);
        map.take_methods(exported, keys, traits::home_of(&imp.self_type).as_ref());
        map.traits.inherent.push(imp);
    }
}

/// Copies the declarations a file imported into its own view.
///
/// Reads only the *defining* file's `type_map`, so this stays incremental: a
/// body edit in one module cannot invalidate another module's types.
pub(crate) fn import_types(
    db: &dyn Db,
    file: SourceFile,
    map: &mut TypeMap,
    consts: &mut HashMap<String, Vec<bool>>,
) {
    let scope = khora_hir::file_scope(db, file);
    let Some(root) = khora_db::source_root(db) else { return };
    let graph = khora_hir::module_graph(db, root);

    // **A builtin's methods need no import, because the builtin does not.**
    //
    // `Int`, `String`, `Array` and the rest are spelled without importing
    // anything, and their methods live in inherent impls in `std::core`. Those
    // impls used to arrive only through [`import_inherent`], which runs once
    // per *imported origin* -- so a file that imported nothing from
    // `std::core` got none of them, and
    //
    //     fn describe(v: Int) -> String { Int::to_string(v) }
    //
    // was told "`Int` is not a trait with a function named `to_string`". Adding
    // an unrelated `import std::core::{Show};` fixed it, which is the shape of
    // the bug: the *presence* of an import mattered and its contents did not.
    //
    // A first program has no imports. Errata 58.
    let core = khora_hir::ModulePath::new(vec!["std".to_string(), "core".to_string()]);
    if let Some(source) = graph.file(&core) {
        if source != file {
            let core = type_map(db, source);
            import_inherent(core, map);
            // And the *trait* impls on those same builtins, for the reason
            // written on the function: `impl Ord for String` has no import
            // line that could bring it, because `String` has none.
            import_builtin_impls(core, map);
            // Before `core`'s impls are judged here, which names here mean
            // one of its traits and which another.
            map.shadowed_core_traits = shadowed_core_traits(core, map);
            // And the `Iterable` impls, for a `for` alone, so a loop over a
            // `Vector` that a call handed this file walks it. See
            // `TypeMap::core_iterables`.
            map.core_iterables = core_iterables(core);
        }
    }

    for origin in &scope.origins {
        let (local, module, name, kind) =
            (&origin.local, &origin.module, &origin.name, &origin.kind);
        let Some(source) = graph.file(module) else { continue };
        if source == file {
            continue;
        }
        let exported = type_map(db, source);
        import_inherent(exported, map);
        // **Every declaration's parameters, by identity.** `adts` is keyed by
        // the name this file writes, so `import zz::{Pair as ZPair}` beside
        // `import aa::{Pair}` files `zz`'s `Pair<V, K>` under `ZPair` and
        // `aa`'s `Pair<K, V>` under `Pair` -- and a value of `zz::Pair`
        // carries its declared name, `Pair`. Its fields were read at `aa`'s
        // parameter order: `ZPair<String, Int>`'s `first` checked as a
        // `String`, compiled as an `Int`, and the binary crashed.
        for (key, generics) in &exported.adts_in {
            map.adts_in.entry(key.clone()).or_insert_with(|| generics.clone());
        }

        match kind {
            // A constant with a type written on it is a function of no
            // arguments to a file that imports it, and arrives as one; without
            // one it has no signature to arrive.
            khora_hir::ItemKind::Function | khora_hir::ItemKind::Const => {
                // `entry` rather than `insert`: a file's own declaration wins
                // over an import of the same name, which is what shadowing
                // means everywhere else in the language.
                if let Some(signature) = exported.signatures.get(name.as_str()) {
                    map.signatures.entry(local.clone()).or_insert_with(|| signature.clone());
                    // **And the bodies its signature names.** A call hands
                    // this file values of those types -- an error it raises
                    // above all -- that it may never import. Without them
                    // `ChildFailed`, raised by an imported `nursery`, had no
                    // body here and was refused at a spawn as though it were
                    // `Array`: whether a type is shareable is a fact about
                    // the type, and here it depended on an import line.
                    let mut seeds = Vec::new();
                    for ty in signature
                        .params
                        .iter()
                        .chain(std::iter::once(&signature.ret))
                        .chain(std::iter::once(&signature.requires))
                        .chain(std::iter::once(&signature.raises))
                    {
                        seeds.extend(type_names_through_functions(ty));
                    }
                    let reached = reachable_from_names(exported, seeds);
                    take_reached(exported, map, reached);
                }
            }
            // An `effect` declares exactly what a type does here: an entry in
            // `adts` and one `VariantInfo` holding its operations as fields.
            // Left out, an imported effect arrived as `Unknown` and every
            // operation call on it read as a missing method.
            khora_hir::ItemKind::Type | khora_hir::ItemKind::Effect => {
                if let Some(generics) = exported.adts.get(name.as_str()) {
                    if !map.adts.contains_key(local.as_str()) {
                        map.adts.insert(local.clone(), generics.clone());
                        consts.insert(local.clone(), vec![false; generics.len()]);
                    }
                }
                // That it was declared `effect` travels with it. Without this
                // an imported capability was a plain record of closures here,
                // and so unshareable — which is to say no capability from
                // another module could reach a fiber, the exact thing the
                // exception exists to allow.
                if exported.effects.contains(name.as_str()) {
                    map.effects.insert(local.clone());
                }
                map.variants.extend(
                    exported.variants.iter().filter(|v| &v.type_name == name).cloned(),
                );
                // And the bodies those fields reach, which are not in scope
                // here but have to be *visible* -- see `TypeMap::reachable`.
                let reached = reachable_from(exported, name);
                take_reached(exported, map, reached);
                // **An impl travels with its type as well as with its
                // trait.** Importing a trait brings the impls that satisfy it,
                // which is right; being the *only* way one arrives is not.
                // `impl Eq for Point` written beside `Point` would be invisible
                // to a file importing `Point` with `Eq` already in scope from
                // `std::core` — the ordinary shape of a program, and it makes a
                // derived impl useless outside its own module.
                //
                // So: visible if either half is.
                //
                // **This type's impls, not its name's.** `exported` holds what
                // its module imported as well as what it wrote, and an `Entry`
                // it imported from a third module is another type.
                let declared_in = map.homes.of(local).map(|(module, _)| module);
                for extra in exported
                    .traits
                    .impls
                    .iter()
                    .filter(|i| i.head().as_deref() == Some(name.as_str()))
                    .filter(|i| match (traits::home_of(&i.self_type), &declared_in) {
                        (Some(theirs), Some(wanted)) => &theirs == wanted,
                        _ => true,
                    })
                    .filter(|i| !is_core_iterable(i))
                {
                    let known = holds_impl(map, extra);
                    if !known && !belongs_here(map, extra) {
                        note_kept_out(map, extra);
                    }
                    if known || !belongs_here(map, extra) {
                        // Imported twice — under two names, or from both sides
                        // at once — is still one impl, and the coherence check
                        // downstream would call it two. And an impl of
                        // `std::core`'s trait where its name means another is
                        // not an impl of that trait; see `belongs_here`.
                        continue;
                    }
                    let mut extra = extra.clone();
                    extra.local = false;
                    let trait_name = extra.trait_name.clone();
                    let trait_home = extra.trait_home.clone();
                    let type_home = traits::home_of(&extra.self_type);
                    let keys = trait_method_keys(&extra);
                    map.traits.impls.push(extra);

                    // The declaration too, or it is an impl of nothing.
                    //
                    // **And when the declaration is new here, every impl of
                    // it the module has**, as importing the trait would have
                    // brought. A trait that arrives this way -- `Encode`
                    // riding in on `impl Encode for Rejection` because
                    // `Rejection` was imported -- makes a bound `A: Encode`
                    // strict, where a file that had never heard of the trait
                    // was let through. Strict against one impl, `Json` was
                    // refused as not implementing `Encode` although
                    // `std::schema` implements it, in a file that imported
                    // `Json` from `std::json`, which holds no such impl: an
                    // impl travels with its trait or with its type, and this
                    // one's type lives in a module that cannot name it.
                    //
                    // **New here by its module, not by its name.** A trait of
                    // this name from another module that arrived first is
                    // another trait, and a bound naming this one is asked
                    // about this one's impls (`Traits::satisfies_in`); held
                    // without them, `b::show(4)` was refused for `b`'s
                    // `impl Describe for Int` because `a`'s `Describe` was
                    // here first. The declaration itself stays out: the name
                    // is taken.
                    let held_home = map.traits.home_of_trait(&trait_name);
                    let held = map.traits.traits.contains_key(&trait_name);
                    if !held || (held_home.is_some() && trait_home.is_some() && held_home != trait_home) {
                        if !held {
                            if let Some(def) = exported.traits.traits.get(&trait_name) {
                                map.traits.traits.insert(trait_name.clone(), def.clone());
                            }
                        }
                        for sibling in exported
                            .traits
                            .impls
                            .iter()
                            .filter(|i| i.trait_name == trait_name && i.trait_home == trait_home)
                        {
                            if holds_impl(map, sibling) || !belongs_here(map, sibling) {
                                continue;
                            }
                            let mut sibling = sibling.clone();
                            sibling.local = false;
                            let keys = trait_method_keys(&sibling);
                            map.take_methods(exported, keys, traits::home_of(&sibling.self_type).as_ref());
                            map.traits.impls.push(sibling);
                        }
                    }
                    // And the methods, filed under `Trait#Head::method`.
                    // Without them the call resolves and then has no signature
                    // to be checked against.
                    map.take_methods(exported, keys, type_home.as_ref());
                    if let Some(kind) = exported.kinds.get(name.as_str()) {
                        map.kinds.entry(local.clone()).or_insert_with(|| kind.clone());
                    }
                }
                // A type's own methods come with it — see `import_inherent`,
                // which brings the whole module's rather than this type's.
            }
            khora_hir::ItemKind::Trait => {
                if let Some(def) = exported.traits.traits.get(name.as_str()) {
                    map.traits.traits.insert(local.clone(), def.clone());
                }
                // A trait's impls travel with it: an imported `Show` is
                // useless if what satisfies it stayed behind.
                //
                // Skipping what is already here, because an impl travels with
                // its *type* too and the same one can arrive twice — a file
                // importing both `Iterator` and `Range` would be told that
                // `Iterator` is already implemented for `Range`, by itself.
                let def_home = exported.traits.home_of_trait(name);
                for imported in exported
                    .traits
                    .impls
                    .iter()
                    .filter(|i| &i.trait_name == name)
                    .filter(|i| def_home.is_none() || i.trait_home.is_none() || i.trait_home == def_home)
                {
                    if holds_impl(map, imported) || !belongs_here(map, imported) {
                        continue;
                    }
                    let mut imported = imported.clone();
                    imported.local = false;
                    let keys = trait_method_keys(&imported);
                    map.take_methods(exported, keys, traits::home_of(&imported.self_type).as_ref());
                    map.traits.impls.push(imported);
                }
                // The trait's own signatures. An impl's are filed above, with
                // the impl, under its type's module: by prefix they included
                // every namesake's, and one written over this file's own was
                // checked against this file's body.
                for (key, signature) in &exported.signatures {
                    if key.starts_with(&format!("{name}::")) {
                        map.signatures.insert(key.clone(), signature.clone());
                    }
                }
                if let Some(kind) = exported.kinds.get(name.as_str()) {
                    map.kinds.insert(local.clone(), kind.clone());
                }
            }
            // Neither is a type or has a signature. A `row`'s labels are read
            // from the declaring file where a clause names it.
            khora_hir::ItemKind::Row | khora_hir::ItemKind::Context => {}
        }
    }
}

/// Points at the part of two large types that actually disagrees.
///
/// Unification reports the innermost conflicting pair, which alone reads as
/// "expected `3`, found `4`" and leaves the reader hunting for where either
/// came from. The caller leads with the whole types and this adds the detail —
/// nothing, when the conflict *is* the whole type.
pub(crate) fn disagreement(outer: (&Type, &Type), inner: (&Type, &Type)) -> String {
    if outer == inner {
        return String::new();
    }
    match inner {
        (Type::Const(_), Type::Const(_)) => {
            format!("; dimension `{}` does not match `{}`", inner.0, inner.1)
        }
        // **An error type written where a row belongs**, which is one missing
        // pair of braces and reads as neither side saying so.
        //
        //     let g: Fiber<(), Oops> = f;
        //     expected `Fiber<(), Oops>`, found `Fiber<(), { Oops: Oops }>`
        //
        // Two types that print almost the same, and the answer -- `Fiber<(),
        // { Oops: Oops }>` -- appears nowhere in `std` or the reference, both
        // of which only ever show a row *variable*, which needs no braces. It
        // cost somebody a quarter of an hour, and the declaration
        // `Shared<Option<Fiber<(), NotifyError>>>` had type-checked happily on
        // the way: a field nothing can inhabit, accepted in silence.
        //
        // **And the hint used to be wrong, which is worse than none.** It said
        // to write `{ Oops }`, and `{ Oops }` parses as a row whose *tail* is
        // `Oops` -- printed back as `{ | Oops }` -- so following the advice
        // produced the same error again, word for word, about a different
        // type. A row's entries are labeled, and for an error row the label
        // is the type's own name: `{ Oops: Oops }`.
        //
        // The old message also claimed this was "the way an error row is
        // written everywhere else", which the comment above already says it is
        // not. A `raises` clause takes the bare name; only a type argument
        // needs the braces, which is exactly why nobody has one to copy.
        (written, Type::Row { .. }) if !matches!(written, Type::Row { .. }) => {
            format!(
                "; `{written}` is a type and a row belongs here. A row's entries are \
                 labeled, and an error row labels each type with its own name — write \
                 it `{{ {written}: {written} }}`. The bare name is right in a `raises` \
                 clause and only a type argument needs the braces",
            )
        }
        _ => format!("; `{}` does not match `{}`", inner.0, inner.1),
    }
}

/// The traits each parameter requires, positionally matched to
/// [`generic_names`]. A parameter with no bounds contributes an empty list, so
/// the two are always the same length.
///
/// `scope` is what a bound's own arguments are read against: in
/// `fn f<T: Convert<U>, U>` the `U` is a rigid parameter of this signature, and
/// without the scope it would be resolved as the name of some type.
pub(crate) fn bound_lists(
    params: Option<&ast::TypeParams>,
    scope: &[String],
    homes: &TypeHomes,
) -> Vec<Vec<Bound>> {
    params
        .map(|p| {
            p.params()
                .filter(|g| g.name().and_then(|n| n.ident()).is_some())
                .map(|g| traits::bound_list(g.bounds().as_ref(), scope, homes))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn generic_names(params: Option<&ast::TypeParams>) -> Vec<String> {
    params
        .map(|p| {
            p.params()
                // A row variable is a parameter like any other, and is rigid
                // inside the body for the same reason: the caller chooses what
                // the rest of the row is.
                .filter_map(|g| g.name().and_then(|n| n.ident()).or_else(|| g.row_var()))
                .collect()
        })
        .unwrap_or_default()
}

/// A method key as it was written in the source.
///
/// Keys are mangled so the two halves cannot collide with a name a program
/// chose — `#Router::listen`, `Eq#Int::eq` — and `#` cannot occur in an
/// identifier, which is exactly why it must not reach a diagnostic either.
pub fn as_written(key: &str) -> String {
    match key.split_once('#') {
        // `#Head::method`: a type's own function.
        Some(("", rest)) => rest.to_string(),
        // `Trait#Head::method`: reached through the type that implements it.
        Some((_, rest)) => rest.to_string(),
        None => key.to_string(),
    }
}

/// Every body reachable from `name`'s fields, minus `name`'s own.
///
/// A worklist rather than a recursion: a type may contain itself, and the
/// visited set is the termination argument.
///
/// **Only what `exported` already has, including what *it* merely reached.**
/// Nothing is fetched from a third module. Searching `reachable` as well as
/// `variants` is what makes it transitive rather than one hop deep —
/// `postgres::pool` imports `Request` from `postgres::db`, whose `Reply` holds
/// a `Row`, whose cells hold a `Decimal`, which is therefore in `db`'s reached
/// list rather than its own.
///
/// The third thing returned is every name *mentioned* rather than every name
/// with a body, because an opaque type has no body to find and `Channel` is
/// opaque. The caller needs those mentions to carry their `Share` impls.
struct Reached {
    /// The bodies, for [`TypeMap::reachable`].
    bodies: Vec<VariantInfo>,
    /// Their type parameters, for [`TypeMap::reachable_adts`].
    generics: Vec<(String, Vec<String>)>,
    /// Every name mentioned, whether or not it has a body — the opaque ones
    /// are exactly the ones whose whole answer is an impl.
    mentioned: Vec<String>,
}

fn reachable_from(exported: &TypeMap, name: &str) -> Reached {
    walk_reachable(exported, vec![name.to_string()], vec![name.to_string()], Vec::new(), Vec::new())
}

/// Every body reachable from `names`, **their own included**: a function's
/// signature names types rather than being one, so each is itself reached.
fn reachable_from_names(exported: &TypeMap, names: Vec<String>) -> Reached {
    let known = || exported.variants.iter().chain(exported.reachable.iter());
    let mut seen: Vec<String> = Vec::new();
    let mut found = Vec::new();
    let mut generics = Vec::new();
    for name in names {
        if seen.contains(&name) {
            continue;
        }
        found.extend(known().filter(|v| v.type_name == name).cloned());
        let parameters = exported.adts.get(&name).or_else(|| exported.reachable_adts.get(&name));
        if let Some(parameters) = parameters {
            generics.push((name.clone(), parameters.clone()));
        }
        seen.push(name);
    }
    walk_reachable(exported, seen.clone(), seen, found, generics)
}

/// The walk behind [`reachable_from`] and [`reachable_from_names`], from a
/// queue whose own bodies the caller has already decided about.
fn walk_reachable(
    exported: &TypeMap,
    mut seen: Vec<String>,
    mut queue: Vec<String>,
    mut found: Vec<VariantInfo>,
    mut generics: Vec<(String, Vec<String>)>,
) -> Reached {
    let known = || exported.variants.iter().chain(exported.reachable.iter());

    while let Some(here) = queue.pop() {
        // What the type *holds*.
        let mut mentions: Vec<String> = Vec::new();
        for variant in known().filter(|v| v.type_name == here) {
            for field in &variant.fields {
                mentions.extend(type_names(field));
            }
        }

        // **And what its methods say.** Walking only the fields missed the
        // types a caller has to be able to *produce*: `Shared` is opaque and
        // holds nothing, so `Changed` — which exists only in the signature of
        // `Shared::modify` — was never reached. Writing the record that method
        // demands then had to import a name the source never mentions.
        //
        // Keyed `Trait#Head::method` and `#Head::method` for an inherent one,
        // so a suffix match on `#{here}::` finds both.
        let suffix = format!("#{here}::");
        for (key, signature) in &exported.signatures {
            if !key.contains(&suffix) {
                continue;
            }
            for ty in signature
                .params
                .iter()
                .chain(std::iter::once(&signature.ret))
                .chain(std::iter::once(&signature.requires))
                .chain(std::iter::once(&signature.raises))
            {
                mentions.extend(type_names_through_functions(ty));
            }
        }
        // In name order: the signatures above are a `HashMap`, and what is
        // reached is filed in the order it is met, which a reader of the
        // filed list -- a completion list, a suggestion -- would see change
        // from run to run.
        mentions.sort();
        mentions.dedup();

        for mentioned in mentions {
            if seen.contains(&mentioned) {
                continue;
            }
            seen.push(mentioned.clone());
            queue.push(mentioned.clone());
            found.extend(known().filter(|v| v.type_name == mentioned).cloned());
            let parameters = exported
                .adts
                .get(&mentioned)
                .or_else(|| exported.reachable_adts.get(&mentioned));
            if let Some(parameters) = parameters {
                generics.push((mentioned.clone(), parameters.clone()));
            }
        }
    }
    Reached { bodies: found, generics, mentioned: seen }
}

/// Files what [`reachable_from`] found into `map`.
fn take_reached(exported: &TypeMap, map: &mut TypeMap, reached: Reached) {
    // **Once each.** A body reached through two imported types -- or already
    // in scope by name -- was appended twice, and the module exporting this
    // map then handed both copies to whoever imported from it, which reached
    // them through *its* imports and appended each copy again. Every hop along
    // an import chain multiplied the list, and a package three hops from
    // `std::schema` took forty seconds to check.
    for body in reached.bodies {
        if map.reachable.contains(&body) || map.variants.contains(&body) {
            continue;
        }
        map.reachable.push(body);
    }
    for (name, parameters) in reached.generics {
        map.reachable_adts.entry(name).or_insert(parameters);
    }
    // **And the `Share` impls of everything reached.** A reached type arriving
    // without its impl answers the question *wrongly* rather than not at all:
    // `impl Share for Channel<A>` is what makes a channel shareable, so
    // without this a `Pool` holding one is refused unless the file also
    // imported `Channel` — "add an unused import and your program compiles".
    // `Share` is never named, so the ordinary route by which an impl arrives,
    // its trait, never fires for it.
    //
    // Every name *mentioned*, not every name with a body: `Channel` is opaque,
    // so the impl is its whole answer.
    //
    // Only `Share`. Every other trait is about resolving something the
    // program wrote, and bringing those in would put methods within reach of
    // a file that cannot name the type.
    for extra in exported.traits.impls.iter().filter(|i| {
        i.trait_name == SHARE && i.head().is_some_and(|head| reached.mentioned.contains(&head))
    }) {
        if holds_impl(map, extra) {
            continue;
        }
        let mut extra = extra.clone();
        extra.local = false;
        map.traits.impls.push(extra);
        if let Some(def) = exported.traits.traits.get(SHARE) {
            map.traits.traits.entry(SHARE.to_string()).or_insert_with(|| def.clone());
        }
    }
}

/// Every ADT name a type mentions, **including through a function type**.
///
/// The difference from [`type_names`] is one arm and it is deliberate on both
/// sides. That one answers "what does this value contain", where walking into
/// a closure's parameters would suggest it holds them and it does not — which
/// is the whole reason a closure is unshareable.
///
/// This one answers a different question: what must a *caller* be able to
/// produce. `Shared::modify` takes `(A) -> Changed<A, B>`, so a caller has to
/// build a `Changed` — and since `Shared` is opaque and holds nothing, the
/// field walk reached nothing at all and `Changed` never arrived with it.
/// Writing the record that method demands then meant importing a name the
/// source never mentions.
fn type_names_through_functions(ty: &Type) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(ty: &Type, out: &mut Vec<String>) {
        match ty {
            Type::Adt { name, args, .. } => {
                out.push(name.clone());
                args.iter().for_each(|t| walk(t, out));
            }
            Type::Tuple(items) => items.iter().for_each(|t| walk(t, out)),
            Type::Applied { head, args } => {
                walk(head, out);
                args.iter().for_each(|t| walk(t, out));
            }
            Type::Fn { params, ret, requires, raises } => {
                params.iter().for_each(|t| walk(t, out));
                walk(ret, out);
                walk(requires, out);
                walk(raises, out);
            }
            Type::Row { fields, tail } => {
                fields.iter().for_each(|(_, t)| walk(t, out));
                if let Some(tail) = tail {
                    walk(tail, out);
                }
            }
            _ => {}
        }
    }
    walk(ty, &mut out);
    out
}

/// Every ADT name a type mentions, at any depth.
fn type_names(ty: &Type) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(ty: &Type, out: &mut Vec<String>) {
        match ty {
            Type::Adt { name, args, .. } => {
                out.push(name.clone());
                args.iter().for_each(|t| walk(t, out));
            }
            Type::Tuple(items) => items.iter().for_each(|t| walk(t, out)),
            Type::Applied { head, args } => {
                walk(head, out);
                args.iter().for_each(|t| walk(t, out));
            }
            // A function's parameters and result say nothing about what a
            // closure captured, which is the whole reason a closure is
            // unshareable. Walking into one would suggest otherwise.
            _ => {}
        }
    }
    walk(ty, &mut out);
    out
}
