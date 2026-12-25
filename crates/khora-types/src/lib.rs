//! Type checking and inference.
//!
//! Bodies are inferred by unification ([`unify`]) against declared signatures.
//! Signatures stay explicit at function boundaries — that is the decision in
//! `docs/design/associated-items.md` and it is what keeps errors local — but
//! everything inside a body is solved.
//!
//! Effect rows unify the same way — see [`Type::Row`], which carries both the
//! capabilities a function requires and the errors it may raise.

pub mod derive;
pub mod foreign;
pub mod mono;
pub mod traits;
pub mod unboxed;
pub mod unify;
pub mod usefulness;
#[cfg(feature = "work-counts")]
pub mod work;

use std::collections::{HashMap, HashSet};

use khora_db::{Db, SourceFile};
use khora_hir::body::{BinOp, Body, Expr, ExprId, Literal, LocalId, Pat, PatId, Stmt, UnOp};
use khora_hir::HirError;
use khora_syntax::ast::{self, AstNode};
use text_size::TextRange;
use unify::{Mismatch, Unifier};
use usefulness::{Case, ColumnType, Ctor, Pattern};

/// A fixed-width integer type: `U8`, `I32`, and the rest.
///
/// **`Int` is not one of these**, and `I64` is a second spelling of it rather
/// than a distinct type: two different 64-bit signed integers would need a
/// conversion between them that can never fail and never does anything.
///
/// The rest exist because `Int` cannot describe a byte, and a byte is what a
/// wire format, a file and a string are made of. `docs/design/numbers.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IntKind {
    pub signed: bool,
    /// 8, 16, 32 or 64. A `signed` 64 never appears: that is `Type::Int`.
    pub bits: u8,
}

impl IntKind {
    /// The type as written in source, which is also how it prints.
    pub fn name(self) -> String {
        format!("{}{}", if self.signed { 'I' } else { 'U' }, self.bits)
    }

    /// Reads one back from its name, or `None` if that is not one.
    ///
    /// `I64` is deliberately absent — it is `Type::Int`, resolved before this
    /// is reached.
    pub fn parse(name: &str) -> Option<Self> {
        let (signed, rest) = match name.split_at_checked(1)? {
            ("U", rest) => (false, rest),
            ("I", rest) => (true, rest),
            _ => return None,
        };
        let bits = match rest {
            "8" => 8,
            "16" => 16,
            "32" => 32,
            "64" => 64,
            _ => return None,
        };
        (!(signed && bits == 64)).then_some(IntKind { signed, bits })
    }

    /// The largest value the type can hold, and the smallest.
    ///
    /// Both fit in an `i128` because the widest type here is 64 bits, which is
    /// exactly why the range check can be a comparison rather than an argument.
    pub fn range(self) -> (i128, i128) {
        if self.signed {
            let half = 1i128 << (self.bits - 1);
            (-half, half - 1)
        } else {
            (0, (1i128 << self.bits) - 1)
        }
    }

    /// Whether every value of `self` is also a value of `wider` — that is,
    /// whether the conversion is the one that cannot fail.
    pub fn fits_in(self, wider: IntKind) -> bool {
        let (lo, hi) = self.range();
        let (wide_lo, wide_hi) = wider.range();
        wide_lo <= lo && hi <= wide_hi
    }
}

