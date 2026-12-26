//! Function bodies, lowered.
//!
//! Item collection answers "what exists and where"; this answers "what does it
//! do".
//!
//! # Why arenas
//!
//! Expressions and patterns live in side arenas indexed by [`ExprId`] and
//! [`PatId`] rather than in a tree of boxes. Every later pass — type inference,
//! Perceus, codegen — needs to attach its own information to each node, and an
//! index is a key those passes can use without touching this crate's types or
//! holding a borrow of the syntax tree.
//!
//! # Where the decision tree went
//!
//! Not here, deliberately. Exhaustiveness and reachability are computed by
//! Maranget's usefulness algorithm over a *pattern matrix*, and the decision
//! tree is compiled from that same matrix — so building the tree first would
//! mean reconstructing the matrix to check it. HIR keeps the arms as written
//! and the tree is compiled later, nearer codegen, which is what rustc does and
//! why the two consumers do not fight over one shape.
//!
//! # Scope
//!
//! Every expression form in the grammar lowers, so there is no
//! `Expr::Unsupported`. [`Expr::Missing`] marks a hole a *parse* error left,
//! which is a different thing and always will be.

use khora_db::{Db, SourceFile};
use khora_syntax::ast::{self, AstNode};
use text_size::{TextRange, TextSize};

use crate::{item_map, HirError};

macro_rules! arena_id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

