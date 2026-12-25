//! Typed view over the CST.
//!
//! Every wrapper is a newtype around [`SyntaxNode`], so casting is free and the
//! original tokens (including trivia) remain reachable. Accessors return
//! `Option` because the tree is built even from broken input.

use crate::kind::{SyntaxKind, SyntaxKind::*, SyntaxNode, SyntaxToken};

pub trait AstNode: Sized {
    fn can_cast(kind: SyntaxKind) -> bool;
    fn cast(node: SyntaxNode) -> Option<Self>;
    fn syntax(&self) -> &SyntaxNode;

    fn text(&self) -> String {
        self.syntax().text().to_string()
    }
}

fn child<N: AstNode>(parent: &SyntaxNode) -> Option<N> {
    parent.children().find_map(N::cast)
}

fn children<N: AstNode>(parent: &SyntaxNode) -> impl Iterator<Item = N> {
    parent.children().filter_map(N::cast)
}

fn token(parent: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxToken> {
    parent
        .children_with_tokens()
        .filter_map(|it| it.into_token())
        .find(|it| it.kind() == kind)
}

macro_rules! ast_node {
    ($(#[$attr:meta])* $name:ident, $kind:ident) => {
        $(#[$attr])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(SyntaxNode);

        impl AstNode for $name {
            fn can_cast(kind: SyntaxKind) -> bool {
                kind == $kind
            }
            fn cast(node: SyntaxNode) -> Option<Self> {
                if node.kind() == $kind {
                    Some($name(node))
                } else {
                    None
                }
            }
            fn syntax(&self) -> &SyntaxNode {
                &self.0
            }
        }
    };
}

/// Builds an enum that dispatches over several node kinds.
macro_rules! ast_enum {
    ($name:ident { $($variant:ident($ty:ident)),+ $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant($ty)),+
        }

        impl AstNode for $name {
            fn can_cast(kind: SyntaxKind) -> bool {
                $(<$ty as AstNode>::can_cast(kind))||+
            }
            fn cast(node: SyntaxNode) -> Option<Self> {
                $(if let Some(it) = <$ty as AstNode>::cast(node.clone()) {
                    return Some($name::$variant(it));
                })+
                None
            }
            fn syntax(&self) -> &SyntaxNode {
                match self {
                    $($name::$variant(it) => it.syntax()),+
                }
            }
        }
    };
}

// --- declarations --------------------------------------------------------

ast_node!(SourceFile, SOURCE_FILE);
ast_node!(ModuleDecl, MODULE_DECL);
ast_node!(ImportDecl, IMPORT_DECL);
ast_node!(ImportList, IMPORT_LIST);
ast_node!(ImportItem, IMPORT_ITEM);
ast_node!(ImportGlob, IMPORT_GLOB);
ast_node!(TypeDecl, TYPE_DECL);
ast_node!(DeriveClause, DERIVE_CLAUSE);
ast_node!(TraitDecl, TRAIT_DECL);
ast_node!(ImplDecl, IMPL_DECL);
ast_node!(AssocTypeDecl, ASSOC_TYPE_DECL);
ast_node!(TypeBounds, TYPE_BOUNDS);
ast_node!(EffectDecl, EFFECT_DECL);
ast_node!(ContextDecl, CONTEXT_DECL);
ast_node!(RowDecl, ROW_DECL);
ast_node!(TestDecl, TEST_DECL);
ast_node!(BenchDecl, BENCH_DECL);
ast_node!(WithClause, WITH_CLAUSE);
ast_node!(RaisesClause, RAISES_CLAUSE);
ast_node!(RaiseExpr, RAISE_EXPR);
ast_node!(TryExpr, TRY_EXPR);
ast_node!(HandlerExpr, HANDLER_EXPR);
ast_node!(CatchExpr, CATCH_EXPR);
ast_node!(WithExpr, WITH_EXPR);
ast_node!(WithBlock, WITH_BLOCK);
ast_node!(FnDecl, FN_DECL);
ast_node!(LetDecl, LET_DECL);
ast_node!(ConstDecl, CONST_DECL);
ast_node!(ParamList, PARAM_LIST);
ast_node!(Param, PARAM);

ast_enum!(Decl {
    Type(TypeDecl),
    Trait(TraitDecl),
    Impl(ImplDecl),
    Effect(EffectDecl),
    Context(ContextDecl),
    Test(TestDecl),
    Bench(BenchDecl),
    Fn(FnDecl),
    Row(RowDecl),
    Const(ConstDecl),
});

// --- names ---------------------------------------------------------------

ast_node!(Name, NAME);
ast_node!(NameRef, NAME_REF);
ast_node!(Path, PATH);

// --- types ---------------------------------------------------------------

ast_node!(TypeParams, TYPE_PARAMS);
ast_node!(TypeParam, TYPE_PARAM);
ast_node!(TypeArgs, TYPE_ARGS);
ast_node!(VariantType, VARIANT_TYPE);
ast_node!(VariantCase, VARIANT_CASE);
ast_node!(FieldList, FIELD_LIST);
ast_node!(TupleFieldList, TUPLE_FIELD_LIST);
ast_node!(Field, FIELD);
ast_node!(RecordType, RECORD_TYPE);
ast_node!(RowTail, ROW_TAIL);
ast_node!(FnType, FN_TYPE);
ast_node!(PathType, PATH_TYPE);
ast_node!(TupleType, TUPLE_TYPE);
ast_node!(UnitType, UNIT_TYPE);
ast_node!(ParenType, PAREN_TYPE);
ast_node!(ForallType, FORALL_TYPE);
ast_node!(UnionType, UNION_TYPE);
ast_node!(LiteralType, LITERAL_TYPE);

ast_enum!(Type {
    Variant(VariantType),
    Record(RecordType),
    Fn(FnType),
    Path(PathType),
    Tuple(TupleType),
    Unit(UnitType),
    Paren(ParenType),
    Forall(ForallType),
    Union(UnionType),
    Literal(LiteralType),
});

// --- statements and expressions ------------------------------------------

ast_node!(Block, BLOCK);
ast_node!(ExprStmt, EXPR_STMT);
ast_node!(LiteralExpr, LITERAL_EXPR);
ast_node!(PathExpr, PATH_EXPR);
ast_node!(PlaceholderExpr, PLACEHOLDER_EXPR);
ast_node!(RecordExpr, RECORD_EXPR);
ast_node!(RecordExprField, RECORD_EXPR_FIELD);
ast_node!(RecordExprBase, RECORD_EXPR_BASE);
ast_node!(TupleExpr, TUPLE_EXPR);
ast_node!(ListExpr, LIST_EXPR);
ast_node!(
    /// `if c => x` or `if c => x else y`, as an element of `[..]`.
    ListIf,
    LIST_IF
);
ast_node!(
    /// `for p in xs => e`, as an element of `[..]`.
    ListFor,
    LIST_FOR
);
ast_node!(
    /// `..xs`, as an element of `[..]`.
    ListSpread,
    LIST_SPREAD
);
ast_node!(UnitExpr, UNIT_EXPR);
ast_node!(ParenExpr, PAREN_EXPR);
ast_node!(LambdaExpr, LAMBDA_EXPR);
ast_node!(IfExpr, IF_EXPR);
ast_node!(WhileExpr, WHILE_EXPR);
ast_node!(ForExpr, FOR_EXPR);
ast_node!(LoopExpr, LOOP_EXPR);
ast_node!(BreakExpr, BREAK_EXPR);
ast_node!(ContinueExpr, CONTINUE_EXPR);
ast_node!(ReturnExpr, RETURN_EXPR);
ast_node!(AssignExpr, ASSIGN_EXPR);
ast_node!(MatchExpr, MATCH_EXPR);
ast_node!(MatchArm, MATCH_ARM);
ast_node!(MatchGuard, MATCH_GUARD);
ast_node!(CallExpr, CALL_EXPR);
ast_node!(ArgList, ARG_LIST);
ast_node!(LabeledArg, LABELED_ARG);
ast_node!(FieldExpr, FIELD_EXPR);
ast_node!(PipeExpr, PIPE_EXPR);
ast_node!(FlowExpr, FLOW_EXPR);
ast_node!(BinExpr, BIN_EXPR);
ast_node!(PrefixExpr, PREFIX_EXPR);

ast_enum!(Expr {
    Literal(LiteralExpr),
    Path(PathExpr),
    Placeholder(PlaceholderExpr),
    Record(RecordExpr),
    Tuple(TupleExpr),
    List(ListExpr),
    Unit(UnitExpr),
    Paren(ParenExpr),
    Lambda(LambdaExpr),
    If(IfExpr),
    While(WhileExpr),
    For(ForExpr),
    Loop(LoopExpr),
    Break(BreakExpr),
    Continue(ContinueExpr),
    Return(ReturnExpr),
    Assign(AssignExpr),
    Raise(RaiseExpr),
    Try(TryExpr),
    Handler(HandlerExpr),
    Catch(CatchExpr),
    With(WithExpr),
    WithBlock(WithBlock),
    Match(MatchExpr),
    Call(CallExpr),
    Field(FieldExpr),
    Pipe(PipeExpr),
    Flow(FlowExpr),
    Bin(BinExpr),
    Prefix(PrefixExpr),
    Block(Block),
});

ast_enum!(Stmt {
    Let(LetDecl),
    Expr(ExprStmt),
});

// **Not a case of `Expr`.** An element form is not a value: it stands for
// zero, one or many of them, and only a list literal knows what to do with
// that. Keeping it out of `Expr` means a pass that walks expressions cannot
// meet one somewhere other than directly under a `ListExpr`.
ast_enum!(ListElement {
    If(ListIf),
    For(ListFor),
    Spread(ListSpread),
    Expr(Expr),
});

// --- patterns ------------------------------------------------------------

ast_node!(WildcardPat, WILDCARD_PAT);
ast_node!(IdentPat, IDENT_PAT);
ast_node!(LiteralPat, LITERAL_PAT);
ast_node!(PathPat, PATH_PAT);
ast_node!(TupleStructPat, TUPLE_STRUCT_PAT);
ast_node!(RecordPat, RECORD_PAT);
ast_node!(RecordPatField, RECORD_PAT_FIELD);
ast_node!(TuplePat, TUPLE_PAT);

ast_enum!(Pat {
    Wildcard(WildcardPat),
    Ident(IdentPat),
    Literal(LiteralPat),
    TupleStruct(TupleStructPat),
    Record(RecordPat),
    Path(PathPat),
    Tuple(TuplePat),
});

// --- accessors -----------------------------------------------------------

impl Decl {
    /// The `unstable` in `pub unstable fn ..`, when the declaration has one.
    ///
    /// The token rather than a flag, so that a refusal can point at the word
    /// and not at the whole declaration. The parser takes it on every kind
    /// that has a name; which of them may keep it is the checker's rule.
    pub fn unstable_marker(&self) -> Option<SyntaxToken> {
        token(self.syntax(), UNSTABLE_KW)
    }

    /// Whether the declaration is marked `unstable`.
    pub fn is_unstable(&self) -> bool {
        self.unstable_marker().is_some()
    }
}

impl SourceFile {
    pub fn module(&self) -> Option<ModuleDecl> {
        child(&self.0)
    }
    pub fn imports(&self) -> impl Iterator<Item = ImportDecl> {
        children(&self.0)
    }
    pub fn decls(&self) -> impl Iterator<Item = Decl> {
        children(&self.0)
    }
}

impl ModuleDecl {
    pub fn path(&self) -> Option<Path> {
        child(&self.0)
    }
}

impl ImportDecl {
    pub fn path(&self) -> Option<Path> {
        child(&self.0)
    }
    pub fn items(&self) -> impl Iterator<Item = ImportItem> {
        child::<ImportList>(&self.0).into_iter().flat_map(|l| children(&l.0.clone()).collect::<Vec<_>>())
    }
    pub fn is_glob(&self) -> bool {
        child::<ImportGlob>(&self.0).is_some()
    }
}

impl ImportItem {
    /// `X as Y` yields `X` here and `Y` from [`ImportItem::alias`].
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    pub fn alias(&self) -> Option<Name> {
        children::<Name>(&self.0).nth(1)
    }
}

impl Path {
    pub fn segments(&self) -> impl Iterator<Item = NameRef> {
        children(&self.0)
    }
    /// The path as written, with trivia stripped, e.g. `std::core`.
    pub fn text_path(&self) -> String {
        self.segments().filter_map(|s| s.ident()).collect::<Vec<_>>().join("::")
    }
}

impl Name {
    pub fn ident(&self) -> Option<String> {
        token(&self.0, IDENT).map(|t| t.text().to_string())
    }
}

impl NameRef {
    pub fn ident(&self) -> Option<String> {
        token(&self.0, IDENT).map(|t| t.text().to_string())
    }
}

impl TypeDecl {
    /// `pub` before `type`, and only that one.
    ///
    /// **`type Port = pub Int;` has a `pub` too, and it is not this.** It
    /// opens the newtype's value and says nothing about the type, so a search
    /// of the whole declaration would export every open newtype -- a private
    /// declaration made public by the word that means something else.
    pub fn is_exported(&self) -> bool {
        self.0
            .children_with_tokens()
            .filter_map(|it| it.into_token())
            .take_while(|t| t.kind() != TYPE_KW)
            .any(|t| t.kind() == PUB_KW)
    }
    /// Whether a newtype's value may be built and matched outside its module:
    /// `type UserId = pub Int;`.
    ///
    /// False for a record and a variant, whose `pub` belongs to each field or
    /// is refused by the parser.
    pub fn is_open_newtype(&self) -> bool {
        self.0
            .children_with_tokens()
            .filter_map(|it| it.into_token())
            .skip_while(|t| t.kind() != EQ)
            .any(|t| t.kind() == PUB_KW)
    }
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    pub fn type_params(&self) -> Option<TypeParams> {
        child(&self.0)
    }
    /// `None` for an opaque declaration such as `pub type Effect<+A, -R, +E>;`.
    pub fn definition(&self) -> Option<Type> {
        child(&self.0)
    }
    /// `derive(Eq, Ord)`, when the declaration asked for one.
    pub fn derive_clause(&self) -> Option<DeriveClause> {
        child(&self.0)
    }
}

impl DeriveClause {
    /// The traits named, in the order written.
    ///
    /// Nothing here says whether they exist or can be derived: the clause is a
    /// list of words until a pass that knows what a trait is looks at it.
    pub fn traits(&self) -> impl Iterator<Item = NameRef> {
        children(&self.0)
    }
}

impl EffectDecl {
    pub fn is_exported(&self) -> bool {
        token(&self.0, PUB_KW).is_some()
    }
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    pub fn type_params(&self) -> Option<TypeParams> {
        child(&self.0)
    }
    /// The effect's operations, each a named function type.
    pub fn operations(&self) -> impl Iterator<Item = Field> {
        children(&self.0)
    }
}

impl ContextDecl {
    pub fn is_exported(&self) -> bool {
        token(&self.0, PUB_KW).is_some()
    }
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    /// Handler bindings, in order. They are sequential: each may use the ones
    /// above it, which is what keeps service composition flat.
    pub fn bindings(&self) -> impl Iterator<Item = RecordExprField> {
        children(&self.0)
    }
}

impl TestDecl {
    /// The quoted name, with its surrounding quotes removed.
    pub fn name(&self) -> Option<String> {
        token(&self.0, STRING_LIT).map(|t| t.text().trim_matches('"').to_string())
    }
    pub fn body(&self) -> Option<Block> {
        child(&self.0)
    }
}

impl BenchDecl {
    pub fn name(&self) -> Option<String> {
        token(&self.0, STRING_LIT).map(|t| t.text().trim_matches('"').to_string())
    }
    pub fn body(&self) -> Option<Block> {
        child(&self.0)
    }
}

impl FnDecl {
    pub fn is_exported(&self) -> bool {
        token(&self.0, PUB_KW).is_some()
    }
    /// Whether the body is a C symbol, found at link time.
    ///
    /// A function with no body and no `extern` is a declaration nobody has
    /// kept yet — a useful thing to write, and not a thing to call.
    pub fn is_extern(&self) -> bool {
        token(&self.0, EXTERN_KW).is_some()
    }
    /// Whether the function is marked `unstable`: see [`Decl::is_unstable`].
    /// Asked of a method, which is not a [`Decl`] of its own.
    pub fn is_unstable(&self) -> bool {
        self.unstable_marker().is_some()
    }
    /// The `unstable` word itself, for a message to point at.
    pub fn unstable_marker(&self) -> Option<SyntaxToken> {
        token(&self.0, UNSTABLE_KW)
    }
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    pub fn type_params(&self) -> Option<TypeParams> {
        child(&self.0)
    }
    pub fn params(&self) -> Option<ParamList> {
        child(&self.0)
    }
    pub fn return_type(&self) -> Option<Type> {
        child(&self.0)
    }
    /// `None` for a signature-only declaration.
    pub fn body(&self) -> Option<Block> {
        child(&self.0)
    }
    /// The `with { .. }` clause: what this function requires of its caller.
    pub fn with_clause(&self) -> Option<WithClause> {
        child(&self.0)
    }
    /// The `raises ..` clause: how this function can fail.
    pub fn raises_clause(&self) -> Option<RaisesClause> {
        child(&self.0)
    }
}

impl WithClause {
    pub fn row(&self) -> Option<Type> {
        child(&self.0)
    }
}

impl RaisesClause {
    pub fn row(&self) -> Option<Type> {
        child(&self.0)
    }
}

impl ParamList {
    pub fn params(&self) -> impl Iterator<Item = Param> {
        children(&self.0)
    }
}

impl Param {
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    pub fn is_wildcard(&self) -> bool {
        token(&self.0, UNDERSCORE).is_some()
    }
    pub fn ty(&self) -> Option<Type> {
        child(&self.0)
    }
}

impl LetDecl {
    pub fn is_mut(&self) -> bool {
        token(&self.0, MUT_KW).is_some()
    }
    pub fn pat(&self) -> Option<Pat> {
        child(&self.0)
    }
    pub fn ty(&self) -> Option<Type> {
        child(&self.0)
    }
    pub fn initializer(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl ConstDecl {
    /// No `is_mut`, and there is no accessor to add: a constant is a named
    /// expression rather than a place, so there is nothing for `mut` to mean.
    /// The parser says so where somebody writes it.
    pub fn pat(&self) -> Option<Pat> {
        child(&self.0)
    }
    pub fn ty(&self) -> Option<Type> {
        child(&self.0)
    }
    pub fn initializer(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn is_exported(&self) -> bool {
        token(&self.0, PUB_KW).is_some()
    }
}

impl TypeParams {
    pub fn params(&self) -> impl Iterator<Item = TypeParam> {
        children(&self.0)
    }
}

impl TypeParam {
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    /// `'e` in `fn f<'e>(..)`. A row variable has no `Name` of its own — it is
    /// one token — so it is read separately.
    pub fn row_var(&self) -> Option<String> {
        token(&self.0, ROW_VAR).map(|t| t.text().to_string())
    }
    pub fn is_const(&self) -> bool {
        token(&self.0, CONST_KW).is_some()
    }
    /// `+` covariant, `-` contravariant, `None` invariant.
    pub fn variance(&self) -> Option<Variance> {
        if token(&self.0, PLUS).is_some() {
            Some(Variance::Covariant)
        } else if token(&self.0, MINUS).is_some() {
            Some(Variance::Contravariant)
        } else {
            None
        }
    }
    /// The traits this parameter requires, or `None` when it is unbounded.
    ///
    /// A const parameter has no bounds: what follows its `:` is the type of the
    /// value, which [`TypeParam::const_type`] returns instead.
    pub fn bounds(&self) -> Option<TypeBounds> {
        child(&self.0)
    }
    /// The type of a `const N: Int` parameter.
    pub fn const_type(&self) -> Option<Type> {
        if !self.is_const() {
            return None;
        }
        child(&self.0)
    }
}

impl TypeBounds {
    pub fn types(&self) -> impl Iterator<Item = Type> {
        children(&self.0)
    }
}

impl TraitDecl {
    pub fn is_exported(&self) -> bool {
        token(&self.0, PUB_KW).is_some()
    }
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    pub fn type_params(&self) -> Option<TypeParams> {
        child(&self.0)
    }
    /// The supertraits after `trait Ord: Eq`.
    pub fn supertraits(&self) -> Option<TypeBounds> {
        child(&self.0)
    }
    pub fn functions(&self) -> impl Iterator<Item = FnDecl> {
        children(&self.0)
    }
    pub fn assoc_types(&self) -> impl Iterator<Item = AssocTypeDecl> {
        children(&self.0)
    }
}

impl ImplDecl {
    pub fn type_params(&self) -> Option<TypeParams> {
        child(&self.0)
    }
    /// True for `impl Type { .. }`: the type's own methods, no trait involved.
    pub fn is_inherent(&self) -> bool {
        token(&self.0, FOR_KW).is_none()
    }
    /// The trait being implemented, or `None` for an inherent impl.
    pub fn trait_(&self) -> Option<Type> {
        if self.is_inherent() {
            return None;
        }
        children::<Type>(&self.0).next()
    }
    /// The implementing type: after `for`, or the only type when inherent.
    pub fn self_type(&self) -> Option<Type> {
        let mut types = children::<Type>(&self.0);
        if self.is_inherent() {
            types.next()
        } else {
            types.nth(1)
        }
    }
    pub fn functions(&self) -> impl Iterator<Item = FnDecl> {
        children(&self.0)
    }
    pub fn assoc_types(&self) -> impl Iterator<Item = AssocTypeDecl> {
        children(&self.0)
    }
}

impl AssocTypeDecl {
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    pub fn bounds(&self) -> Option<TypeBounds> {
        child(&self.0)
    }
    /// The type an impl assigns, as in `type Item = Int;`.
    pub fn definition(&self) -> Option<Type> {
        child(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Variance {
    Covariant,
    Contravariant,
}

impl TypeArgs {
    pub fn args(&self) -> impl Iterator<Item = Type> {
        children(&self.0)
    }
}

impl VariantType {
    pub fn cases(&self) -> impl Iterator<Item = VariantCase> {
        children(&self.0)
    }
}

impl VariantCase {
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    /// Named payload: `Some(value: T)`.
    pub fn fields(&self) -> Option<FieldList> {
        child(&self.0)
    }
    /// Positional payload: `Pair(Int, Int)`.
    pub fn tuple_fields(&self) -> Option<TupleFieldList> {
        child(&self.0)
    }
}

impl FieldList {
    pub fn fields(&self) -> impl Iterator<Item = Field> {
        children(&self.0)
    }
}

impl TupleFieldList {
    pub fn types(&self) -> impl Iterator<Item = Type> {
        children(&self.0)
    }
}

impl Field {
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    pub fn ty(&self) -> Option<Type> {
        child(&self.0)
    }
    /// `mut count: Int` — the field may be written after the record is built.
    pub fn is_mut(&self) -> bool {
        token(&self.0, MUT_KW).is_some()
    }
    /// `pub label: T`: readable, bindable and buildable outside the module
    /// that declares the record. Only a `type` declaration's record keeps it;
    /// the parser refuses it everywhere else.
    pub fn is_pub(&self) -> bool {
        token(&self.0, PUB_KW).is_some()
    }
}

impl RecordType {
    pub fn fields(&self) -> impl Iterator<Item = Field> {
        children(&self.0)
    }
    /// The `| 'r` part of an open row, if present.
    pub fn row_tail(&self) -> Option<RowTail> {
        child(&self.0)
    }
    /// True for the closed empty row `{}`.
    pub fn is_empty_row(&self) -> bool {
        self.fields().next().is_none() && self.row_tail().is_none()
    }
}

impl RowTail {
    /// The rows merged in: `'r`, `Self::Effects`, and any `row` named here.
    pub fn types(&self) -> impl Iterator<Item = Type> {
        children(&self.0)
    }
    /// The labels written *after* the `|`.
    ///
    /// `{ 'e | ledger: Ledger }` nests them here rather than beside the tail,
    /// so a reader of `RecordType::fields` alone would see an empty row.
    pub fn fields(&self) -> impl Iterator<Item = Field> {
        children(&self.0)
    }
}

impl FnType {
    pub fn param_type(&self) -> Option<Type> {
        child(&self.0)
    }
    pub fn return_type(&self) -> Option<Type> {
        children::<Type>(&self.0).nth(1)
    }
    /// `A -> B with { db: Db }`. The clause's row is nested inside the clause
    /// node, not beside the return type, which is what keeps `return_type`'s
    /// index right.
    pub fn with_clause(&self) -> Option<WithClause> {
        child(&self.0)
    }
    pub fn raises_clause(&self) -> Option<RaisesClause> {
        child(&self.0)
    }
}

impl PathType {
    pub fn path(&self) -> Option<Path> {
        child(&self.0)
    }
    pub fn type_args(&self) -> Option<TypeArgs> {
        child(&self.0)
    }
    /// Set for a bare row variable such as `'r`.
    pub fn row_var(&self) -> Option<SyntaxToken> {
        token(&self.0, ROW_VAR)
    }
}

impl ParenType {
    /// The single type inside the parentheses.
    pub fn inner(&self) -> Option<Type> {
        child(&self.0)
    }
}

impl TupleType {
    pub fn elements(&self) -> impl Iterator<Item = Type> {
        children(&self.0)
    }
}

impl LiteralType {
    /// The integer this const-generic argument names, in whichever base it
    /// was written.
    pub fn value(&self) -> Option<i64> {
        let value = crate::number::int_literal_value(token(&self.0, INT_LIT)?.text()).ok()?;
        i64::try_from(value).ok()
    }
}

impl UnionType {
    pub fn operands(&self) -> impl Iterator<Item = Type> {
        children(&self.0)
    }
}

impl ForallType {
    pub fn type_params(&self) -> Option<TypeParams> {
        child(&self.0)
    }
    pub fn body(&self) -> Option<Type> {
        child(&self.0)
    }
}

impl Block {
    pub fn stmts(&self) -> impl Iterator<Item = Stmt> {
        children(&self.0)
    }
    /// The final expression, which is the block's value.
    pub fn tail_expr(&self) -> Option<Expr> {
        self.0.children().filter_map(Expr::cast).last()
    }
}

impl ExprStmt {
    pub fn expr(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl CallExpr {
    pub fn callee(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn args(&self) -> Option<ArgList> {
        child(&self.0)
    }
}

impl ArgList {
    /// Every argument's value, in the order written, labeled or not.
    pub fn args(&self) -> impl Iterator<Item = Expr> {
        self.items().filter_map(|(_, value)| value)
    }
    /// Each argument with its label, if it was written with one. A labeled
    /// argument whose value is missing still counts, so positions line up.
    pub fn items(&self) -> impl Iterator<Item = (Option<LabeledArg>, Option<Expr>)> {
        self.0.children().filter_map(|n| {
            if let Some(l) = LabeledArg::cast(n.clone()) {
                let value = l.value();
                return Some((Some(l), value));
            }
            Expr::cast(n).map(|e| (None, Some(e)))
        })
    }
    /// True when any argument is the `_` pipe placeholder.
    pub fn has_placeholder(&self) -> bool {
        self.args().any(|a| matches!(a, Expr::Placeholder(_)))
    }
}

impl FieldExpr {
    pub fn base(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn field(&self) -> Option<NameRef> {
        child(&self.0)
    }
}

impl FlowExpr {
    /// The stages, in the order they were written.
    ///
    /// The value they pipe from is not among them: the flow operator's whole
    /// job is that nobody had to name it, so it is made during lowering.
    pub fn stages(&self) -> impl Iterator<Item = Expr> {
        children(&self.0)
    }
}

impl PipeExpr {
    pub fn lhs(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn rhs(&self) -> Option<Expr> {
        children::<Expr>(&self.0).nth(1)
    }
}

impl BinExpr {
    pub fn lhs(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn rhs(&self) -> Option<Expr> {
        children::<Expr>(&self.0).nth(1)
    }
    pub fn op(&self) -> Option<SyntaxToken> {
        self.0
            .children_with_tokens()
            .filter_map(|it| it.into_token())
            .find(|t| !t.kind().is_trivia())
    }
}

impl PrefixExpr {
    pub fn operand(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl LambdaExpr {
    pub fn params(&self) -> Option<ParamList> {
        child(&self.0)
    }
    pub fn body(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl ForExpr {
    /// The binding each item is matched against.
    pub fn pattern(&self) -> Option<Pat> {
        child(&self.0)
    }
    pub fn iterable(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn body(&self) -> Option<Block> {
        child(&self.0)
    }
}

impl ListExpr {
    /// The elements, in the order they were written.
    pub fn elements(&self) -> impl Iterator<Item = ListElement> {
        children(&self.0)
    }

    /// Whether any element is an `if`, `for` or `..` form -- that is, whether
    /// the literal's length is anything other than its number of elements.
    pub fn has_element_forms(&self) -> bool {
        self.elements().any(|e| !matches!(e, ListElement::Expr(_)))
    }
}

/// The first node after the first `kind` token among `parent`'s children.
///
/// Positional access (`children().nth(1)`) is wrong on broken input: a missing
/// condition moves the value into the condition's slot, and the value would
/// then be lowered as a condition.
fn node_after(parent: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxNode> {
    parent
        .children_with_tokens()
        .skip_while(|it| it.as_token().is_none_or(|t| t.kind() != kind))
        .find_map(|it| it.into_node())
}

impl ListIf {
    pub fn condition(&self) -> Option<Expr> {
        let value = node_after(&self.0, FAT_ARROW);
        self.0.children().take_while(|n| Some(n) != value.as_ref()).find_map(Expr::cast)
    }
    /// The element produced when the condition holds.
    pub fn then_element(&self) -> Option<ListElement> {
        node_after(&self.0, FAT_ARROW).and_then(ListElement::cast)
    }
    /// The element produced when it does not; `else if` is a nested `ListIf`.
    pub fn else_element(&self) -> Option<ListElement> {
        node_after(&self.0, ELSE_KW).and_then(ListElement::cast)
    }
}

impl ListFor {
    /// The binding each item is matched against.
    pub fn pattern(&self) -> Option<Pat> {
        child(&self.0)
    }
    pub fn iterable(&self) -> Option<Expr> {
        let body = node_after(&self.0, FAT_ARROW);
        self.0.children().take_while(|n| Some(n) != body.as_ref()).find_map(Expr::cast)
    }
    /// The element made once per item.
    pub fn body(&self) -> Option<ListElement> {
        node_after(&self.0, FAT_ARROW).and_then(ListElement::cast)
    }
}

impl ListSpread {
    /// The list whose elements are spread.
    pub fn list(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl IfExpr {
    pub fn condition(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn then_branch(&self) -> Option<Block> {
        child(&self.0)
    }
    /// Either a `Block` or, for `else if`, another `IfExpr`.
    pub fn else_branch(&self) -> Option<Expr> {
        let mut blocks = children::<Block>(&self.0);
        blocks.next();
        if let Some(b) = blocks.next() {
            return Some(Expr::Block(b));
        }
        children::<IfExpr>(&self.0).next().map(Expr::If)
    }
}

impl WhileExpr {
    pub fn condition(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn body(&self) -> Option<Block> {
        child(&self.0)
    }
}

impl LoopExpr {
    pub fn body(&self) -> Option<Block> {
        child(&self.0)
    }
}

impl BreakExpr {
    /// `break expr` carries a value out of a `loop`.
    pub fn value(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl ReturnExpr {
    pub fn value(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl AssignExpr {
    pub fn target(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn value(&self) -> Option<Expr> {
        children::<Expr>(&self.0).nth(1)
    }
}

impl MatchExpr {
    pub fn scrutinee(&self) -> Option<Expr> {
        child(&self.0)
    }
    pub fn arms(&self) -> impl Iterator<Item = MatchArm> {
        children(&self.0)
    }
}

impl MatchArm {
    pub fn pat(&self) -> Option<Pat> {
        child(&self.0)
    }
    pub fn guard(&self) -> Option<MatchGuard> {
        child(&self.0)
    }
    pub fn body(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl MatchGuard {
    pub fn condition(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl RecordExpr {
    pub fn fields(&self) -> impl Iterator<Item = RecordExprField> {
        children(&self.0)
    }

    /// The `..old` this literal takes its unnamed fields from, if it has one.
    pub fn base(&self) -> Option<RecordExprBase> {
        child(&self.0)
    }
}

impl RecordExprBase {
    /// The record the rest of the fields come from.
    pub fn value(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl RaiseExpr {
    /// The error being raised.
    pub fn value(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl TryExpr {
    /// The call that can leave the enclosing function.
    pub fn operand(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl CatchExpr {
    /// The computation whose errors are being handled.
    pub fn operand(&self) -> Option<Expr> {
        child(&self.0)
    }
    /// One arm per error constructor handled.
    pub fn arms(&self) -> impl Iterator<Item = MatchArm> {
        children(&self.0)
    }
}

impl WithExpr {
    /// The computation the handlers serve: `analyze(id) with { .. }`.
    ///
    /// The row is itself an expression child, and it comes second, so the
    /// first one that is not the row is the body.
    pub fn body(&self) -> Option<Expr> {
        let row = self.row().map(|r| r.syntax().clone());
        children::<Expr>(&self.0).find(|e| Some(e.syntax()) != row.as_ref())
    }
    /// The handlers being installed.
    pub fn row(&self) -> Option<RecordExpr> {
        children::<RecordExpr>(&self.0).last()
    }
    /// A named context, as in `expr with Mock`. Phase 4.4.
    pub fn context(&self) -> Option<Path> {
        self.contexts().next()
    }

    /// Every path installed here: `expr with MyDatabase, SystemClock`.
    pub fn contexts(&self) -> impl Iterator<Item = Path> + '_ {
        children::<PathExpr>(&self.0).filter_map(|p| child(p.syntax()))
    }
}

impl WithBlock {
    pub fn row(&self) -> Option<RecordExpr> {
        child(&self.0)
    }
    pub fn body(&self) -> Option<Block> {
        child(&self.0)
    }
    pub fn context(&self) -> Option<Path> {
        self.contexts().next()
    }

    /// Every path installed here: `with MyDatabase, SystemClock { .. }`.
    pub fn contexts(&self) -> impl Iterator<Item = Path> + '_ {
        children::<PathExpr>(&self.0).filter_map(|p| child(p.syntax()))
    }
}

impl HandlerExpr {
    /// The effect being handled: the path after `for`.
    pub fn effect(&self) -> Option<Path> {
        child(&self.0)
    }
    /// The operations, written as a record literal.
    pub fn operations(&self) -> Option<RecordExpr> {
        child(&self.0)
    }
}

impl RecordPatField {
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    /// The sub-pattern in `name: Pattern`, absent in the `{ name }`
    /// shorthand -- which binds `name` itself.
    pub fn pat(&self) -> Option<Pat> {
        child(&self.0)
    }
}

impl LabeledArg {
    /// The label: the name the callee's declaration gives the parameter
    /// this argument is written against.
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    /// The argument itself. `None` for `f(a, verbose:)`, which the parser has
    /// already reported; the argument still holds its position.
    pub fn value(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl RecordExprField {
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    pub fn value(&self) -> Option<Expr> {
        child(&self.0)
    }
}

impl LiteralExpr {
    pub fn token(&self) -> Option<SyntaxToken> {
        self.0
            .children_with_tokens()
            .filter_map(|it| it.into_token())
            .find(|t| t.kind().is_literal())
    }
}

impl IdentPat {
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
}

impl PathPat {
    pub fn path(&self) -> Option<Path> {
        child(&self.0)
    }
}

impl TupleStructPat {
    pub fn path(&self) -> Option<Path> {
        child(&self.0)
    }
    pub fn fields(&self) -> impl Iterator<Item = Pat> {
        children(&self.0)
    }
}

impl RecordPat {
    pub fn path(&self) -> Option<Path> {
        child(&self.0)
    }
    pub fn fields(&self) -> impl Iterator<Item = RecordPatField> {
        children(&self.0)
    }
}

impl TuplePat {
    pub fn fields(&self) -> impl Iterator<Item = Pat> {
        children(&self.0)
    }
}

impl RowDecl {
    pub fn is_exported(&self) -> bool {
        token(&self.0, PUB_KW).is_some()
    }
    pub fn name(&self) -> Option<Name> {
        child(&self.0)
    }
    /// The `{ db: Db, .. }` body. `None` when the declaration is malformed,
    /// which the parser has already reported.
    pub fn definition(&self) -> Option<RecordType> {
        child(&self.0)
    }
}