/// Every fixed-width integer, in the order they are declared in `std::core`.
pub const INT_KINDS: [IntKind; 7] = [
    IntKind { signed: false, bits: 8 },
    IntKind { signed: false, bits: 16 },
    IntKind { signed: false, bits: 32 },
    IntKind { signed: false, bits: 64 },
    IntKind { signed: true, bits: 8 },
    IntKind { signed: true, bits: 16 },
    IntKind { signed: true, bits: 32 },
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
    /// The 64-bit signed integer, spelled `Int` or `I64`.
    Int,
    /// One of the other integers: `U8`, `U16`, `U32`, `U64`, `I8`, `I16`,
    /// `I32`. See [`IntKind`] for why `I64` is not among them.
    Fixed(IntKind),
    /// IEEE-754 double precision.
    ///
    /// `Float` implements neither `Eq` nor `Ord`. `==` and `<` on floats are
    /// primitive and mean what IEEE says, which is what a reader expects — and
    /// is exactly why the traits are withheld, since a law-abiding `Eq` cannot
    /// say `NaN == NaN` is false. `docs/design/numbers.md`.
    Float,
    Bool,
    Str,
    Unit,
    /// An opaque machine address: a `void *`.
    ///
    /// **Not counted, not dereferenceable from Khora, and never a pointer into
    /// Khora's own heap.** It carries a handle a foreign function handed back —
    /// a `FILE *`, an `SSL_CTX *` — so it can be given to that side again.
    /// Nothing in the language produces one from a Khora value, which is what
    /// makes a dangling one impossible: every pointer that exists came from the
    /// other side, and its lifetime is that side's business.
    ///
    /// Lending a *buffer* — `Array<U8>`'s bytes — is the harder question, and
    /// this type deliberately does not answer it. `docs/design/ffi.md`.
    Ptr,
    /// One Unicode scalar value.
    ///
    /// A scalar, thirty-two bits wide, and *not* a `String` of length one: a
    /// `String` can be empty or a thousand characters, and a function that
    /// takes a character should not have to decide what those mean.
    Char,
    /// A user-declared variant type, with its type arguments.
    ///
    /// **`home` is what makes this an identity rather than a spelling.** Two
    /// modules may each declare a `Point`; without the module they are one type,
    /// and an importer looking up fields by name finds its own declaration and
    /// is told `Point` has no field `label` about a value that has exactly that
    /// field. An alias is the mirror of it: `import other::{Point as Other}`
    /// keyed under `Other` invents a type. Errata 46.
    ///
    /// `None` for a name that did not resolve, which is an error already
    /// reported. It does *not* mean "any module" — two unresolved names are
    /// equal to each other and to nothing else, so a failure here cannot
    /// quietly satisfy a comparison.
    ///
    /// [`std::fmt::Display`] prints `name` alone, because a reader wants
    /// `Point`. A message naming two types that print alike asks for
    /// [`Type::qualified`] instead.
    Adt { name: String, home: Option<khora_hir::ModulePath>, args: Vec<Type> },
    /// A function *value*'s type, effects included.
    ///
    /// The rows are why a function that needs capabilities can be passed as a
    /// value at all: without them, mentioning `analyze` charges its
    /// requirements to whatever function wrote the name rather than to whoever
    /// calls it. `List::map(analyze)` working is the largest ergonomic
    /// difference from a monadic design. `docs/design/effects.md`.
    Fn { params: Vec<Type>, ret: Box<Type>, requires: Box<Type>, raises: Box<Type> },
    /// A hole inference is free to fill.
    Var(unify::TypeVar),
    /// A type parameter the *caller* chose. Rigid: the body of a generic
    /// function cannot decide what it is. See `unify`.
    Param(String),
    /// A type applied to arguments where the head is not yet a constructor:
    /// `Self<A>` in a higher-kinded trait, or `F<B>` at a call site before `F`
    /// is known.
    ///
    /// The head is a [`Type::Param`] when rigid and a [`Type::Var`] when the
    /// caller still chooses it. Solving that variable against a concrete
    /// `Option<Int>` decides `F := Option` and `B := Int`, and the application
    /// collapses into an ordinary [`Type::Adt`] — so nothing downstream of
    /// instance selection ever sees one.
    Applied { head: Box<Type>, args: Vec<Type> },
    /// A set of labeled requirements: `{ ledger: Ledger | 'e }`.
    ///
    /// Serves both effect clauses. A capability row labels each field with the
    /// name the caller supplies it under; an error row labels each with the
    /// error's own type name, since two errors of one type cannot be told apart
    /// and by-name is how they are handled.
    ///
    /// `tail` is what else may be present: a variable for an open row, `None`
    /// for a closed one. `{}` is what an entry point must reduce to.
    Row {
        /// Sorted by label, so two rows written in different orders are one
        /// type without unification having to sort them.
        fields: Vec<(String, Type)>,
        tail: Option<Box<Type>>,
    },
    /// A fixed-length product, as in `(Int, Bool)`.
    ///
    /// The empty tuple is `Unit`, not `Tuple(vec![])`, so there is exactly one
    /// spelling of "no information".
    Tuple(Vec<Type>),
    /// An associated type projected off another type: `Self::Item`.
    ///
    /// Normalizes as soon as the owner is known: `Range::Item` becomes `Int`
    /// given `impl Iterator for Range { type Item = Int; }`. Until then it
    /// stands for itself and unifies only with the same projection.
    Assoc { owner: Box<Type>, name: String },
    /// A type-level integer, as in `Matrix<3, 4>`.
    ///
    /// Unifies only with an equal value, which is what turns a shape mismatch
    /// into a compile error instead of a runtime assertion.
    Const(i64),
    /// The type of `return`, `break` and a diverging branch. Compatible with
    /// everything, because control never reaches the consumer.
    Never,
    /// Stands in for an expression whose type could not be determined —
    /// usually downstream of an error already reported. Compatible with
    /// everything, so one mistake does not cascade.
    Unknown,
    // Phase 4 adds Row(..).
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Type::Int => write!(f, "Int"),
            Type::Ptr => write!(f, "Ptr"),
            Type::Fixed(kind) => write!(f, "{}", kind.name()),
            Type::Float => write!(f, "Float"),
            Type::Bool => write!(f, "Bool"),
            Type::Char => write!(f, "Char"),
            Type::Str => write!(f, "String"),
            Type::Unit => write!(f, "()"),
            Type::Adt { name, args, .. } if args.is_empty() => write!(f, "{name}"),
            Type::Adt { .. } if raised_row(self).is_some() => {
                write!(f, "Raised<{}>", raised_written(raised_row(self).expect("guarded")))
            }
            Type::Adt { name, args, .. } => {
                let inner: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                write!(f, "{name}<{}>", inner.join(", "))
            }
            Type::Param(name) => write!(f, "{name}"),
            // `_` rather than an internal number: this is what a Rust or
            // TypeScript developer already reads as "not pinned down yet".
            Type::Var(_) => write!(f, "_"),
            Type::Const(n) => write!(f, "{n}"),
            Type::Assoc { owner, name } => write!(f, "{owner}::{name}"),
            Type::Row { fields, tail } => {
                let mut parts: Vec<String> =
                    fields.iter().map(|(label, ty)| format!("{label}: {ty}")).collect();
                if let Some(tail) = tail {
                    parts.push(format!("| {tail}"));
                }
                if parts.is_empty() {
                    write!(f, "{{}}")
                } else {
                    write!(f, "{{ {} }}", parts.join(", "))
                }
            }
            Type::Applied { head, args } => {
                let inner: Vec<String> = args.iter().map(Type::to_string).collect();
                write!(f, "{head}<{}>", inner.join(", "))
            }
            // `(Int,)` for the one-element case, so it is not read as a
            // parenthesized `Int` - the same disambiguation Rust and Python use.
            Type::Tuple(items) => {
                let inner: Vec<String> = items.iter().map(Type::to_string).collect();
                let trailing = if items.len() == 1 { "," } else { "" };
                write!(f, "({}{trailing})", inner.join(", "))
            }
            Type::Never => write!(f, "Never"),
            Type::Unknown => write!(f, "?"),
            Type::Fn { params, ret, requires, raises } => {
                let ps: Vec<String> = params.iter().map(|p| p.to_string()).collect();
                write!(f, "({}) -> {ret}", ps.join(", "))?;
                // An empty row is the ordinary case and says nothing, so it is
                // not printed: `(Int) -> Int` should not read as a type with
                // two invisible clauses.
                if !is_empty_row(requires) {
                    write!(f, " with {requires}")?;
                }
                if !is_empty_row(raises) {
                    write!(f, " raises {raises}")?;
                }
                Ok(())
            }
        }
    }
}

