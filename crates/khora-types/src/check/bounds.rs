//! Type parameters: instantiating them, and checking their bounds.
//!
//! Instantiation is fresh variables for a signature's parameters; the bounds
//! are checked once the variables are solved, which is why `check_bounds` runs
//! at the end of a body rather than at each call.

use super::*;

impl<'a> Checker<'a> {
    /// Maps a type's parameters onto the arguments `ty` supplies.
    ///
    /// Falls back to fresh variables when the scrutinee is not the expected
    /// ADT — usually downstream of another error, where inventing a variable
    /// keeps one mistake from becoming several.
    pub(super) fn substitution_for(&mut self, type_name: &str, ty: &Type) -> HashMap<String, Type> {
        let (args, home) = match self.unifier.zonk(ty) {
            Type::Adt { name, args, home } if name == type_name => (args, home),
            _ => (Vec::new(), None),
        };
        // By the value's own declaration: `type_name` is the declared name,
        // which a namesake in this file may also hold under `adts`.
        let generics = self.types.params_of_public(type_name, &home);
        generics
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let arg = args.get(i).cloned().unwrap_or_else(|| self.unifier.fresh());
                (g.clone(), arg)
            })
            .collect()
    }

    /// A fresh instance of an ADT, and the substitution that produced it.
    ///
    /// The substitution is what lets a constructor's declared field types be
    /// read at the same instantiation as the result: for `Some(1)` the field is
    /// `?0` and the result `Option<?0>`, and unifying the argument solves both.
    pub(super) fn instantiate_adt(&mut self, name: &str) -> (Type, HashMap<String, Type>) {
        let generics = self.types.adts.get(name).cloned().unwrap_or_default();
        let mapping: HashMap<String, Type> =
            generics.iter().map(|g| (g.clone(), self.unifier.fresh())).collect();
        let args = generics.iter().map(|g| mapping[g].clone()).collect();
        // `name` is what the mention spelled. The identity is what it
        // resolves to, so an alias instantiates the type it names rather than
        // one of its own.
        let (home, declared) = match self.types.homes.of(name) {
            Some((home, declared)) => (Some(home), declared),
            None => (None, name.to_string()),
        };
        (Type::Adt { name: declared, home, args }, mapping)
    }

    /// [`Self::instantiate_adt`] for a type found by its declaration rather
    /// than by a name this file wrote.
    ///
    /// **A constructor knows its type's declared name, which an aliased
    /// import never puts in scope.** Looked up by spelling, the `Shade` that
    /// `Tone::Dark` belongs to under `import paint::{Shade as Tone}` had no
    /// home and no parameters, and matched no value of the type.
    pub(super) fn instantiate_declared(
        &mut self,
        home: Option<&khora_hir::ModulePath>,
        name: &str,
    ) -> (Type, HashMap<String, Type>) {
        let Some(home) = home else { return self.instantiate_adt(name) };
        let home = Some(home.clone());
        let generics = self.types.params_of_public(name, &home);
        let mapping: HashMap<String, Type> =
            generics.iter().map(|g| (g.clone(), self.unifier.fresh())).collect();
        let args = generics.iter().map(|g| mapping[g].clone()).collect();
        (Type::Adt { name: name.to_string(), home, args }, mapping)
    }

    /// Whether `owner` names a type at all, rather than a trait.
    ///
    /// Used only to choose wording. A *type* asked for a function it has not
    /// got wants "has no function named"; saying it "is not a trait" answers a
    /// question the caller did not ask, and is what `Int::show(x)` and
    /// `U8::show(x)` were both told.
    ///
    /// Three ways to be one, because a type can be known three ways: declared
    /// in this program, carrying an impl somebody wrote, or built in — and a
    /// builtin is in neither of the first two maps, which is the whole reason
    /// the message was wrong for exactly the types a newcomer tries first.
    pub(super) fn names_a_type(&self, owner: &str) -> bool {
        self.types.adts.contains_key(owner)
            || crate::IntKind::parse(owner).is_some()
            || matches!(owner, "Int" | "Float" | "Bool" | "Char" | "String")
            || self
                .types
                .traits
                .impls
                .iter()
                .any(|i| crate::traits::head_of(&i.self_type).as_deref() == Some(owner))
    }

    /// The traits the enclosing function requires of `param`.
    pub(super) fn bounds_on(&self, param: &str) -> Vec<Bound> {
        self.signature
            .generics
            .iter()
            .position(|g| g == param)
            .and_then(|i| self.signature.bounds.get(i))
            .cloned()
            .unwrap_or_default()
    }

    /// Those bounds as bare names, for the questions that are about which
    /// trait rather than which of its instances — looking a `TraitDef` up to
    /// see whether it declares a method, and following supertraits.
    pub(super) fn bound_names_on(&self, param: &str) -> Vec<String> {
        self.bounds_on(param).into_iter().map(|b| b.name).collect()
    }

    /// The bounds a projection carries.
    ///
    /// `Self::Key` has no impl to look at — which type it is, is exactly what
    /// the impl has not been chosen yet to say — so what it promises is what
    /// the trait declared for it: `type Key: Show` and nothing else. The owner
    /// is a rigid parameter, and its own bounds name the traits that could
    /// have declared this associated type.
    pub(super) fn assoc_bounds(&self, owner: &Type, name: &str) -> Vec<Bound> {
        let Type::Param(param) = owner else { return Vec::new() };
        let declared = self.bound_names_on(param);
        traits::with_supertraits(&self.types.traits, &declared)
            .iter()
            .filter_map(|t| self.types.traits.traits.get(t))
            .filter_map(|def| def.assoc_types.iter().find(|a| a.name == name))
            .flat_map(|a| a.bounds.iter().cloned())
            .collect()
    }

    /// Reports every trait bound this body left unsatisfied.
    ///
    /// Runs after inference rather than during it: a bound is a question about
    /// a *solved* type argument, and asking it while the argument is still a
    /// variable would report whichever call happened to be visited first.
    pub(crate) fn check_bounds(&mut self) {
        // In source order. `instantiations` is a `HashMap`, and the errors
        // below came out in a different order on every run.
        let mut mentions: Vec<(ExprId, String, Vec<Type>)> = self
            .instantiations
            .iter()
            .map(|(id, (name, args))| (*id, name.clone(), args.clone()))
            .collect();
        mentions.sort_by_key(|(id, _, _)| {
            let range = self.body.range(*id);
            (range.start(), range.end(), *id)
        });

        for (id, name, args) in mentions {
            let Some(signature) = self.types.method_signature_in(&name, self.static_homes.get(&id)) else {
                continue;
            };
            let bounds = signature.bounds.clone();
            // A bound's arguments are written in terms of the signature's own
            // parameters — `fn f<T: Convert<U>, U>` — so they mean nothing
            // until this instantiation says what those parameters became.
            let mapping: HashMap<&str, Type> = signature
                .generics
                .iter()
                .map(|g| g.as_str())
                .zip(args.iter().cloned())
                .collect();
            let range = self.body.range(id);

            for ((arg, required), parameter) in args.iter().zip(&bounds).zip(&signature.generics) {
                let arg = self.unifier.zonk(arg);
                for wanted in required {
                    let held = self.types.traits.traits.contains_key(&wanted.name);
                    let at: Vec<Type> = wanted
                        .args
                        .iter()
                        .map(|a| self.unifier.zonk(&crate::unify::substitute(a, &mapping)))
                        .collect();
                    // **Another trait under the bound's name, here.** Its
                    // impls would answer for the one the signature means, and
                    // the build would call them as that trait's methods.
                    if let Some(message) = self.namesake_bound(&name, wanted, &arg) {
                        self.error(message, range);
                        continue;
                    }
                    if !(held && self.satisfies_bound(wanted, &at, &arg)) {
                        let called = traits::readable_key(&name);
                        match self.met_in_the_program(wanted, &at, &arg) {
                            // The signature reads `I::Item` off the impl, and
                            // projections are settled from the impls this file
                            // holds. Without the trait held, that was reported
                            // where the projection is used.
                            Some(true) => {
                                let projects = traits::projects_param(&signature.as_fn(), parameter);
                                if let Some(message) = projects
                                    .then(|| self.unseen_impl(&arg, wanted))
                                    .flatten()
                                    .filter(|_| held)
                                {
                                    self.error(message, range);
                                }
                                continue;
                            }
                            // A trait that does not exist is reported where it
                            // is written, not once per use of the function.
                            None if !held => continue,
                            Some(false) | None => {}
                        }
                        // The bound *as the instantiation makes it*, not as it
                        // was written: `Convert<U>` names no type the reader
                        // can go and look at, and `Convert<Bool>` is the whole
                        // of what is wrong here.
                        let wanted =
                            Bound { name: wanted.name.clone(), args: at, home: wanted.home.clone() };
                        // A region is refused `Share` on purpose, and the bare
                        // "does not implement" reads as a missing impl to add.
                        let why = match self.types.fiber_bound_inside(&arg) {
                            Some((bound, subject)) if wanted.name == SHARE => {
                                format!(": {}", crate::map::stays_on_its_fiber_because(bound, &subject))
                            }
                            _ => String::new(),
                        };
                        self.error(
                            format!(
                                "`{arg}` does not implement `{wanted}`, which `{called}` \
                                 requires{why}"
                            ),
                            range,
                        );
                    }
                }
            }
        }
    }

    /// Whether `arg` meets `wanted` by any impl in the program, or `None` when
    /// that cannot be asked.
    ///
    /// **What this prevents: an answer that depends on the import list.** An
    /// impl reaches a file with its trait or its type, and a caller of
    /// `json_text` need name neither: the bound is written in `std::schema`.
    /// With neither imported nothing was asked, and a type with no codec
    /// passed `check` and failed the build inside `std`. With `Encode` alone,
    /// a type that derives it where it is declared was refused, so one more
    /// import broke a program that worked. There is one impl of a trait for a
    /// type in a program, and the build looks for it in all of the program.
    ///
    /// Asked only once this file's own impls have not answered: it reads every
    /// module's declarations, so a body that gets here is checked again when
    /// any of them changes.
    ///
    /// `None` for a bound under an alias the trait's own module does not use,
    /// for `Share`, which has no impl to find, and for a type that never
    /// resolved.
    fn met_in_the_program(&self, wanted: &Bound, args: &[Type], arg: &Type) -> Option<bool> {
        let root = khora_db::source_root(self.db)?;
        // A trait's own functions carry their bound on `Self` with no home; the
        // trait is then the one this file holds by the name.
        let home = &wanted.home.clone().or_else(|| self.types.traits.home_of_trait(&wanted.name))?;
        let beside = khora_hir::module_graph(self.db, root).file(home)?;
        let declares = crate::type_map(self.db, beside).traits.home_of_trait(&wanted.name).as_ref() == Some(home);
        if !declares || wanted.name == SHARE || self.unresolved_adt(arg) {
            return None;
        }
        match arg {
            Type::Unknown | Type::Var(_) | Type::Never => Some(true),
            Type::Assoc { .. } => None,
            // Its bounds, and what those require, which this file need not
            // have imported either. A bound that is the trait itself answers
            // at its own arguments and no others, as in `bounds_answer`.
            Type::Param(param) => Some(self.bounds_on(param).iter().any(|bound| {
                if bound.name == wanted.name {
                    return bound.args.is_empty() || arguments_match(&bound.args, args);
                }
                crate::queries::supertraits_in_the_program(self.db, self.file, &bound.name).contains(&wanted.name)
            })),
            _ => {
                let program = &crate::program_types(self.db, root).traits;
                Some(self.has_impl_in(program, &wanted.name, Some(home), args, arg))
            }
        }
    }

    /// What to import, for a type in `arg` whose impl of `wanted` this file
    /// does not hold and needs to read. `None` when every type in it is here.
    fn unseen_impl(&self, arg: &Type, wanted: &Bound) -> Option<String> {
        let Type::Adt { name, home, args } = arg else { return None };
        match (self.undeclared_adt(arg), home) {
            (Some(_), Some(home)) => {
                let (module, wanted) = (home.segments().join("::"), &wanted.name);
                Some(format!(
                    "`{name}` is not in scope here, so nothing is known about its impls, and this call needs to \
                     read what its `{wanted}` says — an impl reaches a file with its type. Write \
                     `import {module}::{{{name}}};`"
                ))
            }
            _ => args.iter().find_map(|inner| self.unseen_impl(inner, wanted)),
        }
    }

    /// Why `called`'s bound `wanted` on `arg` cannot be asked here: the
    /// trait the signature names and the trait the name means in this file
    /// are two, by their declaring modules. `None` when they are one, or when
    /// either side resolved nothing.
    fn namesake_bound(&self, called: &str, wanted: &Bound, arg: &Type) -> Option<String> {
        let theirs = wanted.home.as_ref()?;
        // **Only a name this file writes can mean another trait.** One it
        // holds without writing arrived with an impl of another module's
        // type, and two modules may each declare a `Describe`: `main` held
        // `a`'s, met `b::show`'s bound on `b`'s, and refused a program that
        // never names either. Such a bound is asked about its own trait's
        // impls (`satisfies_bound`).
        let (here, _) = self.types.homes.of(&wanted.name)?;
        if &here == theirs {
            return None;
        }
        // **`std::core`'s `Show`, `Eq`, `Ord` or `Hash`, met by the module's
        // own trait of `std`'s shape** where only that trait answers for
        // `arg`: what `std` calls by the name is then the module's method,
        // at the signature it has, as with no `std` compiled. Refused when
        // `std`'s trait answers for `arg` too, or the shapes differ; see
        // `operand_trait_refusal`.
        let method = match wanted.name.as_str() {
            "Eq" => Some("eq"),
            "Ord" => Some("cmp"),
            "Show" => Some("show"),
            "Hash" => Some("hash"),
            _ => None,
        };
        if let Some(method) = method.filter(|_| theirs.segments() == ["std", "core"]) {
            let answered = self.satisfies(&wanted.name, arg);
            let lead = format!("`{}` requires `{arg}`", traits::readable_key(called));
            // Allowed when nothing refuses it; refused with the sentence
            // below, which names both traits, when something does.
            self.operand_trait_refusal(&wanted.name, method, &lead, arg, answered)?;
        }
        let name = &wanted.name;
        let called = traits::readable_key(called);
        let (theirs, here) = (theirs.segments().join("::"), here.segments().join("::"));
        Some(format!(
            "`{called}` requires `{arg}` to implement `{theirs}`'s `{name}`, and `{name}` here is \
             another trait, from `{here}`, whose impls cannot answer for it. Rename the `{name}` \
             this file sees, or make this call from a module where `{name}` is `{theirs}`'s"
        ))
    }

    /// Whether `ty` implements `wanted`, here in this body.
    ///
    /// A rigid parameter has no impl to find: what it satisfies is whatever the
    /// enclosing signature promised about it, which is why this is a method on
    /// the checker rather than on `Traits`.
    pub(super) fn satisfies(&self, wanted: &str, ty: &Type) -> bool {
        self.satisfies_at(wanted, &[], ty)
    }

    /// Whether `ty` meets the bound `wanted` at `args`: the trait the bound
    /// was written against, when this file holds another of that name
    /// without writing it. A name the file writes is `namesake_bound`'s
    /// question, and answered there.
    fn satisfies_bound(&self, wanted: &Bound, args: &[Type], ty: &Type) -> bool {
        let held = self.types.traits.home_of_trait(&wanted.name);
        let rigid_or_open =
            matches!(ty, Type::Unknown | Type::Var(_) | Type::Never | Type::Param(_) | Type::Assoc { .. });
        let unwritten = self.types.homes.of(&wanted.name).is_none();
        match &wanted.home {
            Some(theirs)
                if unwritten && held.as_ref() != Some(theirs) && wanted.name != SHARE && !rigid_or_open =>
            {
                self.has_impl(&wanted.name, Some(theirs), args, ty)
            }
            _ => self.satisfies_at(&wanted.name, args, ty),
        }
    }

    /// The same question about a trait used at particular arguments.
    ///
    /// An empty `args` is the wide question — "does this implement `Convert` at
    /// all" — which is what a bound written as a bare name asks and what every
    /// caller here asked before bounds carried their arguments.
    pub(super) fn satisfies_at(&self, wanted: &str, args: &[Type], ty: &Type) -> bool {
        // `Share` is answered by looking, not by finding an impl. A record of
        // immutable fields is safe for two fibers whether or not anybody wrote
        // it down, and requiring the impl would mean writing one for every
        // type that ever crosses — which is the tax `Send`/`Sync` avoid by
        // being derived. The impl still matters for the types this cannot see
        // into; `TypeMap::is_shareable` is what asks for it there.
        if wanted == SHARE {
            return self.types.is_shareable(ty, &self.shared_params());
        }
        match ty {
            // Not solved, or downstream of an error already reported.
            Type::Unknown | Type::Var(_) | Type::Never => true,
            Type::Param(p) => self.bounds_answer(&self.bounds_on(p), wanted, args),
            // A projection is rigid in the same way, and its bounds come from
            // the associated type's declaration rather than from a signature.
            Type::Assoc { owner, name } => {
                let declared = self.assoc_bounds(owner, name);
                self.bounds_answer(&declared, wanted, args)
            }
            other => {
                self.has_impl(wanted, self.types.traits.home_of_trait(wanted).as_ref(), args, other)
                    || wanted == ITERABLE && self.core_iterable_answers(other)
            }
        }
    }

    /// Whether an impl of the trait from `home` covers `ty`, its own bounds
    /// included. One of those may be `Share`, which has no impl to find for a
    /// plain record: `impl<A: Share> Kept for Box<A>` was refused at every
    /// record a program wrote.
    fn has_impl(&self, wanted: &str, home: Option<&khora_hir::ModulePath>, args: &[Type], ty: &Type) -> bool {
        self.has_impl_in(&self.types.traits, wanted, home, args, ty)
    }

    /// [`Self::has_impl`], with the impls looked for in `traits`.
    fn has_impl_in(
        &self,
        traits: &crate::traits::Traits,
        wanted: &str,
        home: Option<&khora_hir::ModulePath>,
        args: &[Type],
        ty: &Type,
    ) -> bool {
        traits.satisfies_given(wanted, home, args, ty, &|ty, of| match ty {
            Type::Param(_) => Some(true),
            ty if of == SHARE => Some(self.types.is_shareable(ty, &self.shared_params())),
            // **What this prevents: `Box<I::Item>` refused where `I::Item`
            // passes.** A projection has no impl to find; its trait says what
            // it implements. A bound this file does not hold may require `of`,
            // and nothing here can say that it does not.
            Type::Assoc { owner, name } => Some(
                self.satisfies(of, ty)
                    || self
                        .assoc_bounds(owner, name)
                        .iter()
                        .any(|bound| !self.types.traits.traits.contains_key(&bound.name)),
            ),
            _ => None,
        })
    }

    /// Whether one of `std::core`'s own `Iterable` impls covers `ty`, in a
    /// file where `Iterable` is `std::core`'s.
    ///
    /// **What this prevents: a loop over `std`'s `Vector` refused in a file
    /// with a `Vector` of its own.** `std`'s `Iterable` impls travel with
    /// the trait and never with their type, so in a file that does not import
    /// `Iterable` the bound the loop's `Iterable::iter` carries found nothing
    /// for the `Vector` a call handed back, and the loop that `cursor_of` had
    /// just resolved was refused as "`Vector<Int>` does not implement
    /// `Iterable`". Matched by the type's declaring module, as `cursor_of`
    /// matches it, so a namesake never qualifies.
    fn core_iterable_answers(&self, ty: &Type) -> bool {
        let core = khora_hir::ModulePath::new(vec!["std".to_string(), "core".to_string()]);
        let iterable_is_cores =
            self.types.homes.of(ITERABLE).is_none_or(|(home, _)| home == core);
        iterable_is_cores
            && self.types.core_iterables.iter().any(|(imp, _)| {
                crate::unify::match_params(&imp.self_type, ty, &imp.generics, &mut HashMap::new())
            })
    }

    /// Whether a list of declared bounds discharges `wanted` at `args`.
    fn bounds_answer(&self, declared: &[Bound], wanted: &str, args: &[Type]) -> bool {
        // A bound of the same name is the direct answer, and it answers at its
        // own arguments: `T: Convert<Bool>` does not discharge a
        // `Convert<String>` it is passed to.
        if declared.iter().any(|b| b.name == wanted && (b.args.is_empty() || arguments_match(&b.args, args))) {
            return true;
        }
        // Otherwise the trait can only be reached through a supertrait, and a
        // supertrait list is bare names — `trait Sub: Convert<A>` records
        // `Convert` and nothing else. There is no argument information to be
        // strict with, so this stays the wide answer rather than refusing a
        // program on a fact nobody recorded.
        //
        // **From the supertraits, not from the bounds themselves.** Those were
        // asked above, and starting from them answered yes to a `T:
        // Convert<Bool>` wanted at `Convert<String>`.
        let above: Vec<String> = declared
            .iter()
            .filter_map(|b| self.types.traits.traits.get(&b.name))
            .flat_map(|def| def.supertraits.iter().cloned())
            .collect();
        traits::with_supertraits(&self.types.traits, &above).iter().any(|t| t == wanted)
    }
}

/// Whether a bound's own arguments answer the ones being asked for.
///
/// The rule [`crate::traits::ImplDef::solve`] uses, for the same reason:
/// nothing asked is nothing to disagree with, and an argument inference has not
/// solved is the absence of an answer rather than a wrong one.
fn arguments_match(mine: &[Type], wanted: &[Type]) -> bool {
    if wanted.is_empty() {
        return true;
    }
    mine.len() == wanted.len()
        && mine.iter().zip(wanted).all(|(mine, wanted)| match wanted {
            Type::Unknown | Type::Var(_) | Type::Never => true,
            wanted => mine == wanted,
        })
}