arena_id!(ExprId);
arena_id!(PatId);
arena_id!(LocalId);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Literal {
    Int(String),
    Float(String),
    Str(String),
    /// One Unicode scalar value, already unescaped.
    ///
    /// A `char` rather than the source text, because every reader of this
    /// wants the value and none wants the spelling: `'\n'`, `'\u{41}'` and
    /// `'A'` differ only in how they were written.
    Char(char),
    Bool(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    And,
    Or,
}

impl BinOp {
    fn from_token(text: &str) -> Option<BinOp> {
        let op = match text {
            "+" => BinOp::Add,
            "-" => BinOp::Sub,
            "*" => BinOp::Mul,
            "/" => BinOp::Div,
            "%" => BinOp::Rem,
            "==" => BinOp::Eq,
            "!=" => BinOp::Ne,
            "<" => BinOp::Lt,
            ">" => BinOp::Gt,
            "<=" => BinOp::Le,
            ">=" => BinOp::Ge,
            "&&" => BinOp::And,
            "||" => BinOp::Or,
            _ => return None,
        };
        Some(op)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

/// A local binding: a parameter, a `let`, or a name bound by a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub name: String,
    pub is_mut: bool,
    pub range: TextRange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stmt {
    Let {
        pat: PatId,
        /// The annotation, when one was written. Checked against the
        /// initializer rather than ignored — see [`TypeRef`].
        ty: Option<TypeRef>,
        init: Option<ExprId>,
    },
    Expr(ExprId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchArm {
    pub pat: PatId,
    pub guard: Option<ExprId>,
    pub body: ExprId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    /// A hole left by a parse error. Type inference treats it as compatible
    /// with anything, so one syntax error does not cascade into ten type
    /// errors.
    Missing,
    Literal(Literal),
    /// A resolved local binding.
    Local(LocalId),
    /// A `::` path resolved against the module graph.
    Path(crate::Resolution),
    /// A name that did not resolve. The error is already reported; this keeps
    /// the tree shaped so later passes still see the surrounding structure.
    Unresolved(String),
    Field {
        base: ExprId,
        name: String,
    },
    Call {
        callee: ExprId,
        args: Vec<ExprId>,
    },
    Binary {
        op: BinOp,
        lhs: ExprId,
        rhs: ExprId,
    },
    Unary {
        op: UnOp,
        operand: ExprId,
    },
    Assign {
        target: ExprId,
        value: ExprId,
    },
    If {
        condition: ExprId,
        then_branch: ExprId,
        else_branch: Option<ExprId>,
    },
    Match {
        scrutinee: ExprId,
        arms: Vec<MatchArm>,
    },
    Block {
        stmts: Vec<Stmt>,
        tail: Option<ExprId>,
    },
    While {
        condition: ExprId,
        body: ExprId,
    },
    Loop {
        body: ExprId,
    },
    Break(Option<ExprId>),
    Continue,
    Return(Option<ExprId>),
    Tuple(Vec<ExprId>),
    /// The value of a `${..}` hole, as text.
    ///
    /// **Written by the interpolation desugaring and by nothing else.** It is
    /// a call to `Show::show` that the compiler makes on the author's behalf,
    /// which is why it is a node rather than an ordinary method call: a method
    /// call resolves through the names in scope, and interpolating a value
    /// should not require importing the trait that prints it. The hole is the
    /// use; `Show` is not named in the source and asking for it to be would
    /// reintroduce exactly the import trap that trait bounds just came out of
    /// — a lint calling the import unused, and removing it breaking the build.
    ///
    /// Every hole is wrapped, including one that is already a `String`:
    /// `impl Show for String` is the identity, so uniformity costs a call the
    /// optimizer removes rather than a check the desugaring cannot make. It
    /// runs before types exist and has no way to know.
    ///
    /// `"n = ${n}"` where `n: Int` used to be `string concatenation: expected
    /// String, found Int`, so every number in a message needed an explicit
    /// `Int::to_string` — which three documented examples in the guide quietly
    /// left out, and which the first person to print a table called the single
    /// biggest tax in the language.
    Shown(ExprId),
    /// What a `for` loop walks: its iterable, or a cursor over it.
    ///
    /// **Written by the `for` desugaring and by nothing else**, and a node for
    /// the reason `Shown` is one: which of the two it means depends on the
    /// operand's type, and the desugaring runs before there are types. An
    /// `Iterator` -- `List`, `Range`, an adapter, anybody's own -- is walked as
    /// it stands and the node is its operand, so those loops compile to what
    /// they compiled to before the node existed. Anything else that
    /// implements `Iterable` is walked through `Iterable::iter`, which the
    /// checker records as this node's callee the way it records `Show::show`
    /// for a hole.
    ///
    /// Resolved against the type rather than through the names in scope, so
    /// a loop over a `Vector` needs the imports a loop over a `List` needs
    /// and never `Iterable`: a loop that compiled only once a name it never
    /// writes was imported would be the trap errata 58 was about.
    Walked(ExprId),
    /// `raise DbError::Timeout` — leaves the function with an error.
    ///
    /// Type `Never`, so it stands wherever an expression can.
    Raise(ExprId),
    /// `f()!` — this call can leave the enclosing function.
    ///
    /// Type-wise the identity: `f()!` has the type `f()` has. Its work is to
    /// mark, and to say where the branch goes. `docs/design/effects.md`
    /// justifies the mark on readability; `docs/design/effect-runtime.md` §2
    /// notes it is also exactly where the check belongs.
    Try(ExprId),
    /// `f()! catch { .. }` — handles part of the error row.
    ///
    /// The arms are patterns over error *values*, and the set of error types
    /// their constructors belong to is exactly what the row loses: an error
    /// type nobody matched still leaves through the `!`. So this is not sugar
    /// for a `match` on a `Result`; the branch it compiles to is the one `!`
    /// already emits, with the handled types diverted to the arms instead of
    /// returned onward.
    Catch {
        inner: ExprId,
        arms: Vec<MatchArm>,
    },
    /// The closure currently executing, inside its own body.
    ///
    /// `let go = fn n => .. go(n - 1) ..` reads as a capture and would be one:
    /// the closure would hold a counted reference to itself, which is a cycle,
    /// and reference counting does not collect cycles. It need not be a
    /// reference at all — a lifted lambda already receives its own closure
    /// object as its first argument, so self-recursion goes through that.
    ///
    /// See `docs/design/memory.md` §3.
    LambdaSelf,
    /// `{ x: 1, y: 2 }`, or the operations of a `handler for E { .. }`.
    ///
    /// `owner` is the type when the syntax names one — `handler for Ledger`
    /// does — and `None` for a bare literal, whose type the checker finds from
    /// the labels.
    Record {
        owner: Option<String>,
        fields: Vec<(String, ExprId)>,
        /// `{ ..old, field: value }` — where the fields nobody named come
        /// from.
        ///
        /// A new record either way: this says which values are carried over,
        /// not that anything is written in place. `old` is unchanged and
        /// still whatever it was.
        base: Option<ExprId>,
    },
    /// `(x) => x + 1`.
    ///
    /// The body lives in the *same* arena as the enclosing function, which is
    /// what lets a captured local keep its identity: `captures` names locals
    /// declared outside the lambda, and the type map and reference-counting
    /// plan cover the lambda's expressions without a second pass over a second
    /// body.
    Lambda {
        /// Capabilities this lambda names and cannot resolve lexically, so it
        /// requires them instead — the label and the binding that holds it.
        ///
        /// **`nursery(fn () => nursery.adopt(f))` used to be the one thing a
        /// lambda could not do.** `capability-passing.md`'s rule is "resolve a
        /// capability lexically if you can and require it if you cannot", and
        /// a lambda could already *require* one it never mentioned — a call
        /// inside it carries the row — but not one it named, because a bare
        /// name is resolved by ordinary lookup and there was nothing to find.
        /// Every group of children needed a named top-level function to hold
        /// it, and three of one program's existed for no other reason.
        ///
        /// The objection recorded against fixing it was that inventing a
        /// binding for any unresolved name turns a typo into a requirement and
        /// loses "cannot find `x` in this scope". The binding is invented here
        /// and the *error* is deferred: the checker knows the lambda's expected
        /// row, and a label that row does not name is reported at the span
        /// this pattern carries. The message moves rather than disappearing.
        evidence: Vec<(String, PatId)>,
        params: Vec<PatId>,
        /// What each parameter was *annotated* with, positionally, and `None`
        /// where it was not.
        ///
        /// Carried for the same reason [`TypeRef`] exists at all: without it
        /// `fn (s: String) => s + "b"` was lowered as though the annotation had
        /// never been written, the parameter got a bare inference variable, and
        /// `+` defaulted the variable to `Int` and reported `expected Int,
        /// found String` about a line that says `String` on its face. An
        /// annotation that is only a comment is worse than no annotation,
        /// because it is believed.
        param_types: Vec<Option<TypeRef>>,
        body: ExprId,
        /// Locals from an enclosing scope that the body reads, in first-use
        /// order. Captured **by value**: the closure takes its own reference.
        captures: Vec<LocalId>,
    },
    Unit,
}

/// A type as *written*, kept for the places a body needs one.
///
/// A `let` annotation is the only one so far, and until this existed it was
/// parsed and then dropped on the floor — `let x: Bool = 5` compiled clean,
/// which is errata 36 and the reason this is here.
///
/// An echo of `ast::Type` rather than a `khora_types::Type`, because HIR sits
/// below the type system and cannot name one. It is deliberately *not* a
/// second interpreter: `khora_types` resolves this through the same
/// `named_type` that resolves the syntax, so a name means one thing however it
/// arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeRef {
    /// `Map<String, Int>`, `Int`, `T`, `T::Item`.
    Named { name: String, args: Vec<TypeRef> },
    Tuple(Vec<TypeRef>),
    Unit,
    /// A bare integer in type position: the `3` in `Matrix<3, 4>`.
    Const(i64),
    /// `(Int, String) -> Bool raises Oops`, clauses and all.
    ///
    /// Carried so that `let f: (Int) -> Int = fn x => ..` reaches the lambda
    /// as an expectation and is checked against it. Until it was, the
    /// annotation became `Opaque` and `let f: (Int) -> Int = fn x => "s"`
    /// checked clean: an annotation that is only a comment is worse than no
    /// annotation, because it is believed.
    ///
    /// `requires` and `raises` are the clauses *as written*, `None` when the
    /// clause is absent — which is not the same as an empty row, because a
    /// `with` clause may name a `row` declaration whose fields only
    /// `khora_types` can look up. This echo does not interpret them; it
    /// carries them to the one function that does.
    Fn {
        params: Vec<TypeRef>,
        ret: Box<TypeRef>,
        requires: Option<Box<TypeRef>>,
        raises: Option<Box<TypeRef>>,
    },
    /// A row written in type-argument position: the `{ Oops: Oops }` in
    /// `Job<Int, { Oops: Oops }>`. Echoed because collapsing it to `Opaque`
    /// made the row slot `Type::Unknown`, which `undetermined` refuses.
    ///
    /// Each tail is a whole type rather than a name because a `with` clause's
    /// tail may be `Self::Effects`, and a name cannot say that. There may be
    /// several, `{ 'r | Deps | log: Log }`, and which of them is the open end
    /// and which a `row` to splice is a lookup only `khora_types` can do.
    Row { fields: Vec<(String, TypeRef)>, tails: Vec<TypeRef> },
    /// `Oops + Bang + 'er`, already flattened.
    ///
    /// **Flattened here, because `A + B + C` parses as `(A + B) + C`.** A
    /// reader taking the direct operands sees a nested union and `C`, and the
    /// nested one has no meaning as a row entry — it becomes one entry
    /// labeled after nothing, so the row carries `C` and a ghost.
    Union(Vec<TypeRef>),
    /// A shape this echo does not carry — a `Variant` or a `Forall`. Checked
    /// as `Unknown`, which is to say not checked, which is what every
    /// annotation used to get.
    Opaque,
}

impl TypeRef {
    /// Reads one off the syntax, or `Opaque` for a shape not carried yet.
    pub fn of_syntax(ty: &ast::Type) -> TypeRef {
        match ty {
            ast::Type::Unit(_) => TypeRef::Unit,
            ast::Type::Paren(p) => {
                p.inner().as_ref().map_or(TypeRef::Opaque, TypeRef::of_syntax)
            }
            ast::Type::Literal(l) => l.value().map_or(TypeRef::Opaque, TypeRef::Const),
            ast::Type::Tuple(t) => {
                TypeRef::Tuple(t.elements().map(|e| TypeRef::of_syntax(&e)).collect())
            }
            ast::Type::Path(p) => {
                // A bare `'r` is one token with no `Path` under it. Reading it
                // as the empty name is errata 30, and once was enough.
                if let Some(row_var) = p.row_var() {
                    return TypeRef::Named { name: row_var.text().to_string(), args: Vec::new() };
                }
                TypeRef::Named {
                    name: p.path().map(|p| p.text_path()).unwrap_or_default(),
                    args: p
                        .type_args()
                        .map(|a| a.args().map(|t| TypeRef::of_syntax(&t)).collect())
                        .unwrap_or_default(),
                }
            }
            // **The clauses are carried, not interpreted.** A `with` clause
            // may name a `row` declaration and a `raises` clause labels its
            // entries by the error's declared name; both are lookups only
            // `khora_types` can do, and an echo that did them here would be a
            // second row interpreter drifting from the signature path. What
            // this arm produces is the written shape, which
            // `khora_types::syntax::row_of_ref` reads — the same function the
            // signature path reads.
            //
            // Until it did, a function type carrying either clause fell to
            // `Opaque` and then to `Type::Unknown`, so the *correct* row in a
            // `let` annotation switched off the checking of that binding and
            // moved the error to a line the reader did not write.
            ast::Type::Fn(f) => {
                let params = match f.param_type() {
                    Some(ast::Type::Tuple(t)) => {
                        t.elements().map(|e| TypeRef::of_syntax(&e)).collect()
                    }
                    Some(ast::Type::Unit(_)) | None => Vec::new(),
                    Some(ast::Type::Paren(p)) => {
                        vec![p.inner().as_ref().map_or(TypeRef::Opaque, TypeRef::of_syntax)]
                    }
                    Some(other) => vec![TypeRef::of_syntax(&other)],
                };
                let ret = f.return_type().as_ref().map_or(TypeRef::Opaque, TypeRef::of_syntax);
                let clause = |c: Option<ast::Type>| c.map(|t| Box::new(TypeRef::of_syntax(&t)));
                TypeRef::Fn {
                    params,
                    ret: Box::new(ret),
                    requires: clause(f.with_clause().and_then(|c| c.row())),
                    raises: clause(f.raises_clause().and_then(|c| c.row())),
                }
            }
            ast::Type::Record(r) => {
                let after_tail: Vec<ast::Field> =
                    r.row_tail().map(|t| t.fields().collect()).unwrap_or_default();
                let fields = r
                    .fields()
                    .chain(after_tail)
                    .filter_map(|f| {
                        let label = f.name()?.ident()?;
                        Some((label, f.ty().as_ref().map_or(TypeRef::Opaque, TypeRef::of_syntax)))
                    })
                    .collect();
                let tails = r
                    .row_tail()
                    .map(|t| t.types().map(|t| TypeRef::of_syntax(&t)).collect())
                    .unwrap_or_default();
                TypeRef::Row { fields, tails }
            }
            // Flattened, because `A + B + C` parses as `(A + B) + C` and a
            // nested union has no meaning as a row entry.
            ast::Type::Union(u) => TypeRef::Union(
                crate::body::union_operands(&ast::Type::Union(u.clone()))
                    .iter()
                    .map(TypeRef::of_syntax)
                    .collect(),
            ),
            // **Named rather than a `_`, so the next variant is a compile
            // error.** A shape this echo does not recognize becomes the type
            // that agrees with everything, and the annotation passes by saying
            // nothing — errata 30, 59, 60 and 88 are one story. Listing them
            // asks the author of the next variant what it means here.
            ast::Type::Variant(_) | ast::Type::Forall(_) => TypeRef::Opaque,
        }
    }
}

/// Every leaf of a `+` chain, however the parser nested them.
///
/// `A + B + C` parses as `(A + B) + C`, so a reader that takes a union's
/// direct operands sees a nested union and `C` — and the nested one becomes
/// one row entry labeled after nothing, so the row carries `C` and a ghost.
fn union_operands(ty: &ast::Type) -> Vec<ast::Type> {
    let ast::Type::Union(u) = ty else { return vec![ty.clone()] };
    u.operands().flat_map(|operand| union_operands(&operand)).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pat {
    Missing,
    Wildcard,
    Bind(LocalId),
    Literal(Literal),
    /// `Type::Case` with no payload.
    Path(crate::Resolution),
    /// `Type::Case(a, b)`.
    TupleStruct {
        resolution: crate::Resolution,
        fields: Vec<PatId>,
    },
    /// `Type { field, other: pattern }`.
    ///
    /// Fields are named rather than positional, so the order they are written
    /// in carries no meaning and a pattern may leave one out. Which field each
    /// one is stands in the declaration, and only the checker and the backend
    /// know it -- the label is all this carries.
    Record {
        resolution: crate::Resolution,
        fields: Vec<(String, PatId)>,
    },
    Tuple(Vec<PatId>),
}

/// One lowered function body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Body {
    exprs: Vec<Expr>,
    pats: Vec<Pat>,
    locals: Vec<Local>,
    /// Source range of each expression, for diagnostics.
    expr_ranges: Vec<TextRange>,
    /// The same for patterns, so a diagnostic about one can point at it.
    ///
    /// Added because a tuple pattern against a value that is not a tuple was
    /// accepted in silence -- the bindings got `Unknown` and the program was
    /// refused later, by the code generator, against a line with nothing wrong
    /// with it. Saying so needs somewhere to say it.
    pat_ranges: Vec<TextRange>,
    /// The bindings somebody wrote as a bare name in a pattern -- `x` in
    /// `Option::Some(x)`, `Red` in `Red => ..` -- and not the ones lowering
    /// made: parameters, capabilities, a `for`'s state, or a record pattern's
    /// `{ name }` shorthand, which names a field rather than a case.
    ///
    /// **Without it a case name written bare was a silent catch-all.**
    /// `Red => "warm"` over a `Color` binds every color, so the checker has
    /// to ask each of these whether its name is one of its value's cases, and
    /// only these: a parameter called `Red` is not a pattern anybody misread.
    /// A set rather than a flag on [`Pat::Bind`], which every consumer of a
    /// binding would have had to spell out and none but the checker reads.
    pub written_binds: std::collections::HashSet<PatId>,
    /// The `if` expressions written directly as an element of `[..]`.
    ///
    /// `[if debug { trace }]` is the first thing anybody writes, because it is
    /// the Khora `if`, and it is a one-element list holding an `if` with no
    /// `else` -- a type error unless `trace` is `()`. The checker's message
    /// for that is right and says nothing about `if c => x`, which is what the
    /// reader was reaching for. Only a literal knows its elements, so this is
    /// recorded while lowering one, and the checker adds the spelling to that
    /// message for these and no others.
    pub element_ifs: std::collections::HashSet<ExprId>,
    pub params: Vec<PatId>,
    /// The capabilities this function requires, by the label the body calls
    /// them and the binding that holds them.
    ///
    /// `with { ledger: Ledger }` puts `ledger` in scope for the body — there
    /// is no `ask`. They are kept apart from `params` because they are not
    /// written at the call site: code generation appends them, per
    /// `docs/design/effect-runtime.md` §2.
    pub evidence: Vec<(String, PatId)>,
    /// The capabilities each `with` block supplies, by the block's id.
    ///
    /// A `with` block lowers to an ordinary block of `let`s — that is the whole
    /// of installation at runtime. But *which* labels it supplied is not
    /// recoverable from that, and the checker needs it: a requirement raised
    /// inside the block is discharged by it rather than by the signature. This
    /// is row subtraction, kept where it can still be read.
    pub installs: std::collections::HashMap<ExprId, Vec<String>>,
    /// The labels written at each call, filed under the call's *callee* (the
    /// checker has the callee in hand, as it does for `capabilities`): which
    /// argument position carries which label, and where it was written.
    ///
    /// Positions are in the lowered argument list, so a pipe's piped value
    /// already occupies its slot. Labels never reorder anything -- the
    /// checker compares each one with the parameter at its position -- so
    /// nothing after the checker needs to read this.
    pub labels: std::collections::HashMap<ExprId, Vec<(usize, String, TextRange)>>,
    /// How many locals existed when each lambda started.
    ///
    /// A local below the mark was declared outside the lambda, which is what
    /// "captured" means. The capture scan here uses it directly; the checker
    /// needs it too, because a capability used *implicitly* is captured on the
    /// same terms and only the checker knows which labels those are.
    pub lambda_marks: std::collections::HashMap<ExprId, usize>,
    /// Where each lambda's own expressions start in the arena: everything from
    /// here up to the lambda itself was lowered inside it, a constant's
    /// inlined initializer included. See [`Body::lambda_contents`].
    lambda_starts: std::collections::HashMap<ExprId, usize>,
    /// Which binding supplies each capability label at each call site.
    ///
    /// Recorded here because it can only be answered *while* lowering, when
    /// the scope stack is live. Resolving it later by name is wrong the moment
    /// two `with` blocks in one function bind the same label: they are sibling
    /// scopes, and the last declaration is not the one in scope at the first
    /// call.
    pub capabilities: std::collections::HashMap<ExprId, Vec<(String, LocalId)>>,
    /// Bindings installed by *type* rather than by label: `with MyDatabase`.
    ///
    /// The name they are bound under is the path that was written, which no
    /// callee asks for by name -- so a lookup in [`Body::capability_at`] will
    /// never find one, and that is deliberate. What satisfies a requirement
    /// from one of these is its **type**, which HIR does not have.
    ///
    /// So this records only *which* locals are open to that matching, and the
    /// checker does the matching. `docs/design/capability-installation.md`.
    pub by_type: Vec<LocalId>,
    pub root: Option<ExprId>,
    pub errors: Vec<HirError>,
    /// The lower-case names this body could not resolve, each with the index
    /// of its "cannot find" in [`Body::errors`] and whether the body is an
    /// entry point's.
    ///
    /// Kept so that [`bodies`] can tell a missing `with` from a typo once it
    /// knows the program's capability labels, which it reads only when one of
    /// these exists.
    unresolved: Vec<(crate::Mention, usize, crate::Site)>,
    /// The operations read through each capability a lambda named and could
    /// not resolve (`evidence`), for the checker to say which effect has them.
    receivers: std::collections::HashMap<PatId, crate::Receiver>,
    /// The names an `import` may bring in, each with the index of its error in
    /// [`Body::errors`]. Kept for [`Body::unresolved`]'s reason, and read by
    /// [`name_the_imports`].
    importable: Vec<(String, usize, Meant)>,
    /// For a capability a lambda named and could not resolve (`evidence`),
    /// the name in reach it is probably a misspelling of.
    ///
    /// Lowering defers that name's error to the checker, which has no scope
    /// to search; without this, `fn x => log + x` beside a local `logs` lost
    /// the "did you mean `logs`?" an unresolved name gets anywhere else.
    near_names: std::collections::HashMap<PatId, String>,
    /// The same for a constant's name. Apart from the locals because a
    /// capability the program knows by the name written comes before it.
    near_constants: std::collections::HashMap<PatId, String>,
    /// For a capability a lambda named and could not resolve (`evidence`),
    /// the `with` binding being made when it was named, if that `with` binds
    /// the label later. See [`Body::bound_later`].
    bound_later: std::collections::HashMap<PatId, String>,
    /// The callees of calls lowered from a constant's initializer, at a
    /// mention of it. See [`Body::in_constant`].
    in_constant: std::collections::HashMap<ExprId, ConstantPart>,
    /// Where this body names a constant of its own file, and which.
    ///
    /// **Kept because the mention leaves nothing else.** It is lowered into
    /// the constant's initializer, whose expressions point at the
    /// declaration, so an editor asked about `limit` in `limit * 2` found no
    /// expression there and renamed the use without the declaration.
    pub constants_named: Vec<(TextRange, String)>,
}

/// Where in an expanded constant an expression sits.
///
/// A constant is lowered into each body that mentions it, but outside every
/// `with` and capability that body has: what its value needs, nothing at
/// the mention may supply. A lambda written in it is different, because a
/// lambda's needs are part of its type and are met where it is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstantPart {
    /// Evaluated to make the constant's value.
    Value,
    /// Inside a lambda the constant's value holds; run when that is called.
    Lambda,
}

impl Body {
    /// Points every range in this body at `at`.
    ///
    /// For a body the compiler wrote rather than read. See the note in
    /// [`bodies`]: the ranges it was lowered with belong to a generated string
    /// and mean nothing in the file the reader has open.
    fn blame(&mut self, at: TextRange) {
        self.expr_ranges.iter_mut().for_each(|range| *range = at);
        self.pat_ranges.iter_mut().for_each(|range| *range = at);
        self.locals.iter_mut().for_each(|local| local.range = at);
        self.errors.iter_mut().for_each(|error| error.range = at);
    }

    pub fn expr(&self, id: ExprId) -> &Expr {
        &self.exprs[id.index()]
    }

    pub fn pat(&self, id: PatId) -> &Pat {
        &self.pats[id.index()]
    }

    /// The binding that supplies `label` at the call site `at`.
    ///
    /// Recorded during lowering rather than searched for here: two `with`
    /// blocks in one function are sibling scopes binding the same label, and
    /// nothing about the finished arena says which was in scope where.
    pub fn capability_at(&self, at: ExprId, label: &str) -> Option<LocalId> {
        self.capabilities
            .get(&at)?
            .iter()
            .rev()
            .find(|(l, _)| l == label)
            .map(|(_, local)| *local)
    }

    /// The bindings in scope at `at` that were installed by type, innermost
    /// first.
    ///
    /// Innermost first because that is the order the checker should try them
    /// in: an inner `with` shadows an outer one, the same as every other
    /// binding.
    pub fn by_type_at(&self, at: ExprId) -> Vec<LocalId> {
        let Some(visible) = self.capabilities.get(&at) else { return Vec::new() };
        visible
            .iter()
            .rev()
            .filter(|(_, local)| self.by_type.contains(local))
            .map(|(_, local)| *local)
            .collect()
    }

    pub fn local(&self, id: LocalId) -> &Local {
        &self.locals[id.index()]
    }

    pub fn range(&self, id: ExprId) -> TextRange {
        self.expr_ranges[id.index()]
    }

    /// Where a pattern was written.
    pub fn pat_range(&self, id: PatId) -> TextRange {
        self.pat_ranges[id.index()]
    }

    /// The name in reach that an invented capability binding is probably a
    /// misspelling of; see the `near_names` field.
    pub fn near_name(&self, id: PatId) -> Option<&str> {
        self.near_names.get(&id).map(String::as_str)
    }

    /// The constant an invented capability binding is probably a misspelling
    /// of; see the `near_constants` field.
    pub fn near_constant(&self, id: PatId) -> Option<&str> {
        self.near_constants.get(&id).map(String::as_str)
    }

    /// What an invented capability binding was asked to do, `None` when it was
    /// only named.
    pub fn receiver(&self, id: PatId) -> Option<&crate::Receiver> {
        self.receivers.get(&id)
    }

    /// The names this body could not resolve outside a lambda, for a message
    /// about one inside to show the whole row.
    pub fn mentions(&self) -> impl Iterator<Item = &crate::Mention> {
        self.unresolved.iter().map(|(mention, _, _)| mention)
    }

    /// For an invented capability binding, the `with` binding whose value
    /// named it, when that `with` binds the name after it.
    ///
    /// Lowering defers a lambda's unresolved name to the checker, which
    /// cannot see the `with` the lambda was written in; without this, the
    /// order the advice should be about is the one thing missing from it.
    pub fn bound_later(&self, id: PatId) -> Option<&str> {
        self.bound_later.get(&id).map(String::as_str)
    }

    /// For the callee of a call that an expanded constant's initializer
    /// makes, which part of the constant the call is in; `None` for a call
    /// that is the body's own.
    ///
    /// **What this prevents: a constant that `check` passes and `build`
    /// refuses.** Lowering expands a constant with the body's capability
    /// bindings put away, so code generation finds none for a call in it;
    /// the checker, which tracks a `with` by its labels, counted the
    /// enclosing one, and passed `with { t: tk } { MADE }` for a
    /// `const MADE = make();` that needs `t`.
    pub fn in_constant(&self, id: ExprId) -> Option<ConstantPart> {
        self.in_constant.get(&id).copied()
    }

    pub fn exprs(&self) -> impl Iterator<Item = (ExprId, &Expr)> {
        self.exprs.iter().enumerate().map(|(i, e)| (ExprId(i as u32), e))
    }

    /// Every pattern in the body, in arena order.
    pub fn pats(&self) -> impl Iterator<Item = (PatId, &Pat)> {
        self.pats.iter().enumerate().map(|(i, p)| (PatId(i as u32), p))
    }

    /// Every expression lowered inside `lambda`, nested lambdas and inlined
    /// constants included; nothing for an id that is not a lambda.
    ///
    /// By arena position rather than by source range, because an inlined
    /// constant's expressions point at the constant's declaration, outside
    /// the closure that named it.
    pub fn lambda_contents(&self, lambda: ExprId) -> impl Iterator<Item = (ExprId, &Expr)> {
        let start = self.lambda_starts.get(&lambda).copied().unwrap_or(lambda.index());
        (start..lambda.index()).map(|i| (ExprId(i as u32), &self.exprs[i]))
    }

    pub fn locals(&self) -> impl Iterator<Item = (LocalId, &Local)> {
        self.locals.iter().enumerate().map(|(i, l)| (LocalId(i as u32), l))
    }

    pub fn expr_count(&self) -> usize {
        self.exprs.len()
    }

    /// The body `fn (a, b, ..) => callee(a, b, ..)` would have, with `arity`
    /// parameters, every range set to `at`.
    ///
    /// **What this prevents: a function with no Khora body taken as a value
    /// becoming invalid IR.** `List::map(xs, String::byte_length)` named a
    /// function that only exists as something code generation does at a call
    /// site, so the adapter a function value is made of forwarded to a
    /// symbol nothing defined, and LLVM refused the module as a compiler bug.
    /// Code generation compiles this body as a named function instead, so the
    /// intrinsic is lowered at a call site like any other, and the adapter
    /// forwards to that.
    ///
    /// `fallible` wraps the call in `!`, as the lambda would have to be.
    ///
    /// Built here rather than written as source and parsed, because a
    /// `Resolution` is already the answer and there is no spelling of it that
    /// is certain to resolve back to the same declaration from every module.
    pub fn forwarding(callee: crate::Resolution, arity: usize, fallible: bool, at: TextRange) -> Body {
        let mut body = Body::default();
        let mut args = Vec::with_capacity(arity);
        for index in 0..arity {
            body.locals.push(Local { name: format!("argument {index}"), is_mut: false, range: at });
            let local = LocalId((body.locals.len() - 1) as u32);
            body.pats.push(Pat::Bind(local));
            body.pat_ranges.push(at);
            body.params.push(PatId((body.pats.len() - 1) as u32));
            args.push(body.push(Expr::Local(local), at));
        }
        let callee = body.push(Expr::Path(callee), at);
        let mut call = body.push(Expr::Call { callee, args }, at);
        if fallible {
            call = body.push(Expr::Try(call), at);
        }
        // A block, as every written body is: the reference-counting plan
        // releases what a function owns where its outermost block ends.
        body.root = Some(body.push(Expr::Block { stmts: Vec::new(), tail: Some(call) }, at));
        body
    }

    fn push(&mut self, expr: Expr, at: TextRange) -> ExprId {
        self.exprs.push(expr);
        self.expr_ranges.push(at);
        ExprId((self.exprs.len() - 1) as u32)
    }
}

/// Lowers every function body in a file.
///
/// Keyed by file rather than by function so that the query reads one file and
/// no other, the same property `item_map` has.
#[salsa::tracked(returns(ref))]
pub fn bodies(db: &dyn Db, file: SourceFile) -> Vec<(String, Body)> {
    let parse = khora_db::parse(db, file);
    let map = item_map(db, file);
    let scope = crate::file_scope(db, file);

    // `with Mock { .. }` is `with { <Mock's bindings> } { .. }`, so the
    // bindings have to be reachable from inside a body. Collected once here
    // rather than searched for at each mention.
    let contexts: Vec<(String, ast::ContextDecl)> = parse
        .source_file()
        .decls()
        .filter_map(|d| match d {
            ast::Decl::Context(c) => Some((c.name()?.ident()?, c)),
            _ => None,
        })
        .collect();

    // A `const` is a named expression, lowered wherever it is mentioned.
    // Rust's `const` rather than its `static`, and
    // for the same reasons — there is no initialization order to get wrong, no
    // global to release at exit, and no shared state for two fibers to reach.
    //
    // Collected once here rather than searched for at each mention, exactly as
    // the contexts above are.
    let constants = file_constants(parse);

    // Every `row` this file can name, gathered once. `with Deps` needs its
    // labels at lowering time, before any type is known.
    let rows = row_labels(db, file);

    let mut out: Vec<(String, Body)> = parse
        .source_file()
        .decls()
        .flat_map(|decl| match decl {
            ast::Decl::Fn(f) => {
                let lowered = (|| {
                    let name = f.name()?.ident()?;
                    let body = f.body()?;
                    let site = crate::site_of(db, file, &name);
                    let lowered = lower_function(map, scope, &contexts, &constants, &rows, &f, &body, site);
                    Some((name, lowered))
                })();
                lowered.into_iter().collect::<Vec<_>>()
            }
            // A trait's functions are lowered too: one with a body is a default
            // implementation, and it has to be checked like any other.
            ast::Decl::Trait(t) => {
                let owner = t.name().and_then(|n| n.ident()).unwrap_or_default();
                methods(map, scope, &contexts, &constants, &rows, &owner, t.functions())
            }
            ast::Decl::Impl(i) => methods(map, scope, &contexts, &constants, &rows, &impl_key(&i), i.functions()),
            _ => Vec::new(),
        })
        .collect();

    // The impls a `derive` clause expanded to. Lowered here, with this file's
    // items and scope, so that a derived body resolves `Ordering::Less` and
    // `self.x.eq(..)` through exactly the same machinery a written one does —
    // which is the point of expanding to source in the first place.
    //
    // Every range in them is then rewritten to the `derive` that asked for
    // them. The offsets a generated body carries are offsets into a string
    // that is not this file, so a diagnostic holding one would underline an
    // arbitrary span of the source, or a span past its end. The `derive` is
    // both a safe place to point and the right one: it is the line whose
    // author has something to change.
    for (imp, from) in crate::derive::derived(db, file).declarations() {
        for (key, mut body) in
            methods(map, scope, &contexts, &constants, &rows, &impl_key(&imp), imp.functions())
        {
            body.blame(from.at);
            out.push((key, body));
        }
    }

    // A test's body is a function body like any other: it is checked, it is
    // reference counted, and `khora test` compiles it. Numbered by position
    // rather than by name, because nothing stops two tests sharing a name.
    for (index, decl) in parse.source_file().decls().enumerate() {
        // A bench's body is lowered identically. What it is *for* differs --
        // one is checked once, the other timed many times -- and nothing about
        // that is visible until the runner has it.
        let body = match &decl {
            ast::Decl::Test(t) => t.body(),
            ast::Decl::Bench(b) => b.body(),
            _ => continue,
        };
        let Some(block) = body else { continue };
        out.push((crate::test_key(index), lower_test(map, scope, &contexts, &constants, &block)));
    }

    // A lower-case name nothing resolved may be a capability this function
    // never asked for. Decided here, once the whole file is lowered, because
    // it reads other files, and only for the names that need it.
    for (name, body) in &mut out {
        // First, so that a capability's message is the one that stands.
        name_the_imports(db, file, body);
        name_the_effects(db, file, name, body);
    }
    out
}

/// Says what a body should have asked for, in the errors about names that were
/// not found and that are a capability's.
fn name_the_effects(db: &dyn Db, file: SourceFile, name: &str, body: &mut Body) {
    if body.unresolved.is_empty() {
        return;
    }
    let mentions: Vec<crate::Mention> = body.mentions().cloned().collect();
    let mut told_already: Vec<usize> = Vec::new();
    for (said, (mention, at, site)) in crate::unasked(db, file, name, &mentions).into_iter().zip(&body.unresolved) {
        let message = match said {
            crate::Said::Message(message) => Some(message),
            crate::Said::Already => {
                told_already.push(*at);
                None
            }
            crate::Said::Nothing if mention.near_local => None,
            crate::Said::Nothing => crate::missing_capability(db, file, &mention.label, *site).or_else(|| {
                let alone = mention.receiver.is_none();
                alone.then(|| crate::bare_operation(db, file, name, &mention.label)).flatten()
            }),
        };
        if let Some(message) = message {
            body.errors[*at].message = message;
        }
    }
    // Nothing reads the indices again: `importable` is spent.
    let mut index = 0;
    body.errors.retain(|_| {
        index += 1;
        !told_already.contains(&(index - 1))
    });
}

/// Says which module to import a name from, in the errors about names that
/// were not found and that some module exports.
fn name_the_imports(db: &dyn Db, file: SourceFile, body: &mut Body) {
    for (name, at, meant) in std::mem::take(&mut body.importable) {
        let position = match meant {
            Meant::Name { .. } => crate::Position::Value,
            Meant::Owner | Meant::Constructor => crate::Position::Type,
        };
        let Some(from) = crate::import_from(db, file, &name, position) else { continue };
        let message = &mut body.errors[at].message;
        *message = match meant {
            // **"Did you mean" stays only for a local.** A name spelled
            // exactly as a module exports it is not a misspelling of some
            // other function in reach, but `print` beside a local `prints`
            // may be either.
            Meant::Name { near_local: Some(near) } => format!(
                "cannot find `{name}` in this scope; import it from {from}, or did you mean \
                 `{near}`?"
            ),
            Meant::Name { near_local: None } => {
                format!("cannot find `{name}` in this scope; import it from {from}")
            }
            Meant::Owner => format!("{message}; import `{name}` from {from}"),
            Meant::Constructor => {
                let head = message.strip_suffix(ADD_AN_IMPORT).unwrap_or(message);
                format!("{head}; import it from {from}")
            }
        };
    }
}

/// Where a name that an `import` may bring in was written, which decides how
/// the error about it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Meant {
    /// By itself, `print`, with the local it is a letter or two from.
    Name { near_local: Option<String> },
    /// At the head of a path in an expression, `List::empty`.
    Owner,
    /// At the head of a constructor in a pattern, `Option::Some(v)`.
    Constructor,
}

/// How a message about a type that is not in scope ends when nothing here
/// knows which module has it.
const ADD_AN_IMPORT: &str = " \u{2014} add it to an `import`";

/// Every body in `file` that code generation compiles under a name of its
/// own: its functions, methods, tests and benches, and each constant another
/// module may use ([`crate::is_importable_const`]).
///
/// **[`bodies`] is the functions alone**, which is what an editor and the
/// lints ask about. Anything deciding what a build does wants this one: with
/// [`bodies`], a constant reached from another module has a call to it and
/// nothing behind the call.
pub fn emitted_bodies(db: &dyn Db, file: SourceFile) -> impl Iterator<Item = &(String, Body)> {
    let exported = |(_, body): &&(String, Body)| {
        let root = body.root.map(|root| body.expr(root));
        // The tail is what `const_bodies` gives an importable one.
        matches!(root, Some(Expr::Block { tail: Some(_), .. }))
    };
    bodies(db, file).iter().chain(const_bodies(db, file).iter().filter(exported))
}

/// The one of [`emitted_bodies`] compiled under `name`.
pub fn emitted_body<'a>(db: &'a dyn Db, file: SourceFile, name: &str) -> Option<&'a Body> {
    emitted_bodies(db, file).find(|(n, _)| n == name).map(|(_, body)| body)
}