/// Whether a row asks for nothing at all — no labels and no tail.
pub(crate) fn is_empty_row(ty: &Type) -> bool {
    matches!(ty, Type::Row { fields, tail } if fields.is_empty() && tail.is_none())
}

impl Type {
    /// The closed empty row: requires nothing, raises nothing.
    pub fn empty_row() -> Type {
        Type::Row { fields: Vec::new(), tail: None }
    }

    /// A row from labeled entries, canonically ordered.
    ///
    /// **A second entry under an error row's label is kept if its type
    /// differs.** An error row labels each entry with its type's name, so
    /// `Gx<Int>` and `Gx<String>` share the label `Gx`, and dropping one lost
    /// an error the code still raised: a closure raising both was typed as
    /// raising only the first, and a `catch` built for that one let the
    /// other through as an unhandled error. Kept, the two meet whatever the
    /// row is merged into -- a closure's row, a `catch`, a signature -- and
    /// are unified there, which is where one type per label is enforced and
    /// reported. A capability row labels a name against a type and keeps its
    /// first entry, as it always has -- unless the label is the type's own
    /// name (`with Box<Int> + Box<String>`), which is kept and unified the
    /// same way.
    pub fn row(mut fields: Vec<(String, Type)>, tail: Option<Type>) -> Type {
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        let mut kept: Vec<(String, Type)> = Vec::with_capacity(fields.len());
        for (label, ty) in fields {
            let duplicate = kept.iter().any(|(l, t)| {
                l == &label && (t == &ty || label != unify::row_label(&ty) || label != unify::row_label(t))
            });
            if !duplicate {
                kept.push((label, ty));
            }
        }
        Type::Row { fields: kept, tail: tail.map(Box::new) }
    }

    /// A nullary ADT whose declaring module is not known here.
    ///
    /// Two legitimate callers. The backend works on names monomorphization has
    /// already made unique, so there is nothing left to disambiguate; and a few
    /// types are the compiler's own, like [`FAILED`], which `assert` produces
    /// and no source declares.
    ///
    /// Anything reading a name a *program* wrote wants [`Type::adt_in`], or the
    /// two `Point`s of errata 46 become one type again.
    pub fn adt(name: impl Into<String>) -> Type {
        Type::Adt { name: name.into(), home: None, args: Vec::new() }
    }

    /// An ADT with the module that declares it.
    pub fn adt_in(name: impl Into<String>, home: Option<khora_hir::ModulePath>) -> Type {
        Type::Adt { name: name.into(), home, args: Vec::new() }
    }

    /// The name with its module, for a message where the short name would be
    /// ambiguous: `expected `Point`, found `Point`` helps nobody.
    ///
    /// Only [`Type::Adt`] has a module to add; everything else prints as it
    /// always does.
    pub fn qualified(&self) -> String {
        // **`::`, not `ModulePath`'s `Display`**, which joins with dots. A
        // message is read as source, and `demo.store::Entry` is not a path
        // anybody could type. The same trap caught the editor's import writer.
        let written = |home: &khora_hir::ModulePath| home.segments().join("::");
        match self {
            Type::Adt { name, home: Some(home), args } if args.is_empty() => {
                format!("{}::{name}", written(home))
            }
            Type::Adt { name, home: Some(home), args } => {
                let inner: Vec<String> = args.iter().map(|a| a.qualified()).collect();
                format!("{}::{name}<{}>", written(home), inner.join(", "))
            }
            other => other.to_string(),
        }
    }

    /// A function that needs nothing and cannot fail.
    ///
    /// Most functions in most programs, and every one the backend can build a
    /// value of today — so this is the constructor, and the effectful form is
    /// spelled out where it is meant.
    pub fn func(params: Vec<Type>, ret: Type) -> Type {
        Type::Fn {
            params,
            ret: Box::new(ret),
            requires: Box::new(Type::empty_row()),
            raises: Box::new(Type::empty_row()),
        }
    }
}

