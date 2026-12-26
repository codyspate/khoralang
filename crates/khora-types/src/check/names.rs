//! Names that are not values: a type, an effect, a trait, a `row` or a
//! `context` written where a value belongs, and an operation or a method that
//! is not there.
//!
//! **What this prevents: a reader's own mistake reported as the compiler's.**
//! Such a name resolved, had no type, and reached the audit for types that
//! were never worked out, which asks for an annotation or a bug report. What
//! the name is was known all along, and what to write instead mostly was.
//!
//! What a message shows has to compile where it is shown, so an effect's
//! `real()` is offered only if it has one and only at an entry point.

use super::effects::Owed;
use super::*;
use khora_hir::ItemKind;

/// Where in the body a name with no value was written.
enum Written {
    /// In front of a `.`, with what follows it: `Users.count`.
    Receiver(String),
    /// As the value a `with` binds to this label.
    Bound(String),
    /// Anywhere else.
    Alone,
}

impl<'a> Checker<'a> {
    /// Refuses `name`, a mention at `at` of an item of `kind`, when such an
    /// item has no value; whether it did.
    pub(super) fn refuse_a_name_with_no_value(&mut self, at: ExprId, name: &str, kind: ItemKind) -> bool {
        let message = match kind {
            ItemKind::Function | ItemKind::Const => return false,
            ItemKind::Effect => match self.written(at) {
                Written::Receiver(operation) => self.through_the_effect(at, name, &operation),
                Written::Bound(label) => format!(
                    "`{name}` is an effect, not a value, and `{label}` needs a handler for it. Write `{label}: {}`",
                    self.handler_to_write(name)
                ),
                Written::Alone => match self.held_as(name) {
                    Some(label) => {
                        format!("`{name}` is an effect, not a value, and it is here as `{label}`: write `{label}`")
                    }
                    None => format!(
                        "`{name}` is an effect, not a value. A value of it is a handler: `{}`",
                        self.handler_to_write(name)
                    ),
                },
            },
            ItemKind::Type => match self.written(at) {
                Written::Receiver(member) if self.type_has(name, &member) => {
                    let called = match self.case_of(name, &member) {
                        Some(shown) => shown,
                        None => format!("{name}::{member}(..)"),
                    };
                    format!("`{name}` is a type, not a value: write `{called}`")
                }
                Written::Receiver(_) | Written::Bound(_) | Written::Alone => {
                    format!("`{name}` is a type, not a value{}", self.how_to_make_one(name))
                }
            },
            ItemKind::Trait => match self.written(at) {
                Written::Receiver(method)
                    if self.types.traits.traits.get(name).is_some_and(|t| t.method(&method).is_some()) =>
                {
                    format!("`{name}` is a trait, not a value: write `{name}::{method}(..)`")
                }
                Written::Receiver(_) | Written::Bound(_) | Written::Alone => {
                    format!("`{name}` is a trait, not a value")
                }
            },
            ItemKind::Row => {
                format!("`{name}` is a `row`, not a value: it names capabilities in a `with` clause, `with {name}`")
            }
            ItemKind::Context => format!(
                "`{name}` is a `context`, not a value: install what it holds with `with {name} {{ .. }}`"
            ),
        };
        self.error(message, self.body.range(at));
        true
    }

    /// What to say about `owner::name` or `owner.name`, where `owner` is an
    /// effect and `name` is no function of it.
    ///
    /// **An operation is called on the name that holds a handler, not on the
    /// effect.** `Env::arguments()` is the shape every generated API page
    /// invites: it lists `arguments` under `pub effect Env`, and the label
    /// appears nowhere on it. The label shown is the one `std`'s signatures
    /// use where they have one, since a function that takes `reads: FsRead`
    /// does not accept an `fsRead`.
    pub(super) fn through_the_effect(&self, at: ExprId, owner: &str, name: &str) -> String {
        let operations = self.operations_of(owner);
        if operations.iter().any(|o| o == name) {
            if let Some(label) = self.held_as(owner) {
                return format!(
                    "`{owner}` is an effect, not a value, and it is here as `{label}`: write `{label}.{name}(..)`"
                );
            }
            let label = self.label_for(owner);
            let owed = Owed { requires: vec![(label.clone(), self.effect_type(owner))], raises: Vec::new() };
            return format!(
                "`{owner}` is an effect, not a value: write `{label}.{name}(..)`{}",
                self.remedy(Clause::Requires, &owed)
            );
        }
        // `Clock.real()`, with a dot.
        let called = matches!(self.written(at), Written::Receiver(_)) && self.type_has(owner, name);
        if called {
            return format!("`{owner}` is an effect, not a value: write `{owner}::{name}(..)`");
        }
        if name == "real" {
            return format!(
                "`{owner}` has no `real()`: what supplies it is a handler written in the program. Write `{}`",
                self.handler_to_write(owner)
            );
        }
        let near = suggestion(name, operations.iter().map(String::as_str));
        format!("`{owner}` is an effect with no operation or function named `{name}`{near}")
    }