/// The `const` declarations of a file, by name, in declaration order.
fn file_constants(parse: &khora_syntax::Parse) -> Vec<(String, ast::ConstDecl)> {
    parse
        .source_file()
        .decls()
        .filter_map(|d| match d {
            ast::Decl::Const(c) => match c.pat()? {
                ast::Pat::Ident(p) => Some((p.name()?.ident()?, c)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Every `const` initializer in a file, lowered once each, at module level.
///
/// **What this prevents: a constant nobody names going unchecked.** A
/// constant is inlined at each mention, so its initializer was lowered only
/// where it was named, and `const A = UNDEFINED_NAME;` that nothing mentioned
/// passed `khora check`. These bodies are checked whether or not anything
/// names the constant.
///
/// **Once, not once per mention, and that depends on the mention saying the
/// same thing.** A mention lowers and checks the same initializer with
/// nothing of its function visible ([`Ctx::enter_module_level`]), so what it
/// finds wrong with the initializer is the same message at the same span, and
/// `khora_types::diagnostics` keeps one of each. A mention can still find
/// something the declaration cannot -- `const N = 300;` named where a `U8` is
/// wanted -- and that is reported where it is named.
///
/// Each body is `{ let _: <annotation> = <initializer>; }`, so the
/// annotation, when there is one, is checked against the initializer the way
/// a `let`'s is. Within the file, nothing past the checker reads these: code
/// generation compiles each mention.
///
/// **One another module may use ends in the value it made**, `{ let LIMIT:
/// Int = 7; LIMIT }`, and is compiled as a function of no arguments that a
/// mention in the other module calls ([`Ctx::lower_segments`]). It is not
/// inlined there, because its initializer's names mean what they mean here:
/// a private function, or an import the other file does not have.
///
/// **What it costs:** one lowering and one inference per constant per file,
/// on top of one per mention. Not cached separately from the file's syntax.
#[salsa::tracked(returns(ref))]
pub fn const_bodies(db: &dyn Db, file: SourceFile) -> Vec<(String, Body)> {
    let parse = khora_db::parse(db, file);
    let map = item_map(db, file);
    let scope = crate::file_scope(db, file);
    let contexts: Vec<(String, ast::ContextDecl)> = parse
        .source_file()
        .decls()
        .filter_map(|d| match d {
            ast::Decl::Context(c) => Some((c.name()?.ident()?, c)),
            _ => None,
        })
        .collect();
    let constants = file_constants(parse);

    constants
        .iter()
        .filter_map(|(name, decl)| {
            // The parser has said what is wrong with a constant that has no
            // value, at the place it is missing.
            let initializer = decl.initializer()?;
            let mut ctx = Ctx {
                range_shift: 0,
                body: Body::default(),
                scopes: vec![Vec::new()],
                map,
                scope,
                contexts: &contexts,
                constants: &constants,
                // On the stack from the start, which is what marks everything
                // below as an initializer and how a cycle through this
                // constant is found.
                expanding: vec![name.clone()],
                generics: Vec::new(),
                loop_depth: LoopDepth::default(),
                in_scope: Vec::new(),
                lambdas: Vec::new(),
                lambda_names: Vec::new(),
                lambda_evidence: Vec::new(),
                binding: Vec::new(),
                site: crate::Site::Function,
            };
            let init = ctx.lower_expr(&initializer);
            let range = decl.syntax().text_range();
            let (pat, tail) = if crate::is_importable_const(decl) {
                let made = ctx.declare(name.clone(), false, range);
                (ctx.add_pat(Pat::Bind(made), range), Some(ctx.add_expr(Expr::Local(made), range)))
            } else {
                (ctx.add_pat(Pat::Wildcard, range), None)
            };
            let ty = decl.ty().as_ref().map(TypeRef::of_syntax);
            let stmts = vec![Stmt::Let { pat, ty, init: Some(init) }];
            ctx.body.root = Some(ctx.add_expr(Expr::Block { stmts, tail }, range));
            name_the_imports(db, file, &mut ctx.body);
            Some((name.clone(), ctx.body))
        })
        .collect()
}

/// Lowers a test's block. It takes no parameters and returns nothing; what it
/// can do is fail, which is what `assert` is for.
fn lower_test(
    map: &crate::ItemMap,
    scope: &crate::FileScope,
    contexts: &[(String, ast::ContextDecl)],
    constants: &[(String, ast::ConstDecl)],
    block: &ast::Block,
) -> Body {
    let mut ctx = Ctx {
        range_shift: 0,
        body: Body::default(),
        scopes: vec![Vec::new()],
        map,
        scope,
        contexts,
        constants,
        expanding: Vec::new(),
        generics: vec!["Self".to_string()],
        loop_depth: LoopDepth::Loops(0),
        in_scope: Vec::new(),
        lambdas: Vec::new(),
        lambda_names: Vec::new(),
        lambda_evidence: Vec::new(),
        binding: Vec::new(),
        site: crate::Site::EntryPoint,
    };
    let root = ctx.lower_expr(&ast::Expr::Block(block.clone()));
    ctx.body.root = Some(root);
    ctx.body
}

/// A record literal's fields, or none when the literal is missing.
fn fields_of(row: Option<&ast::RecordExpr>) -> Vec<ast::RecordExprField> {
    row.map(|r| r.fields().collect()).unwrap_or_default()
}

/// The name an impl's bodies are recorded under.
///
/// `Eq#Int`, not the trait alone: one type may implement several traits and one
/// trait many types, so neither half identifies a body on its own. `#` cannot
/// occur in a Khora identifier, so this can never collide with a name a program
/// chose.
pub fn impl_key(decl: &ast::ImplDecl) -> String {
    let trait_name = decl.trait_().as_ref().and_then(trait_key).unwrap_or_default();
    let self_name = decl.self_type().as_ref().and_then(type_head).unwrap_or_default();
    // An inherent impl has an empty trait half, so its methods key as `#User`.
    // Still unambiguous, and still impossible to collide with a Khora name.
    format!("{trait_name}#{self_name}")
}

/// The half of an impl's key that names the trait, arguments included.
///
/// `Convert<String>`, not `Convert`: `impl Convert<String> for Int` and
/// `impl Convert<Bool> for Int` are two impls, and keying both as `Convert#Int`
/// recorded two bodies under one name and ran whichever was lowered first.
///
/// A trait with no arguments keys as its bare name, so every existing key is
/// what it always was. The arguments are taken from the source text with
/// whitespace removed rather than from a type, because `khora-types` builds the
/// same key from the same syntax and the two halves have to agree exactly.
pub fn trait_key(ty: &ast::Type) -> Option<String> {
    let ast::Type::Path(path) = ty else { return None };
    let head = path.path()?.text_path();
    let Some(args) = path.type_args() else { return Some(head) };
    let written: String =
        args.syntax().text().to_string().chars().filter(|c| !c.is_whitespace()).collect();
    Some(format!("{head}{written}"))
}

/// The head constructor of a written type: `Option` for `Option<Int>`.
///
/// Instance resolution is nominal, so this is what selects an impl. See
/// `docs/design/typeclasses.md`.
pub fn type_head(ty: &ast::Type) -> Option<String> {
    match ty {
        ast::Type::Path(p) => p.path().map(|p| p.text_path()),
        _ => None,
    }
}

/// Lowers the functions of one trait or impl, keyed `owner::method`.
fn methods(
    map: &crate::ItemMap,
    scope: &crate::FileScope,
    contexts: &[(String, ast::ContextDecl)],
    constants: &[(String, ast::ConstDecl)],
    rows: &[(String, Vec<String>)],
    owner: &str,
    functions: impl Iterator<Item = ast::FnDecl>,
) -> Vec<(String, Body)> {
    functions
        .filter_map(|f| {
            let name = f.name()?.ident()?;
            let body = f.body()?;
            Some((
                format!("{owner}::{name}"),
                lower_function(map, scope, contexts, constants, rows, &f, &body, crate::Site::Function),
            ))
        })
        .collect()
}

/// Lowers one function body. `site` is [`crate::site_of`] it.
#[allow(clippy::too_many_arguments)]
fn lower_function(
    map: &crate::ItemMap,
    scope: &crate::FileScope,
    contexts: &[(String, ast::ContextDecl)],
    constants: &[(String, ast::ConstDecl)],
    rows: &[(String, Vec<String>)],
    decl: &ast::FnDecl,
    block: &ast::Block,
    site: crate::Site,
) -> Body {
    let mut generics: Vec<String> = vec!["Self".to_string()];
    if let Some(params) = decl.type_params() {
        generics.extend(params.params().filter_map(|p| p.name().and_then(|n| n.ident())));
    }

    let mut ctx = Ctx {
        range_shift: 0,
        body: Body::default(),
        scopes: vec![Vec::new()],
        map,
        scope,
        contexts,
        constants,
        expanding: Vec::new(),
        generics,
        loop_depth: LoopDepth::Loops(0),
        in_scope: Vec::new(),
        lambdas: Vec::new(),
        lambda_names: Vec::new(),
        lambda_evidence: Vec::new(),
        binding: Vec::new(),
        site,
    };

    if let Some(params) = decl.params() {
        for param in params.params() {
            let range = param.syntax().text_range();
            let pat = match param.name().and_then(|n| n.ident()) {
                Some(name) => {
                    let local = ctx.declare(name, false, range);
                    ctx.add_pat(Pat::Bind(local), range)
                }
                None => ctx.add_pat(Pat::Wildcard, range),
            };
            ctx.body.params.push(pat);
        }
    }

    // `with { ledger: Ledger }` puts `ledger` in scope for the body, sorted by
    // label so the order matches the row and, through it, the order code
    // generation appends the arguments in.
    let mut labels: Vec<String> = decl
        .with_clause()
        .and_then(|c| c.row())
        .map(|row| capability_labels(&row, rows))
        .unwrap_or_default();
    labels.sort();
    labels.dedup();
    for label in labels {
        let local = ctx.declare(label.clone(), false, decl.syntax().text_range());
        let pat = ctx.add_pat(Pat::Bind(local), decl.syntax().text_range());
        ctx.in_scope.push((label.clone(), local));
        ctx.body.evidence.push((label, pat));
    }

    let root = ctx.lower_block(block);
    ctx.body.root = Some(root);
    ctx.body
}

/// The labels a capability row names, wherever they are written.
///
/// With a tail they nest inside it rather than beside it, so both places have
/// to be read — the same trap `khora-types` hit.
///
/// **A `row` declaration is looked up rather than read.** `with Deps` puts
/// `Deps`'s labels in scope, and only the labels: a body needs the names, and
/// what type each one has is the checker's business.
fn capability_labels(row: &ast::Type, rows: &[(String, Vec<String>)]) -> Vec<String> {
    match row {
        ast::Type::Record(r) => {
            let nested: Vec<ast::Field> =
                r.row_tail().map(|t| t.fields().collect()).unwrap_or_default();
            // `{ Deps | users: Users }`: what `Deps` lists, beside the rest.
            let merged: Vec<ast::Type> = r.row_tail().map(|t| t.types().collect()).unwrap_or_default();
            r.fields()
                .chain(nested)
                .filter_map(|f| f.name().and_then(|n| n.ident()))
                .chain(merged.iter().flat_map(|row| capability_labels(row, rows)))
                .collect()
        }
        ast::Type::Path(p) if p.row_var().is_none() => {
            let Some(name) = p.path().map(|path| path.text_path()) else { return Vec::new() };
            rows.iter().find(|(n, _)| *n == name).map(|(_, l)| l.clone()).unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// Every `row` this file can name, with the labels it puts in scope.
///
/// Its own declarations and the ones it imported. An imported row is read out
/// of the declaring file, which `source_root` makes reachable — the same route
/// `khora-types` takes for the field *types*.
fn row_labels(db: &dyn Db, file: SourceFile) -> Vec<(String, Vec<String>)> {
    fn take(
        db: &dyn Db,
        source: SourceFile,
        declared: &str,
        local: &str,
        out: &mut Vec<(String, Vec<String>)>,
    ) {
        for decl in khora_db::parse(db, source).source_file().decls() {
            let ast::Decl::Row(r) = decl else { continue };
            if r.name().and_then(|n| n.ident()).as_deref() != Some(declared) {
                continue;
            }
            let Some(body) = r.definition() else { continue };
            // Those after a `|` too. The row merged in there is refused, and
            // what the reader wrote out beside it is not a second mistake.
            let after: Vec<ast::Field> = body.row_tail().map(|t| t.fields().collect()).unwrap_or_default();
            let labels =
                body.fields().chain(after).filter_map(|f| f.name().and_then(|n| n.ident())).collect();
            out.push((local.to_string(), labels));
        }
    }

    let mut out = Vec::new();
    for item in &item_map(db, file).items {
        if item.kind == crate::ItemKind::Row {
            take(db, file, &item.name, &item.name, &mut out);
        }
    }
    let Some(root) = khora_db::source_root(db) else { return out };
    let graph = crate::module_graph(db, root);
    for origin in &crate::file_scope(db, file).origins {
        if origin.kind != crate::ItemKind::Row {
            continue;
        }
        let Some(source) = graph.file(&origin.module) else { continue };
        take(db, source, &origin.name, &origin.local, &mut out);
    }
    out
}

struct Ctx<'a> {
    body: Body,
    /// A stack of lexical scopes; each holds the names it introduced.
    scopes: Vec<Vec<(String, LocalId)>>,
    map: &'a crate::ItemMap,
    /// Names this file imported. Consulted after the file's own items, so a
    /// local declaration shadows an import rather than colliding with it.
    scope: &'a crate::FileScope,
    /// The `context` declarations of this file, by name. `with Mock { .. }`
    /// installs the bindings of the one it names.
    contexts: &'a [(String, ast::ContextDecl)],
    /// The `let` declarations of this file, by name. A mention of one is
    /// lowered into the initializer, so a module-level `let` is a constant
    /// rather than a global.
    constants: &'a [(String, ast::ConstDecl)],
    /// How far the tree being lowered sits from the start of the file.
    ///
    /// Zero for the file's own tree. An interpolated `${..}` is parsed as a
    /// little source file of its own, so its ranges start again at zero and
    /// have to be moved back to where the text actually is.
    range_shift: u32,
    /// The constants currently being expanded, innermost last.
    ///
    /// `let a = b; let b = a;` is a cycle, and inlining is what turns a cycle
    /// into a stack overflow rather than a diagnostic. Naming the loop is
    /// cheaper than discovering it.
    expanding: Vec<String>,
    /// The type parameters the enclosing function declared, plus `Self` inside
    /// a trait or impl. A path whose first segment is one of these names a
    /// trait function reached through that parameter.
    generics: Vec<String>,
    /// What a `break` or `continue` here would leave.
    loop_depth: LoopDepth,
    /// One entry per lambda currently being lowered, holding the number of
    /// locals that existed when it started. A local below the innermost mark
    /// belongs to an enclosing scope, which is exactly what "captured" means.
    lambdas: Vec<usize>,
    /// Capability bindings in scope, innermost last. A `with` clause seeds
    /// it and a `with` block extends it for its region.
    in_scope: Vec<(String, LocalId)>,
    /// The name each lambda being lowered was bound to, when it was written as
    /// the initializer of a `let`. Inside the innermost one, that name is the
    /// closure itself rather than a capture of it.
    lambda_names: Vec<Option<String>>,
    /// The capability labels each open lambda has named and could not resolve,
    /// one list per lambda on the stack. See `Expr::Lambda`'s `evidence`.
    lambda_evidence: Vec<Vec<(String, PatId)>>,
    /// The `with` bindings whose values are being lowered, innermost last:
    /// each binding's label, and the labels its `with` binds after it.
    ///
    /// A name lowering cannot resolve may be one of those later labels, and
    /// then the right advice is the order, not "nothing here provides it".
    /// See [`crate::bound_later`].
    binding: Vec<(String, Vec<String>)>,
    /// Whether this is an entry point's body, which installs a capability
    /// rather than asking for one.
    site: crate::Site,
}

/// What a body being lowered has open, put away while a constant's
/// initializer is lowered in the middle of it. See
/// [`Ctx::enter_module_level`]; every field here is one of [`Ctx`]'s.
struct ModuleLevel {
    scopes: Vec<Vec<(String, LocalId)>>,
    in_scope: Vec<(String, LocalId)>,
    generics: Vec<String>,
    loop_depth: LoopDepth,
    lambdas: Vec<usize>,
    lambda_names: Vec<Option<String>>,
    lambda_evidence: Vec<Vec<(String, PatId)>>,
    binding: Vec<(String, Vec<String>)>,
    range_shift: u32,
}

/// What a `break` or `continue` at the current point would leave.
///
/// **Not a count alone**, because inside a `for` element the answer is
/// neither "a loop" nor "nothing": the element expands to a loop, and a
/// `break` attached to it would end the literal early without the reader
/// seeing a loop to end. A count of zero there said "`break` outside a loop"
/// to somebody looking at a `for`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopDepth {
    /// This many loops somebody wrote enclose this point.
    Loops(u32),
    /// Directly inside a list element's `for`, which nobody wrote as a loop.
    InElement,
}

impl Default for LoopDepth {
    /// A function body, and a lambda's: no loop to leave.
    fn default() -> LoopDepth {
        LoopDepth::Loops(0)
    }
}

impl LoopDepth {
    /// The loops somebody wrote. Inside an element this is zero, because a
    /// loop written inside the element's value starts counting afresh.
    fn loops(self) -> u32 {
        match self {
            LoopDepth::Loops(n) => n,
            LoopDepth::InElement => 0,
        }
    }
}

/// Whether a `for` being lowered is one somebody wrote or a list element's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loop {
    Written,
    Element,
}

/// What a list element's pushes need: the accumulator and `List::Cons`.
struct Pushes {
    acc: LocalId,
    cons: crate::Resolution,
}

// One module per lowering responsibility. Rust lets an inherent impl be split
// across modules of one crate, so each opens `impl<'a> Ctx<'a>` again; the
// arena, the scope stack and the helpers that touch both stay here.
// Roadmap 9.6.4.
mod context;
mod desugar;
mod exprs;
mod lambda;
mod patterns;
mod schema;

impl<'a> Ctx<'a> {
    fn add_expr(&mut self, expr: Expr, range: TextRange) -> ExprId {
        self.body.exprs.push(expr);
        self.body.expr_ranges.push(self.shifted(range));
        ExprId((self.body.exprs.len() - 1) as u32)
    }

    /// Moves a range from the tree it was measured in to the file it belongs to.
    ///
    /// Zero everywhere except inside `${..}`, whose expression is parsed on its
    /// own — see [`Ctx::lower_interpolation`]. Without this a diagnostic about
    /// an interpolated expression points at the top of the file.
    fn shifted(&self, range: TextRange) -> TextRange {
        match self.range_shift {
            0 => range,
            shift => range + TextSize::from(shift),
        }
    }

    /// Adds a call, remembering which bindings could supply its capabilities.
    ///
    /// Which ones it actually needs is the callee's row, which is not known
    /// here; what is known, and only here, is what is in scope.
    fn add_call(&mut self, expr: Expr, range: TextRange) -> ExprId {
        let callee = match &expr {
            Expr::Call { callee, .. } => Some(*callee),
            _ => None,
        };
        let id = self.add_expr(expr, range);
        // A call made by a constant's initializer, filed under its callee as
        // the checker's demands are. Only the callee: the call of a body
        // that calls a constant (`F()`) has the constant's root as its
        // callee, and that call is the body's. `lambdas` is put away while a
        // constant is expanded, so anything on it now was opened inside the
        // constant's own initializer.
        if let (Some(callee), false) = (callee, self.expanding.is_empty()) {
            let part = if self.lambdas.is_empty() { ConstantPart::Value } else { ConstantPart::Lambda };
            self.body.in_constant.insert(callee, part);
        }
        if !self.in_scope.is_empty() {
            // Innermost last, so a later duplicate label shadows an earlier one.
            let mut visible: Vec<(String, LocalId)> = Vec::new();
            for (label, local) in &self.in_scope {
                visible.retain(|(l, _)| l != label);
                visible.push((label.clone(), *local));
            }
            // Filed under the call *and* its callee, because the two halves of
            // the compiler reach for different ones: code generation has the
            // call, and the checker records a demand against the callee, which
            // is what carries the signature. Errata 28 is the same pair
            // disagreeing about which key to use; one entry under each is
            // cheaper than remembering.
            if let Some(callee) = callee {
                self.body.capabilities.insert(callee, visible.clone());
            }
            self.body.capabilities.insert(id, visible);
        }
        id
    }

    fn add_pat(&mut self, pat: Pat, range: TextRange) -> PatId {
        self.body.pats.push(pat);
        self.body.pat_ranges.push(self.shifted(range));
        PatId((self.body.pats.len() - 1) as u32)
    }

    fn declare(&mut self, name: String, is_mut: bool, range: TextRange) -> LocalId {
        let range = self.shifted(range);
        self.body.locals.push(Local { name: name.clone(), is_mut, range });
        let id = LocalId((self.body.locals.len() - 1) as u32);
        self.scopes.last_mut().expect("a scope is always open").push((name, id));
        id
    }

    /// Innermost binding wins, which is what shadowing means.
    fn lookup(&self, name: &str) -> Option<LocalId> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.iter().rev().find(|(n, _)| n == name).map(|(_, id)| *id))
    }

    /// The module that *declares* `type_name`, not the one mentioning it.
    ///
    /// A constructor resolution carries a module, and it used to carry this
    /// file's — so `List::Nil` written in `std::ai` claimed `List` was declared
    /// in `std::ai`. Nothing read it closely enough to mind until a type became
    /// an identity rather than a name, at which point every imported
    /// constructor resolved to a type that did not exist. Errata 46.
    ///
    /// A declaration here wins over an import, which is what shadowing means.
    fn home_of_type(&self, type_name: &str) -> crate::ModulePath {
        let here = || self.map.module.clone().unwrap_or_else(|| crate::ModulePath::new(vec![]));
        if self.map.item(type_name).is_some() {
            return here();
        }
        self.scope
            .origins
            .iter()
            .find(|o| o.local == type_name)
            .map(|o| o.module.clone())
            .unwrap_or_else(here)
    }

    /// The name in reach that `wanted` was probably a misspelling of.
    ///
    /// Everything a bare mention could have resolved to, in the order a
    /// resolution would have tried them: the locals in scope, then this file's
    /// own declarations and its module-level constants, then what it imported.
    /// A name that is genuinely unreachable gets no suggestion rather than the
    /// nearest thing in the whole program, which would send a reader after an
    /// import they do not want.
    fn nearest_name(&self, wanted: &str) -> Option<String> {
        let locals = self.scopes.iter().flatten().map(|(name, _)| name.as_str());
        let items = self.map.items.iter().map(|item| item.name.as_str());
        let constants = self.constants.iter().map(|(name, _)| name.as_str());
        let imported = self.scope.names.iter().map(|(name, _)| name.as_str());
        let variants = self.scope.variants.iter().map(|(_, v)| v.name.as_str());
        // **A local over anything as close**: it is nearer, and a tie is no
        // suggestion at all. `usres` is as far from the local `users` as from
        // the type `Users`, which is what a local is usually named after.
        crate::did_you_mean(
            wanted,
            locals.clone().chain(items).chain(constants).chain(imported).chain(variants),
        )
        .or_else(|| crate::did_you_mean(wanted, locals))
    }

    /// Whether `name` is a local or parameter in scope here: a value, so a
    /// near-miss of it is a typo of something the body really holds.
    fn is_local(&self, name: &str) -> bool {
        self.scopes.iter().flatten().any(|(local, _)| local == name)
    }

    fn error(&mut self, message: impl Into<String>, range: TextRange) {
        let range = self.shifted(range);
        self.body.errors.push(HirError { message: message.into(), range });
    }
}


/// One piece of an interpolated string, and where in the literal it began.
struct Piece {
    text: String,
    /// Bytes from the start of the literal's *body*, past the opening quote.
    at: u32,
}

enum Part {
    Text(Piece),
    Hole(Piece),
}

/// Whether a literal has a `${` that is not escaped.
///
/// Scanning for the escape matters: `"\\${x}"` is a literal dollar followed by
/// a brace, which is what somebody writing a shell snippet or a JSON template
/// into a Khora string means.
fn has_interpolation(text: &str) -> bool {
    let body = strip_quotes(text);
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'$' if bytes.get(i + 1) == Some(&b'{') => return true,
            _ => i += 1,
        }
    }
    false
}

/// A literal's body, whichever delimiter it used.
///
/// **One funnel, deliberately.** `has_interpolation`, the `${..}` splitter and
/// `unescape` all start here, so a backtick literal reaches every one of them
/// as an ordinary body and none of them had to learn a second spelling.
fn strip_quotes(text: &str) -> &str {
    if text.starts_with('`') {
        let inner = text.strip_prefix('`').unwrap_or(text);
        return inner.strip_suffix('`').unwrap_or(inner);
    }
    let inner = text.strip_prefix('"').unwrap_or(text);
    inner.strip_suffix('"').unwrap_or(inner)
}

/// A backtick literal's body, with the source's indentation taken off.
///
/// A multiline literal is written inside a function, indented to match the
/// code around it, and those spaces are not part of the string. Java's text
/// blocks, Swift and `indoc` all strip them; so does this.
///
/// **The common prefix, measured over the non-blank lines**, so relative
/// indentation inside the string survives — a nested `create table (` body
/// stays nested. A blank line contributes nothing to the measurement and comes
/// out empty rather than as leftover spaces.
///
/// A first line that is empty is dropped, so the delimiter can sit on its own
/// line where it reads best, and so can the closing one.
pub(crate) fn dedent(body: &str) -> String {
    let trimmed = trim_close(trim_open(body));
    let common = common_indent(trimmed);
    let out: Vec<String> =
        trimmed.split('\n').map(|l| strip_indent(l, common)).collect();
    out.join("\n")
}

/// A leading blank line removed, so an opening delimiter can sit on its own.
///
/// The newline after the backtick is punctuation, not content -- which is what
/// lets the literal be written where it reads best.
pub(crate) fn trim_open(text: &str) -> &str {
    match text.find('\n') {
        Some(at) if text[..at].trim().is_empty() => &text[at + 1..],
        _ => text,
    }
}

/// A trailing blank line removed, so a closing delimiter can sit on its own.
pub(crate) fn trim_close(text: &str) -> &str {
    match text.rfind('\n') {
        Some(at) if text[at + 1..].trim().is_empty() => &text[..at],
        _ => text,
    }
}

/// The indentation every non-blank line shares.
///
/// A blank line contributes nothing: it has no content to be indented, and
/// counting its zero would make every literal with a paragraph break in it
/// strip nothing at all.
pub(crate) fn common_indent(body: &str) -> usize {
    body.split('\n')
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0)
}