/// One trait bound written on a type parameter, with the arguments it names.
///
/// **The arguments used to be dropped**, so `T: Convert<String>` was recorded
/// as bare `Convert` and asked only "does this implement `Convert` at all" — a
/// type implementing nothing but `Convert<Bool>` satisfied it, and the
/// disagreement surfaced later as a return type nobody wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    pub name: String,
    /// Empty for a trait that takes none, which is most of them: a bound with
    /// no arguments asks the wide question and every impl of the trait answers.
    ///
    /// May mention the enclosing signature's *own* parameters, as the `U` in
    /// `fn f<T: Convert<U>, U>` does, so these are substituted against the
    /// instantiation before the question is asked.
    pub args: Vec<Type>,
    /// The module that declares the trait, as the file that wrote the bound
    /// resolves its name; `None` for a bound nothing resolved.
    ///
    /// **What this prevents: a bound met by a namesake.** `fn label<A: Show>`
    /// in a library means `std::core`'s `Show`, and a caller with a `Show` of
    /// its own met it with that trait's impl: the check passed, and the
    /// build called the caller's `show(self, k: Int)` with one argument.
    ///
    /// A caller compares this with what the name means where it stands.
    pub home: Option<khora_hir::ModulePath>,
}

impl Bound {
    /// A bound written as a bare trait name.
    pub fn bare(name: impl Into<String>) -> Bound {
        Bound { name: name.into(), args: Vec::new(), home: None }
    }
}

impl std::fmt::Display for Bound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)?;
        if let Some((first, rest)) = self.args.split_first() {
            write!(f, "<{first}")?;
            for arg in rest {
                write!(f, ", {arg}")?;
            }
            write!(f, ">")?;
        }
        Ok(())
    }
}

/// A function's declared signature.
///
/// `generics` names the rigid parameters. Inside the body they stay rigid; at
/// a call site they are instantiated to fresh variables, which is what lets two
/// calls to the same generic function have unrelated types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// Whether this names a C symbol rather than a Khora body.
    ///
    /// Only the code generator can tell the difference: to the type checker a
    /// signature written ahead of its implementation is a perfectly good one to
    /// check against. `docs/design/ffi.md`.
    pub is_extern: bool,
    pub generics: Vec<String>,
    /// What the caller must supply: the `with { .. }` row. The closed empty
    /// row when the clause is absent, so "requires nothing" is the default and
    /// an entry point needs no annotation to be checked.
    pub requires: Type,
    /// How the call can fail: the `raises ..` row, empty when absent.
    pub raises: Type,
    /// The traits each generic parameter requires, in the order declared.
    ///
    /// Parallel to `generics` rather than a map, so the parameter a bound
    /// belongs to is positional — which is how instantiation already matches
    /// arguments to parameters.
    pub bounds: Vec<Vec<Bound>>,
    pub params: Vec<Type>,
    pub ret: Type,
    /// Each parameter's name, which is its label at a direct call; `None` for
    /// `_`. Empty where the compiler made the signature up, which refuses
    /// every label rather than guessing one.
    ///
    /// Not part of [`Signature::as_fn`]: a function *type* has no labels, so a
    /// call through a value is positional and a rename is invisible to it.
    pub names: Vec<Option<String>>,
}

impl Signature {
    /// The labels a declaration's parameters give it, in order.
    pub fn names_of(f: &khora_syntax::ast::FnDecl) -> Vec<Option<String>> {
        f.params()
            .map(|list| list.params().map(|p| p.name().and_then(|n| n.ident())).collect())
            .unwrap_or_default()
    }
    /// The signature as a function type, with its parameters still rigid.
    pub fn as_fn(&self) -> Type {
        Type::Fn {
            params: self.params.clone(),
            ret: Box::new(self.ret.clone()),
            requires: Box::new(self.requires.clone()),
            raises: Box::new(self.raises.clone()),
        }
    }
}

/// A variant of an ADT and the types of its payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantInfo {
    pub type_name: String,
    /// The module that declares `type_name`.
    ///
    /// Without it, a file declaring a `Point` and importing another module's
    /// has one key for two declarations and whichever arrived first answers for
    /// both. Errata 46.
    ///
    /// `None` only for the compiler's own declarations.
    pub home: Option<khora_hir::ModulePath>,
    pub name: String,
    pub fields: Vec<Type>,
    /// What each field is called, where it has a name.
    ///
    /// Matching is positional and never needed these; `p.x` does, and so does
    /// a record literal, which names its fields and nothing else.
    pub labels: Vec<String>,
    /// Which fields were declared `mut`, positionally.
    ///
    /// Empty for a variant declared before this mattered, which reads as "none
    /// of them" — the safe answer, and the one every constructor wants.
    pub mutable: Vec<bool>,
    /// Which fields are `pub`, positionally: the ones code outside `home` may
    /// read, bind, assign or name in a literal.
    ///
    /// **Empty means every field is public**, and that is the answer for
    /// everything that is not a declared record or newtype: an effect's
    /// operations (whoever supplies a handler builds one), a variant case's
    /// payload (matching on it is what the type is for), and the compiler's
    /// own tuples. A record *with* fields fills this in even when none is
    /// `pub`, which is what makes all-`false` mean "all private" rather than
    /// "not recorded".
    pub public: Vec<bool>,
}