    /// `` ; did you mean `count`? `` for a method `ty` does not have, when it
    /// has one spelled nearly so, or one that counts under another name.
    pub(super) fn near_method(&self, ty: &Type, method: &str) -> String {
        let has = self.methods_of(ty);
        let has = || has.iter().map(String::as_str);
        counting(method, has(), "", "").unwrap_or_else(|| suggestion(method, has()))
    }

    /// The end of a message about a field `ty` does not have: the method of
    /// that name, or the field or method it is nearly spelled like. Only
    /// fields this file may read, since advice to read another is refused.
    pub(super) fn near_field(&self, ty: &Type, name: &str) -> String {
        let has = self.methods_of(ty);
        if has.iter().any(|m| m == name) {
            return format!("; `{name}` is a method, and is called: `.{name}(..)`");
        }
        let has = || has.iter().map(String::as_str);
        if let Some(counts) = counting(name, has(), ".", "()") {
            return counts;
        }
        let near = match self.types.record_of(ty) {
            Some(record) => self.near_label(record, name, &[]),
            None => String::new(),
        };
        if near.is_empty() {
            return khora_hir::did_you_mean(name, has())
                .map(|near| format!("; did you mean the method `.{near}(..)`?"))
                .unwrap_or_default();
        }
        near
    }

    /// `` ; did you mean `name`? `` for a label `record` does not have.
    /// `written` are the labels beside it, which it was not meant to repeat.
    pub(super) fn near_label(&self, record: &VariantInfo, label: &str, written: &[&str]) -> String {
        let here = self.types.module.as_ref();
        let labels = record.labels.iter().enumerate().filter(|(i, _)| record.field_visible_from(*i, here));
        suggestion(label, labels.map(|(_, l)| l.as_str()).filter(|l| !written.contains(l)))
    }

    /// `` ; did you mean `sort`? `` for `owner::name`, among the cases and the
    /// functions `owner` has of its own.
    pub(super) fn near_function(&self, owner: &str, name: &str) -> String {
        let (home, declared) = match self.types.homes.of(owner) {
            Some((home, declared)) => (Some(home), declared),
            None => (None, owner.to_string()),
        };
        let mut has: Vec<&str> = Vec::new();
        for own in &self.types.traits.inherent {
            if own.head == declared && traits::home_of(&own.self_type) == home {
                has.extend(own.methods.iter().filter(|m| own.visible(m)).map(String::as_str));
            }
        }
        if let Some(counts) = counting(name, has.iter().copied(), "", "") {
            return counts;
        }
        if home.is_some() {
            has.extend(self.types.variants_of(home.as_ref(), &declared).iter().map(|v| v.name.as_str()));
        }
        suggestion(name, has.into_iter())
    }

    /// The methods that can be called on a value of `ty` here.
    fn methods_of(&self, ty: &Type) -> Vec<String> {
        let Some(head) = traits::head_of(ty) else { return Vec::new() };
        let table = &self.types.traits;
        let mut has: Vec<&str> = Vec::new();
        if self.types.effects.contains(&head) {
            has.extend(self.types.record_of(ty).into_iter().flat_map(|r| r.labels.iter().map(String::as_str)));
        }
        let home = traits::home_of(ty);
        for own in table.inherent.iter().filter(|i| i.head == head && traits::home_of(&i.self_type) == home) {
            has.extend(own.methods.iter().filter(|m| own.visible(m)).map(String::as_str));
        }
        for def in table.traits.values().filter(|def| table.find(&def.name, ty).is_some()) {
            has.extend(def.methods.iter().map(|m| m.name.as_str()));
        }
        has.into_iter().map(str::to_string).collect()
    }