/// One line with `common` leading bytes removed, or emptied if it is blank.
///
/// A line shorter than the common indent can only be one made of spaces, and
/// it comes out empty rather than panicking on the slice.
pub(crate) fn strip_indent(line: &str, common: usize) -> String {
    if line.trim().is_empty() {
        return String::new();
    }
    // A text piece from `split_interpolation` may begin mid-line -- everything
    // after a `${..}` hole -- and that fragment has no indentation to take
    // off. Only a line that actually starts with the shared prefix loses it.
    let mut out = String::with_capacity(line.len());
    for (i, part) in line.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if part.len() >= common && part.chars().take(common).all(|c| c == ' ') {
            out.push_str(&part[common..]);
        } else {
            out.push_str(part);
        }
    }
    out
}

/// The source of every `${..}` hole in a string literal, as written.
///
/// **So that a caller can see the identifiers a literal uses.** A hole's
/// contents are ordinary Khora, but they live inside one `STRING_LIT` token —
/// so anything walking the token stream sees a string where a reader sees a
/// call. `khora-lint` walked the token stream to decide which imports are used
/// and therefore reported a name used only in a hole as never used, which is
/// advice that breaks the program.
///
/// Takes the whole token including its delimiters, because that is what a
/// caller holding a token has. A `"` and a backtick are both one byte and both
/// produce the same token kind, so stripping one character from each end is
/// the whole of the difference between them.
///
/// The brace counting and the string skipping are `split_interpolation`'s, not
/// a second copy: `${f("}", x)}` ends where it should here for the same reason
/// it does there.
pub fn interpolation_holes(literal: &str) -> Vec<String> {
    let body = literal
        .char_indices()
        .nth(1)
        .map(|(start, _)| {
            let end = literal.len().saturating_sub(literal.chars().last().map_or(0, char::len_utf8));
            if end > start { &literal[start..end] } else { "" }
        })
        .unwrap_or("");
    split_interpolation(body)
        .into_iter()
        .filter_map(|part| match part {
            Part::Hole(piece) => Some(piece.text),
            Part::Text(_) => None,
        })
        .collect()
}