impl VariantInfo {
    /// Whether field `index` may be named by code in `module`.
    ///
    /// **The unit is the module, not the package**, because the module is
    /// the only unit the checker can tell apart unforgeably: a package's
    /// modules share a path prefix, and any package may declare
    /// `module std::anything;`. Inside the declaring module every field is
    /// visible, so a type's own functions are unaffected.
    pub fn field_visible_from(&self, index: usize, module: Option<&khora_hir::ModulePath>) -> bool {
        if self.home.is_none() || self.home.as_ref() == module {
            return true;
        }
        self.public.is_empty() || self.public.get(index).copied().unwrap_or(false)
    }

    /// Every field `module` cannot see, in declared order.
    ///
    /// All of them rather than the first: a message naming one private field
    /// sends the reader to open it and come back to be told about the next.
    pub fn hidden_from(&self, module: Option<&khora_hir::ModulePath>) -> Vec<usize> {
        (0..self.fields.len()).filter(|i| !self.field_visible_from(*i, module)).collect()
    }

    /// The position and type of a named field.
    pub fn field(&self, label: &str) -> Option<(usize, &Type)> {
        let index = self.labels.iter().position(|l| l == label)?;
        self.fields.get(index).map(|ty| (index, ty))
    }

    /// Whether a named field may be written after the record is built.
    pub fn is_mut(&self, label: &str) -> bool {
        self.labels
            .iter()
            .position(|l| l == label)
            .and_then(|i| self.mutable.get(i))
            .copied()
            .unwrap_or(false)
    }

    /// Whether any field may be written. What makes a value unshareable, and
    /// what ends the DAG invariant — see `docs/design/memory.md`.
    pub fn has_mutable_field(&self) -> bool {
        self.mutable.iter().any(|m| *m)
    }
}

/// The marker trait that answers for a type the compiler cannot see inside.
///
/// `docs/design/sharing.md`.
pub const SHARE: &str = "Share";

/// The trait a `${..}` hole calls.
///
/// Named here rather than spelled at the two places that want it, because a
/// string literal in a checker is a rename waiting to go wrong quietly.
pub const SHOW: &str = "Show";

/// The trait a `for` loop pulls from, and the one it asks for a cursor when
/// the loop's operand is not one. See `khora_hir::body::Expr::Walked`.
pub const ITERATOR: &str = "Iterator";
/// See [`ITERATOR`].
pub const ITERABLE: &str = "Iterable";

/// What each type name written in one file actually refers to.
///
/// A name is a spelling and a type is a declaration; this is the map between
/// them. Two things follow (errata 46): a file's own `Point` is distinct from
/// one it imports, and an alias resolves to the *declared* name, so
/// `import other::{Point as Other}` gives `Other` and `other::Point` one
/// identity rather than two.
///
/// A file's own declaration wins over an import of the same name, which is what
/// shadowing means everywhere else in the language.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypeHomes {
    /// Local spelling to the module that declares it and the name it is
    /// declared under.
    by_name: HashMap<String, (khora_hir::ModulePath, String)>,
    /// Local spelling of a `row` declaration to the capabilities it names.
    ///
    /// **Rows are kept apart from `by_name` because a row is not a type.** A
    /// type name resolves to a *declaration* -- `Type::Adt(module, name)`,
    /// nominal, needing nothing else -- and a `with Deps` has to become the
    /// fields themselves, because a row is structural and there is nothing to
    /// point at. So this holds the expansion rather than the home.
    rows: HashMap<String, Vec<(String, Type)>>,
    /// The local spellings in `by_name` that name a trait.
    ///
    /// **A trait is in `by_name` so that a bound can find its home, and that
    /// let it be written as a type.** `fn render_one(item: Show)` made `item`
    /// a nominal `Show` that implements nothing, and the reader was told
    /// ``Show` does not implement `Show``. Knowing which names are traits is
    /// what lets `named_type` refuse to make a type of one, and
    /// `crate::unresolved` say what was meant instead.
    traits: HashSet<String>,
}

impl TypeHomes {
    /// The declaration `local` names here, as `(module, declared name)`.
    ///
    /// `None` for a name nothing declares — a type parameter has already been
    /// handled by the time this is asked, so what is left is a name that did
    /// not resolve, and that is an error somebody else reports.
    pub fn of(&self, local: &str) -> Option<(khora_hir::ModulePath, String)> {
        self.by_name.get(local).cloned()
    }

    /// What this file calls the type `name` declared in `home`: its alias
    /// where it was imported under one, and `name` where it is not in scope.
    ///
    /// For a message that tells somebody what to write.
    pub fn spelling(&self, home: Option<&khora_hir::ModulePath>, name: &str) -> String {
        let is_it = |found: &(khora_hir::ModulePath, String)| Some(&found.0) == home && found.1 == name;
        if self.by_name.get(name).is_some_and(is_it) {
            return name.to_string();
        }
        // The least of several aliases, since a map has no order of its own.
        let aliases = self.by_name.iter().filter(|(_, found)| is_it(found)).map(|(local, _)| local);
        aliases.min().cloned().unwrap_or_else(|| name.to_string())
    }