    fn written(&self, at: ExprId) -> Written {
        for (_, expr) in self.body.exprs() {
            match expr {
                Expr::Field { base, name } if *base == at => return Written::Receiver(name.clone()),
                Expr::Block { stmts, .. } => {
                    let bound = stmts.iter().find_map(|s| match s {
                        Stmt::Let { pat, init: Some(init), .. } if *init == at => Some(*pat),
                        _ => None,
                    });
                    let label = self.binding.last().map(|(label, _)| label);
                    if let (Some(pat), Some(label)) = (bound, label) {
                        if self.binds_label(pat, label) {
                            return Written::Bound(label.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        Written::Alone
    }

    /// The effect this file calls `name`, as a type.
    fn effect_type(&self, name: &str) -> Type {
        let (home, declared) = match self.types.homes.of(name) {
            Some((home, declared)) => (Some(home), declared),
            None => (None, name.to_string()),
        };
        Type::Adt { name: declared, home, args: Vec::new() }
    }

    fn operations_of(&self, effect: &str) -> Vec<String> {
        self.types.record_of(&self.effect_type(effect)).map(|r| r.labels.clone()).unwrap_or_default()
    }

    /// What `effect` can be used through here: its label in this function's
    /// row, an enclosing `with`'s, or a parameter.
    fn held_as(&self, effect: &str) -> Option<String> {
        let wanted = self.effect_type(effect);
        let is = |ty: &Type| match (self.unifier.zonk(ty), &wanted) {
            (Type::Adt { name, home, .. }, Type::Adt { name: n, home: h, .. }) => name == *n && home == *h,
            _ => false,
        };
        let from_row = match self.unifier.zonk(&self.signature.requires) {
            Type::Row { fields, .. } => fields.into_iter().find(|(_, ty)| is(ty)).map(|(label, _)| label),
            _ => None,
        };
        let named = |local: &LocalId| self.body.local(*local).name.clone();
        let installed = || {
            let mut held: Vec<String> = self
                .locals
                .iter()
                .filter(|(local, ty)| is(ty) && self.installed.contains(&named(local)))
                .map(|(local, _)| named(local))
                .collect();
            held.sort();
            held.into_iter().next()
        };
        let parameter = || {
            self.body.params.iter().zip(&self.signature.params).find(|(_, ty)| is(ty)).and_then(|(pat, _)| {
                match self.body.pat(*pat) {
                    Pat::Bind(local) => Some(named(local)),
                    _ => None,
                }
            })
        };
        from_row.or_else(installed).or_else(parameter)
    }

    /// A value that supplies `effect` here: its real one at an entry point, a
    /// handler constant this file has, or the shape of one to write.
    fn handler_to_write(&self, effect: &str) -> String {
        let shape = format!("handler for {effect} {{ .. }}");
        let Some((home, declared)) = self.types.homes.of(effect) else { return shape };
        let found = khora_hir::handler_for(self.db, self.file, &Some(home), &declared, effect);
        let may_be_real = crate::forging::entry_of(self.db, self.file, self.name).is_some();
        found.filter(|h| may_be_real || !h.ends_with("::real()")).unwrap_or(shape)
    }

    /// Whether `owner::member` is a function or a case.
    fn type_has(&self, owner: &str, member: &str) -> bool {
        let ty = self.effect_type(owner);
        self.case_of(owner, member).is_some()
            || self.types.traits.inherent_method(&ty, member).is_some()
            || traits::method_source(&self.types.traits, &ty, member).is_ok()
    }

    /// The case `member` of the type this file calls `owner`, as written.
    fn case_of(&self, owner: &str, member: &str) -> Option<String> {
        let (home, declared) = self.types.homes.of(owner)?;
        let cases = self.types.variants_of(Some(&home), &declared);
        let case = cases.into_iter().find(|v| v.name == member && v.name != v.type_name)?;
        Some(written_case(owner, case))
    }

    /// `` . A value of it is written `{ n: .. }` ``, for a type whose values
    /// this file can write.
    fn how_to_make_one(&self, name: &str) -> String {
        let Some((home, declared)) = self.types.homes.of(name) else { return String::new() };
        let here = self.types.module.as_ref();
        let cases = self.types.variants_of(Some(&home), &declared);
        let Some(first) = cases.iter().find(|v| v.hidden_from(here).is_empty()) else { return String::new() };
        if first.name != first.type_name {
            return format!(". A value of it is one of its cases, such as `{}`", written_case(name, first));
        }
        let fields: Vec<String> =
            first.labels.iter().filter(|l| !l.is_empty()).map(|l| format!("{l}: ..")).collect();
        match fields.as_slice() {
            [] => format!(". A value of it is written `{name}(..)`"),
            fields => format!(". A value of it is written `{{ {} }}`", fields.join(", ")),
        }
    }
}

/// `Color::Red`, or `Color::Mixed(..)` for a case that holds something.
fn written_case(owner: &str, case: &VariantInfo) -> String {
    let holds = if case.fields.is_empty() { "" } else { "(..)" };
    format!("{owner}::{}{holds}", case.name)
}

/// The end of a message about `len`, `size` and the other names a count goes
/// by, for a type that has one of them. Spelling says nothing here: `len` is as
/// far from `length` as from any word, and it is what most languages call it.
///
/// `std` itself has three, so there is no one word to learn: a `Map` has `len`,
/// a `Dict` has `size`, and a `String` counts characters or bytes.
///
/// `before` and `after` are what is written around it: `.length()`, where a
/// field was read.
fn counting<'n>(name: &str, has: impl Iterator<Item = &'n str>, before: &str, after: &str) -> Option<String> {
    const COUNTS: [&str; 3] = ["length", "len", "size"];
    if !COUNTS.contains(&name) && name != "count" {
        return None;
    }
    let all: Vec<&str> = has.collect();
    if all.contains(&"char_length") && all.contains(&"byte_length") {
        return Some(format!(
            "; `{before}char_length{after}` counts its characters, and `{before}byte_length{after}` its bytes"
        ));
    }
    let mut found = COUNTS.iter().filter(|c| all.contains(*c));
    match (found.next(), found.next()) {
        (Some(only), None) => Some(format!("; did you mean `{before}{only}{after}`?")),
        _ => None,
    }
}

/// The end of a message about `name`, when one of `names` is nearly it.
fn suggestion<'n>(name: &str, names: impl Iterator<Item = &'n str>) -> String {
    khora_hir::did_you_mean(name, names).map(|near| format!("; did you mean `{near}`?")).unwrap_or_default()
}