/// One `${..}` hole of a literal, parsed.
#[derive(Debug, Clone)]
pub struct Hole {
    /// The expression in it, or `None` where the text does not parse. Lowering
    /// reports that one.
    pub expr: Option<ast::Expr>,
    /// Its text, as written.
    pub text: String,
    /// Where that text is in the file.
    pub range: TextRange,
    /// What to add to an offset in `expr`'s own tree to get the offset in the
    /// file. Wrapping: near the top of a file the distance is negative.
    pub shift: u32,
}

/// Every hole of the string literal `token` at `start`, as lowering reads it.
///
/// **For whoever answers about a place in the source.** The file's own tree
/// ends at the literal, so a walk of it finds no names in a hole, and an
/// editor that stopped there renamed `double` everywhere but in
/// `"${double(4)}"`. The parse and the arithmetic are `lower_fragment`'s, so
/// an offset here is the offset a lowered expression carries.
///
/// Costs one parse per hole per call.
pub fn holes(token: &str, start: TextSize) -> Vec<Hole> {
    if !has_interpolation(token) {
        return Vec::new();
    }
    let body_at = u32::from(start) + 1;
    split_interpolation(strip_quotes(token))
        .into_iter()
        .filter_map(|part| match part {
            Part::Hole(piece) => Some(piece),
            Part::Text(_) => None,
        })
        .map(|piece| {
            let at = body_at + piece.at;
            let (expr, shift) = desugar::parse_fragment(&piece.text, at).unzip();
            let range = TextRange::at(TextSize::from(at), TextSize::of(piece.text.as_str()));
            Hole { expr, shift: shift.unwrap_or_default(), text: piece.text, range }
        })
        .collect()
}