    /// The capabilities a `row` names, or `None` for anything else.
    pub fn row(&self, local: &str) -> Option<&[(String, Type)]> {
        self.rows.get(local).map(Vec::as_slice)
    }

    /// Whether `local` names a trait here, rather than a type or an effect.
    pub fn is_trait(&self, local: &str) -> bool {
        self.traits.contains(local)
    }

    /// Records a declaration this file makes itself.
    pub fn declares(&mut self, name: &str, home: &khora_hir::ModulePath) {
        self.by_name.insert(name.to_string(), (home.clone(), name.to_string()));
    }
}

/// Where every type name one file can write comes from.
#[salsa::tracked(returns(ref))]
pub fn type_homes(db: &dyn Db, file: SourceFile) -> TypeHomes {
    let mut homes = TypeHomes::default();
    let items = khora_hir::item_map(db, file);

    // Declarations first, so an import cannot displace them.
    if let Some(home) = &items.module {
        for item in &items.items {
            if is_a_type(item.kind) {
                homes.declares(&item.name, home);
                if item.kind == khora_hir::ItemKind::Trait {
                    homes.traits.insert(item.name.clone());
                }
            }
        }
    }

    for origin in &khora_hir::file_scope(db, file).origins {
        // Only the import that wins the spelling says whether it is a trait:
        // a type declared here under the same name shadows it.
        if is_a_type(origin.kind) && !homes.by_name.contains_key(&origin.local) {
            homes
                .by_name
                .insert(origin.local.clone(), (origin.module.clone(), origin.name.clone()));
            if origin.kind == khora_hir::ItemKind::Trait {
                homes.traits.insert(origin.local.clone());
            }
        }
    }

    // **Rows last, because their fields are types and the names have to be in
    // place first.** A row's fields are read with the homes built above, so a
    // `row Deps = { db: Db }` in a file that imported `Db` resolves it the same
    // way the signature below it would.
    collect_rows(db, file, &mut homes);
    homes
}

/// Fills in [`TypeHomes::rows`]: this file's own `row` declarations, and the
/// ones it imported.
///
/// **An imported row is expanded here rather than pointed at.** A type crosses
/// a module boundary as `(module, name)` and needs nothing else, because it is
/// nominal. A row is structural: `with Deps` has to *become* `{ db: Db }`, so
/// the declaring file is parsed and its fields are read. `source_root` is what
/// makes that reachable from a per-file query.
fn collect_rows(db: &dyn Db, file: SourceFile, homes: &mut TypeHomes) {
    let take = |source: SourceFile, declared: &str, local: &str, homes: &mut TypeHomes| {
        for decl in khora_db::parse(db, source).source_file().decls() {
            let ast::Decl::Row(r) = decl else { continue };
            if r.name().and_then(|n| n.ident()).as_deref() != Some(declared) {
                continue;
            }
            let Some(body) = r.definition() else { continue };
            let (labels, types) = crate::syntax::record_fields(&body, &[], homes);
            let mut fields: Vec<(String, Type)> = labels.into_iter().zip(types).collect();
            for field in body.row_tail().iter().flat_map(|t| t.fields()) {
                let Some(label) = field.name().and_then(|n| n.ident()) else { continue };
                fields.push((label, crate::type_of_syntax(field.ty().as_ref(), &[], homes)));
            }
            homes.rows.insert(local.to_string(), fields);
        }
    };

    for item in &khora_hir::item_map(db, file).items {
        if item.kind == khora_hir::ItemKind::Row {
            take(file, &item.name, &item.name, homes);
        }
    }

    let Some(root) = khora_db::source_root(db) else { return };
    let graph = khora_hir::module_graph(db, root);
    for origin in &khora_hir::file_scope(db, file).origins {
        if origin.kind != khora_hir::ItemKind::Row {
            continue;
        }
        let Some(source) = graph.file(&origin.module) else { continue };
        take(source, &origin.name, &origin.local, homes);
    }
}

/// Whether an item is something a type name can refer to.
///
/// An `effect` is one: it is a record of function types, and a `with` clause
/// names it exactly as a type annotation names a type.
fn is_a_type(kind: khora_hir::ItemKind) -> bool {
    matches!(
        kind,
        khora_hir::ItemKind::Type | khora_hir::ItemKind::Effect | khora_hir::ItemKind::Trait
    )
}

/// The type whose `spawn` starts a fiber.
///
/// Named here rather than in the backend because the *checker* enforces what
/// may cross into one, and a rule about sharing is a type error rather than a
/// code-generation one.
pub const FIBER_TYPE: &str = "Fiber";

/// The nursery type, whose `spawn` starts a fiber the same way, admitted first.
pub const FIBERS_TYPE: &str = "Fibers";

/// The certified-closure wrapper. `SharedFn::of` is where the check happens.
pub const SHARED_FN_TYPE: &str = "SharedFn";