/// Splits a literal's body into the text around its `${..}` holes.
///
/// **Braces are counted, and strings inside are skipped**, so
/// `${f("}", x)}` and `${g({ a: 1 })}` both end where they should rather than
/// at the first `}`. An unclosed hole runs to the end of the literal and is
/// reported by `lower_fragment`, which cannot parse it.
fn split_interpolation(body: &str) -> Vec<Part> {
    let bytes = body.as_bytes();
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut text_at = 0u32;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            // The backslash is one byte; what it escapes may not be. A
            // literal backslash before an accented letter is not useful,
            // but it is writable, and slicing two bytes out of it is the
            // same panic.
            let escaped = char_at(body, i + 1);
            text.push_str(&body[i..i + 1 + escaped]);
            i += 1 + escaped;
            continue;
        }
        if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
            if !text.is_empty() {
                parts.push(Part::Text(Piece { text: std::mem::take(&mut text), at: text_at }));
            }
            let start = i + 2;
            let mut depth = 1usize;
            let mut j = start;
            let mut quoted = false;
            while j < bytes.len() {
                match bytes[j] {
                    b'\\' if quoted => j += 1,
                    // A backslash before a quote *outside* a nested string is
                    // a `\"` written out of habit: nothing in Khora puts a
                    // backslash where an expression may start. Letting it open
                    // a string leaves `quoted` stuck on, so the hole ran to
                    // the end of the literal and its span covered the closing
                    // brace and everything after it. Stepping over both bytes
                    // ends the hole at its own `}`, where the reader put it,
                    // and leaves `lower_fragment` a fragment it can diagnose.
                    b'\\' if bytes.get(j + 1) == Some(&b'"') => j += 1,
                    b'"' => quoted = !quoted,
                    b'{' if !quoted => depth += 1,
                    b'}' if !quoted => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            let end = j.min(bytes.len());
            parts.push(Part::Hole(Piece {
                text: body[start..end].to_string(),
                at: start as u32,
            }));
            i = (end + 1).min(bytes.len());
            text_at = i as u32;
            continue;
        }
        let width = char_at(body, i);
        text.push_str(&body[i..i + width]);
        i += width;
    }
    if !text.is_empty() {
        parts.push(Part::Text(Piece { text, at: text_at }));
    }
    parts
}