/// The type a finalizer is deferred into, which may not reach another fiber.
///
/// **What this prevents: a finalizer run on a fiber other than the one that
/// deferred it.** A finalizer's captures need not be `Share` -- `acquire` of
/// a connection with `mut` fields is what one is for -- so a `Region` or
/// `Scope` that could cross let another fiber run and release a record this
/// fiber was still writing, a use-after-free once the writer replaces a
/// field the finalizer is reading. So neither crosses, and every finalizer
/// is deferred, run and released on one fiber.
///
/// The cost is the pattern it refuses: a child that acquires into its
/// parent's scope. The child opens its own with `scoped`, and every refusal
/// says so. `Region::root()` is reachable by name from any fiber, so no type
/// rule can close that route; the runtime traps it instead.
///
/// **Matched by name, like the rest of this file's constants**, so a user's
/// own record called `Region` or effect called `Scope` is held to it too:
/// refused a crossing it would otherwise be allowed. Errata 46.
pub const REGION_TYPE: &str = "Region";
/// The capability a finalizer is deferred through. See [`REGION_TYPE`].
pub const SCOPE_EFFECT: &str = "Scope";

/// The database capability, `std::db::Db`, which may not reach another
/// fiber either.
///
/// **What this prevents: two fibers driving one connection.** A pool's lease
/// lends the borrower's fiber the connection itself, and the driver writes
/// the connection's `mut` fields on every statement: its read buffer, its
/// prepared statements, its transaction depth. A second fiber using the
/// lease's `db` counted and wrote objects the first had made, which the
/// debug owner check traps on and a release build turns into a
/// use-after-free, and each fiber could release or roll back the other's
/// savepoint. Serializing the statements is not enough, because what they
/// store into the connection is still counted by two fibers.
///
/// What it buys is the lent connection: a `Db` handler never crosses, so it
/// may capture a record with `mut` fields, as a `Scope` handler captures its
/// region. With it a pool lends the connection over one hand-off per lease,
/// instead of a round trip to a serving fiber on every statement (7k
/// instructions a statement, measured by the design round).
///
/// The cost is the pattern it refuses: a body that fans its statements out
/// to fibers of its own. Each of those fibers takes a lease of its own, and
/// every refusal says so. A test double that holds no connection is refused
/// the same, because the rule is about the type, not the handler.
pub const DB_EFFECT: &str = "Db";

/// Which of the types that stay on their fiber a name is.
///
/// One enum rather than three comparisons, so that the reason a refusal
/// gives and the module a type is expected to come from are each one
/// exhaustive `match`: a fourth type added here has to say both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FiberBound {
    /// [`REGION_TYPE`]: its finalizers run on the fiber that deferred them.
    Region,
    /// [`SCOPE_EFFECT`]: defers into a region.
    Scope,
    /// [`DB_EFFECT`]: drives a connection its fiber writes.
    Db,
    /// std's [`RAISED_TYPE`]: holds an error and a note that its fiber
    /// alone counts. Never answered by [`FiberBound::of`], which goes by
    /// name: a user's own `Raised` is an ordinary type, and only
    /// [`raised_row`] tells the two apart.
    Raised,
}

impl FiberBound {
    /// The type `name` stays on its fiber as, if it does.
    pub fn of(name: &str) -> Option<FiberBound> {
        match name {
            REGION_TYPE => Some(FiberBound::Region),
            SCOPE_EFFECT => Some(FiberBound::Scope),
            DB_EFFECT => Some(FiberBound::Db),
            _ => None,
        }
    }

    /// The module std declares it in, which is how a refusal tells std's own
    /// from a user's type of the same name that the rule catches by name.
    pub fn home(self) -> [&'static str; 2] {
        match self {
            FiberBound::Region | FiberBound::Scope | FiberBound::Raised => ["std", "core"],
            FiberBound::Db => ["std", "db"],
        }
    }
}

/// Whether `name` is [`REGION_TYPE`], [`SCOPE_EFFECT`] or [`DB_EFFECT`].
pub fn stays_on_its_fiber(name: &str) -> bool {
    FiberBound::of(name).is_some()
}

/// Every declaration the compiler treats specially, by the name it goes by.
///
/// **These are matched by name, and a name is not an identity.** A user's
/// `Array` and `std::core`'s are one type to everything downstream, so without
/// a check the user's would be given the runtime's array layout and dropping
/// one would read a garbage element width and abort the process. Not "no
/// privilege": memory corruption.
///
/// [`collides_with_a_builtin`] refuses that collision. It does not solve the
/// underlying problem, which is that a type is keyed by a bare `String` — see
/// errata 46 for what a `home` on [`Type::Adt`] fixes and what it does not.
///
/// `Int`, `Float`, `Bool`, `String` and `Ptr` are listed although they are not
/// ADTs: [`named_type`] answers with the builtin before consulting the file, so
/// a user's `type String` would silently never exist.
///
/// `Share` is a trait, so no *definition* of it can conflict — a marker trait
/// is empty, and two declarations of it are the same three characters. It is
/// listed as compiler-known, not as something the check below acts on.
pub const COMPILER_KNOWN: [&str; 13] = [
    SHARE,
    FIBER_TYPE,
    SHARED_FN_TYPE,
    "Fibers",
    "Shared",
    "Channel",
    "Array",
    "Int",
    "I64",
    "Float",
    "Bool",
    "String",
    "Ptr",
];

/// Whether declaring `name` with a definition would collide with the compiler.
///
/// **Only a definition collides.** `pub type Array<A>;` with no right-hand side
/// is how the builtin is *named*, which is what `std::core` writes and what
/// every backend test writes to reach an array without importing `std`. It
/// claims nothing the compiler does not already provide.
///
/// `type Array = { label: String }` is the other thing: a shape the compiler
/// ignores in favor of the runtime's, on a name it will hand an array's
/// layout. That is the only case worth refusing.
///
/// So the rule needs no exemption for `std` and no blessed module — which is
/// just as well, since there is nothing finer than a module path to check
/// against until a package has an identity of its own (roadmap 10.2).
pub fn collides_with_a_builtin(name: &str) -> bool {
    COMPILER_KNOWN.contains(&name)
}

/// `std::core`'s failure value, `Raised<'er>`: what a body raising the row
/// `'er` failed with.
///
/// **Always a box, at any row.** `Raised<Pay>` is not `Pay`: one is a box
/// holding which error it is, the other is laid out as a `Pay`. A rule that
/// let one stand for the other when a row happened to close chose the layout
/// after code that read the value was already typed, and read a `Pay`'s fields
/// as a box (ICEs, misaligned pointers, segfaults). `Raised::only` is the one
/// place the two meet, and it converts.
pub const RAISED_TYPE: &str = "Raised";

/// The row entry of a failure that forgot its row; see `Raised::forget`.
pub const OPAQUE_TYPE: &str = "Opaque";

/// Whether `home` is `std::core`.
fn is_std_core(home: &khora_hir::ModulePath) -> bool {
    let s = home.segments();
    s.len() == 2 && s[0] == "std" && s[1] == "core"
}

/// Whether `ty` is `std::core`'s `Opaque`, and not a user's type of that name.
///
/// **By home, never by name alone.** `Opaque` turns off a `catch`'s
/// reachability and coverage checks, because any error type can arrive
/// under it; a program's own `type Opaque` matched by name turned them off for
/// an ordinary error.
pub fn is_std_opaque(ty: &Type) -> bool {
    matches!(ty, Type::Adt { name, home: Some(home), args }
        if name == OPAQUE_TYPE && args.is_empty() && is_std_core(home))
}

/// The row of a `Raised<'er>`, if `ty` is one.
///
/// A type named `Raised` with no home is taken as std's: a mention inside
/// `std::core` itself, or a test module standing in for it, is resolved
/// without one. One with a home elsewhere is a user's own type.
pub fn raised_row(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Adt { name, home, args } if name == RAISED_TYPE && args.len() == 1 => {
            home.as_ref().is_none_or(is_std_core).then(|| &args[0])
        }
        _ => None,
    }
}

/// A `Raised` over `row`, as `std::core` declares it.
pub fn raised_of(row: Type) -> Type {
    Type::Adt {
        name: RAISED_TYPE.to_string(),
        home: Some(khora_hir::ModulePath::new(vec!["std".into(), "core".into()])),
        args: vec![row],
    }
}

/// A `Raised`'s row as a `raises` clause writes it: `A + B`, `A + 'er`, with
/// `..` for a rest not decided yet.
///
/// **What a message prints.** The row's own `Display` is the checker's
/// notation, `{ Pay: Pay, | _ }`, which no program contains.
pub fn raised_written(row: &Type) -> String {
    let Type::Row { fields, tail } = row else { return row.to_string() };
    let mut parts: Vec<String> = fields.iter().map(|(_, t)| t.to_string()).collect();
    match tail.as_deref() {
        None => {}
        Some(Type::Param(name)) => parts.push(name.clone()),
        Some(_) => parts.push("..".to_string()),
    }
    if parts.is_empty() { "{}".to_string() } else { parts.join(" + ") }
}

/// The error a failed assertion is.
///
/// Not a type a program can declare or name: `assert` is the only thing that
/// produces one and a test is the only thing that catches one, so there is
/// nothing for a `catch` arm to say about it.
pub const FAILED: &str = "Failed";

/// The label an error type carries in a `raises` row: its own name.
///
/// One definition, in `unify`, because substitution has to relabel with it.
use unify::row_label as label_of;

/// Whether `declared` and `written` name the same set of fields.
fn covers(declared: &[String], written: &[&str]) -> bool {
    declared.len() == written.len() && declared.iter().all(|d| written.iter().any(|w| w == d))
}

// One module per responsibility. This was 4,543 lines, of which one `impl
// Checker` was 2,350 — a new reader looking for where a call's arguments are
// checked had no way to find it but to read the file. Roadmap 9.6.3.
mod check;
mod constants;
mod exports;
mod foreign_calls;
mod forging;
mod imports;
mod lending;
mod unimplemented;
mod reporting;
pub mod runtime_externs;
mod map;
mod preview;
mod queries;
mod standard_library;
mod syntax;
mod undetermined;
mod unresolved;

pub use foreign::{can_raise, foreign_obstacle, foreign_signature_obstacle};
pub use forging::{
    constructor, may_construct_capabilities, Constructor, Internal, Listener, CONSTRUCTORS, LISTENERS, STD_INTERNAL,
};
pub use imports::{foreign_symbols, ForeignDecl};
pub use preview::{
    in_standard_library, marked_builtin_methods, preview_item, preview_method, PreviewItem,
};
pub use unimplemented::{is_named_intrinsic, NAMED_INTRINSICS};

pub use reporting::*;
pub use map::*;
pub use queries::*;
pub use syntax::*;