/// How many bytes the character starting at `at` occupies.
///
/// `at` is always a character boundary: every branch of the scan above either
/// steps over ASCII punctuation or steps by the width this returns. One byte
/// for a `str` that has somehow run out, which the loop's own condition makes
/// unreachable and which keeps this total rather than panicking a second way.
fn char_at(body: &str, at: usize) -> usize {
    body[at..].chars().next().map_or(1, char::len_utf8)
}

/// [`unescape`] for a body whose quotes are already off.
fn unescape_body(inner: &str) -> String {
    unescape_inner(inner)
}

/// A string literal's actual bytes.
///
/// `"a\nb"` is three characters and a newline, not four characters and a
/// backslash. Nothing did this until an HTTP response went out with a literal
/// `\r\n` in it, four bytes where two were meant, and a client that read the
/// status line as the whole message.
///
/// The set is the small one every language has, and an unrecognized escape
/// keeps its backslash: `\d` stays `\d`, which is what a regular expression
/// written in a string wants and what the alternative — silently dropping the
/// backslash — is worst at.
///
/// Only the outermost pair of quotes is removed. `trim_matches` took them all,
/// so `""""` lost more than it should have.
fn unescape(text: &str) -> String {
    let inner = strip_quotes(text);
    if text.starts_with('`') {
        return unescape_inner(&dedent(inner));
    }
    unescape_inner(inner)
}

fn unescape_inner(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('`') => out.push('`'),
            // A literal dollar, so a template for another tool still fits in a
            // Khora string now that `${` means something.
            Some('$') => out.push('$'),
            // `\u{1F600}`. The parser has already refused a malformed one, so
            // what is left here is either well-formed or a value that is not a
            // character -- a lone surrogate, or past the last code point --
            // which becomes the replacement character rather than nothing.
            Some('u') => out.push(unicode_escape(&mut chars).unwrap_or('\u{FFFD}')),
            // A line continuation. The newline goes, and so does the
            // indentation that follows it -- otherwise a message written over
            // three lines of a nested block arrives with the block's indent in
            // the middle of a sentence, which is what this was doing silently
            // before the escape existed.
            Some('\n') | Some('\r') => {
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
            }
            // Anything else. The parser reports it, so this never runs for a
            // program that compiles; keeping the two characters is what makes
            // the rest of the string still readable in the error's neighbors.
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            // A trailing backslash. The lexer should not produce one, and
            // keeping it beats losing it.
            None => out.push('\\'),
        }
    }
    out
}

/// The character in `{..}` after a `\u`, if it is one.
fn unicode_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<char> {
    if chars.peek() != Some(&'{') {
        return None;
    }
    chars.next();
    let mut value: u32 = 0;
    let mut digits = 0;
    while let Some(c) = chars.peek() {
        let Some(digit) = c.to_digit(16) else { break };
        value = value * 16 + digit;
        digits += 1;
        chars.next();
    }
    if digits == 0 || chars.peek() != Some(&'}') {
        return None;
    }
    chars.next();
    char::from_u32(value)
}

fn literal_of(node: &khora_syntax::SyntaxNode) -> Option<Literal> {
    use khora_syntax::SyntaxKind::*;
    let token = node
        .children_with_tokens()
        .filter_map(|el| el.into_token())
        .find(|t| t.kind().is_literal())?;
    let text = token.text().to_string();
    let lit = match token.kind() {
        INT_LIT => Literal::Int(text),
        FLOAT_LIT => Literal::Float(text),
        STRING_LIT => Literal::Str(unescape(&text)),
        // The same unescaper the strings use, over what is between the
        // quotes. The lexer has already refused anything that is not exactly
        // one character, so `chars().next()` is the character and the
        // fallback is unreachable for a program that parsed.
        CHAR_LIT => Literal::Char(
            unescape_inner(text.trim_start_matches('\'').trim_end_matches('\''))
                .chars()
                .next()
                .unwrap_or('\u{FFFD}'),
        ),
        // Interpolated literals do not come through here -- `lower_expr`
        // catches them first -- so the dedent for those is in `parts_of`.
        TRUE_KW => Literal::Bool(true),
        FALSE_KW => Literal::Bool(false),
        _ => return None,
    };
    Some(lit)
}
