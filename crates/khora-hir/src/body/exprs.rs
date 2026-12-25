//! Expressions, from syntax tree to HIR.
//!
//! Mostly one arm per `ast::Expr`. What is not one-to-one lives in `desugar`,
//! and what needs a scope of its own lives in `lambda` — this is the ordinary
//! shape-preserving half, plus the two operators that are not: `|>`, which
//! rewrites into a call, and assignment, which has to decide whether its target
//! is a place.

use super::*;

impl<'a> Ctx<'a> {
    pub(super) fn lower_block(&mut self, block: &ast::Block) -> ExprId {
        self.scopes.push(Vec::new());
        let mut stmts = Vec::new();

        for stmt in block.stmts() {
            match stmt {
                ast::Stmt::Let(let_decl) => {
                    // The initializer is lowered before the binding is
                    // declared, so `let x = x;` refers to the outer `x`.
                    //
                    // A lambda is the exception: `let go = fn n => .. go(..)`
                    // has to see its own name, or a recursive closure cannot be
                    // written at all. The name resolves to the closure itself,
                    // not to a binding that does not exist yet.
                    let recursive = match let_decl.initializer() {
                        Some(ast::Expr::Lambda(_)) => {
                            let_decl.pat().and_then(|p| match p {
                                ast::Pat::Ident(i) => i.name().and_then(|n| n.ident()),
                                _ => None,
                            })
                        }
                        _ => None,
                    };
                    let init = let_decl.initializer().map(|e| match (&e, recursive) {
                        (ast::Expr::Lambda(l), Some(name)) => {
                            let range = e.syntax().text_range();
                            self.lower_lambda_named(l, Some(name), range)
                        }
                        _ => self.lower_expr(&e),
                    });
                    let pat = match let_decl.pat() {
                        Some(p) => self.lower_pat(&p, let_decl.is_mut()),
                        None => self.add_pat(Pat::Missing, let_decl.syntax().text_range()),
                    };
                    let ty = let_decl.ty().as_ref().map(TypeRef::of_syntax);
                    stmts.push(Stmt::Let { pat, ty, init });
                }
                ast::Stmt::Expr(expr_stmt) => {
                    if let Some(e) = expr_stmt.expr() {
                        let id = self.lower_expr(&e);
                        stmts.push(Stmt::Expr(id));
                    }
                }
            }
        }

        let tail = block.tail_expr().map(|e| self.lower_expr(&e));
        self.scopes.pop();
        self.add_expr(Expr::Block { stmts, tail }, block.syntax().text_range())
    }

    pub(super) fn lower_expr(&mut self, expr: &ast::Expr) -> ExprId {
        let range = expr.syntax().text_range();
        match expr {
            ast::Expr::Literal(e) => {
                let text = e.syntax().text().to_string();
                // The one literal that is not a value of its own: a decimal is
                // a call, desugared here so nothing downstream has a case.
                if e.syntax().first_token().is_some_and(|t| t.kind() == khora_syntax::SyntaxKind::DECIMAL_LIT) {
                    return self.lower_decimal(&text, range);
                }
                // Either delimiter interpolates. A reader who has written
                // `"${name}"` will write it in a backtick literal too and be
                // right, and one string with two escaping rules is worse than
                // one rule.
                let quoted = text.starts_with('"') || text.starts_with('`');
                if quoted && has_interpolation(&text) {
                    return self.lower_interpolation(&text, range);
                }
                match literal_of(e.syntax()) {
                    Some(lit) => self.add_expr(Expr::Literal(lit), range),
                    None => self.add_expr(Expr::Missing, range),
                }
            }
            ast::Expr::Path(e) => self.lower_path_expr(e, range),
            ast::Expr::Block(b) => self.lower_block(b),
            ast::Expr::Paren(e) => match e.syntax().children().find_map(ast::Expr::cast) {
                Some(inner) => self.lower_expr(&inner),
                None => self.add_expr(Expr::Missing, range),
            },
            ast::Expr::Unit(_) => self.add_expr(Expr::Unit, range),
            ast::Expr::Field(e) => {
                let name = e.field().and_then(|f| f.ident()).unwrap_or_default();
                let base = match e.base() {
                    Some(b) => {
                        let called = e.syntax().parent().is_some_and(|p| {
                            matches!(p.kind(), khora_syntax::SyntaxKind::CALL_EXPR | khora_syntax::SyntaxKind::PIPE_EXPR)
                        });
                        self.lower_receiver(&b, &name, called)
                    }
                    None => self.add_expr(Expr::Missing, range),
                };
                self.add_expr(Expr::Field { base, name }, range)
            }
            ast::Expr::Call(e) => {
                // `struct({ .. })` is not a call that runs; see `schema.rs`.
                if self.is_schema_struct(e.callee().as_ref()) {
                    return self.lower_struct_call(e, range);
                }
                let callee = match e.callee() {
                    Some(c) => self.lower_expr(&c),
                    None => self.add_expr(Expr::Missing, range),
                };
                let items: Vec<_> =
                    e.args().map(|list| list.items().collect()).unwrap_or_default();
                let mut args = Vec::with_capacity(items.len());
                let mut labels = Vec::new();
                for (index, (label, value)) in items.iter().enumerate() {
                    if let Some(l) = label {
                        if let Some(name) = l.name().and_then(|n| n.ident()) {
                            let at = self.shifted(l.syntax().text_range());
                            labels.push((index, name, at));
                        }
                    }
                    args.push(match value {
                        Some(v) => self.lower_expr(v),
                        None => self.add_expr(Expr::Missing, range),
                    });
                }
                let call = self.add_call(Expr::Call { callee, args }, range);
                if !labels.is_empty() {
                    self.body.labels.insert(callee, labels);
                }
                call
            }
            ast::Expr::Pipe(e) => self.lower_pipe(e, range),
            ast::Expr::Flow(e) => self.lower_flow(e, range),
            ast::Expr::Bin(e) => self.lower_binary(e, range),
            ast::Expr::Assign(e) => {
                let target = match e.target() {
                    Some(t) => self.lower_expr(&t),
                    None => self.add_expr(Expr::Missing, range),
                };
                self.check_assignable(target, range);
                let value = match e.value() {
                    Some(v) => self.lower_expr(&v),
                    None => self.add_expr(Expr::Missing, range),
                };
                self.add_expr(Expr::Assign { target, value }, range)
            }
            ast::Expr::Prefix(e) => {
                let op = match e.syntax().first_token().map(|t| t.text().to_string()).as_deref() {
                    Some("-") => UnOp::Neg,
                    _ => UnOp::Not,
                };

                // **`-99.95d` is a decimal literal, minus and all.**
                //
                // A decimal literal is not a value of its own — it desugars to
                // `Decimal::scaled(units, scale)` — so a minus in front of one
                // was an ordinary negation applied to a call, and negation is
                // `Int`, `Float` and the fixed widths. The result was
                //
                //     error: negation: expected `Int`, found `Decimal`
                //     error: this argument: expected `Decimal`, found `Int`
                //
                // for `-99.95d`, while `-99.95` and `-5` compiled in the same
                // program: the one type where a negative number cannot be
                // written is the one for money. Every refund and every credit
                // in somebody's test data was `neg(99.95d)`.
                //
                // Folded into the literal here, which is exactly what the
                // checker already does for a fixed-width integer — `-128` is
                // an `I8` because the minus belongs to the number, not to an
                // operation on it. `Decimal::negate` remains the way to negate
                // a decimal that is not a literal.
                if op == UnOp::Neg {
                    if let Some(operand) = e.operand() {
                        let is_decimal = operand
                            .syntax()
                            .first_token()
                            .is_some_and(|t| t.kind() == khora_syntax::SyntaxKind::DECIMAL_LIT);
                        if is_decimal {
                            let text = operand.syntax().text().to_string();
                            return self.lower_decimal(&format!("-{text}"), range);
                        }
                    }
                }

                let operand = match e.operand() {
                    Some(o) => self.lower_expr(&o),
                    None => self.add_expr(Expr::Missing, range),
                };
                self.add_expr(Expr::Unary { op, operand }, range)
            }
            ast::Expr::If(e) => {
                let condition = match e.condition() {
                    Some(c) => self.lower_expr(&c),
                    None => self.add_expr(Expr::Missing, range),
                };
                let then_branch = match e.then_branch() {
                    Some(b) => self.lower_block(&b),
                    None => self.add_expr(Expr::Missing, range),
                };
                let else_branch = e.else_branch().map(|b| self.lower_expr(&b));
                self.add_expr(Expr::If { condition, then_branch, else_branch }, range)
            }
            ast::Expr::Match(e) => self.lower_match(e, range),
            ast::Expr::While(e) => {
                let condition = match e.condition() {
                    Some(c) => self.lower_expr(&c),
                    None => self.add_expr(Expr::Missing, range),
                };
                let outer = self.loop_depth;
                self.loop_depth = LoopDepth::Loops(outer.loops() + 1);
                let body = match e.body() {
                    Some(b) => self.lower_block(&b),
                    None => self.add_expr(Expr::Missing, range),
                };
                self.loop_depth = outer;
                self.add_expr(Expr::While { condition, body }, range)
            }
            ast::Expr::Loop(e) => {
                let outer = self.loop_depth;
                self.loop_depth = LoopDepth::Loops(outer.loops() + 1);
                let body = match e.body() {
                    Some(b) => self.lower_block(&b),
                    None => self.add_expr(Expr::Missing, range),
                };
                self.loop_depth = outer;
                self.add_expr(Expr::Loop { body }, range)
            }
            ast::Expr::Break(e) => {
                self.check_leaves_a_loop("break", range);
                let value = e.value().map(|v| self.lower_expr(&v));
                self.add_expr(Expr::Break(value), range)
            }
            ast::Expr::Continue(_) => {
                self.check_leaves_a_loop("continue", range);
                self.add_expr(Expr::Continue, range)
            }
            ast::Expr::Return(e) => {
                let value = e.value().map(|v| self.lower_expr(&v));
                self.add_expr(Expr::Return(value), range)
            }
            ast::Expr::List(e) => {
                if e.has_element_forms() {
                    return self.lower_list_with_forms(e, range);
                }
                let items = e.syntax().children().filter_map(ast::Expr::cast).collect::<Vec<_>>();
                let ids: Vec<ExprId> = items.iter().map(|i| self.lower_expr(i)).collect();
                self.note_element_ifs(&ids);
                self.lower_list(ids, range)
            }
            ast::Expr::Tuple(e) => {
                let items = e.syntax().children().filter_map(ast::Expr::cast).collect::<Vec<_>>();
                let ids = items.iter().map(|i| self.lower_expr(i)).collect();
                self.add_expr(Expr::Tuple(ids), range)
            }
            ast::Expr::Placeholder(_) => {
                self.error("`_` is only meaningful in a pipeline stage", range);
                self.add_expr(Expr::Missing, range)
            }
            // Outside the phase 2 subset. Named individually so a later phase
            // can find every site.
            ast::Expr::For(e) => self.lower_for(e, range),
            ast::Expr::Lambda(e) => self.lower_lambda(e, range),
            ast::Expr::Record(e) => {
                let base = e
                    .base()
                    .and_then(|b| b.value())
                    .map(|value| self.lower_expr(&value));
                let fields = self.lower_record_fields(e);
                self.add_expr(Expr::Record { owner: None, fields, base }, range)
            }
            ast::Expr::Raise(e) => {
                let error = match e.value() {
                    Some(v) => self.lower_expr(&v),
                    None => self.add_expr(Expr::Missing, range),
                };
                self.add_expr(Expr::Raise(error), range)
            }
            ast::Expr::Try(e) => {
                let inner = match e.operand() {
                    Some(v) => self.lower_expr(&v),
                    None => self.add_expr(Expr::Missing, range),
                };
                self.add_expr(Expr::Try(inner), range)
            }
            // `handler for Ledger { .. }` is a record literal whose type the
            // syntax names. Nothing about it is special at runtime: it builds
            // the same object a bare literal would.
            ast::Expr::Handler(e) => {
                let owner = e.effect().map(|p| p.text_path());
                let fields = e
                    .operations()
                    .map(|r| self.lower_record_fields(&r))
                    .unwrap_or_default();
                // A handler names its effect, so there is nothing for a
                // base to mean: every operation has to be given.
                self.add_expr(Expr::Record { owner, fields, base: None }, range)
            }
            ast::Expr::Catch(e) => {
                let inner = match e.operand() {
                    Some(inner) => self.lower_expr(&inner),
                    None => self.add_expr(Expr::Missing, range),
                };
                let arms = self.lower_arms(e.arms(), range);
                self.add_expr(Expr::Catch { inner, arms }, range)
            }
            // `with { ledger: h } { body }` and `body with { ledger: h }`
            // are one thing: a region in which the labels are bound. That is
            // an ordinary block of `let`s, which is why installation needs no
            // runtime of its own and why an inner `with` shadows an outer one.
            ast::Expr::With(e) => {
                let body = e.body();
                // `expr with Mock` names a context, the same as the block form
                // does — and `expr with Mock { ai: stub }` names one *and*
                // overrides part of it. The context's bindings come first and
                // the written ones after, so the ordinary rule decides: later
                // shadows earlier, exactly as it does inside one row.
                let contexts: Vec<ast::Path> = e.contexts().collect();
                let (mut row, by_type) = self.installed_paths(contexts.into_iter());
                row.extend(fields_of(e.row().as_ref()));
                self.lower_installation(row, by_type, body.as_ref(), range)
            }
            // The same as the postfix form: a context's bindings, then the
            // written ones after them, so a written binding replaces the
            // context's and the ordinary order rule decides the rest. Taking
            // the row only when no context was named dropped every written
            // binding of `with Mock { ai: stub } { .. }` without a word: the
            // context's handler ran in place of the override.
            ast::Expr::WithBlock(e) => {
                let body = e.body().map(ast::Expr::Block);
                let contexts: Vec<ast::Path> = e.contexts().collect();
                let (mut row, by_type) = self.installed_paths(contexts.into_iter());
                row.extend(fields_of(e.row().as_ref()));
                self.lower_installation(row, by_type, body.as_ref(), range)
            }
        }
    }

    pub(super) fn lower_path_expr(&mut self, e: &ast::PathExpr, range: TextRange) -> ExprId {
        let segments: Vec<String> = e
            .syntax()
            .children()
            .find_map(ast::Path::cast)
            .map(|p| p.segments().filter_map(|s| s.ident()).collect())
            .unwrap_or_default();
        self.lower_segments(segments, range)
    }

    /// The same resolution, from a bare `Path` rather than a `PathExpr`.
    ///
    /// `with MyDatabase { .. }` has only the path — the grammar puts no
    /// expression around it — and installing a handler value has to resolve
    /// that name exactly as any other mention of it would.
    pub(super) fn lower_path(&mut self, path: &ast::Path, range: TextRange) -> ExprId {
        let segments: Vec<String> =
            path.segments().filter_map(|s| s.ident()).collect();
        self.lower_segments(segments, range)
    }

    /// The base of a `x.field` or `x.method(..)`, which is resolved slightly
    /// differently inside a lambda.
    ///
    /// **A capability a lambda requires shadows a top-level name, because it is
    /// morally the lambda's parameter.** `std::core` exports a function called
    /// `nursery` *and* the conventional label for the capability is `nursery`,
    /// so the idiomatic call collides with itself:
    ///
    /// ```khora
    /// import std::core::{nursery};
    /// nursery(fn () => nursery.adopt(f))
    /// ```
    ///
    /// resolved the receiver to the imported function and reported
    /// `` `(() -> _ with { nursery: Nursery, | _ } ..) -> _ ..` has no method
    /// `adopt` ``, which is a true sentence nobody can act on.
    ///
    /// A parameter shadows an import everywhere else in the language and this
    /// is the same rule, applied where the parameter is not written down. Only
    /// a *receiver* — `x.f`, not `x` alone — because a bare name inside a
    /// lambda is usually a function being called, and only when nothing nearer
    /// answers to it: a local, a capture and a module constant all win, in that
    /// order, exactly as before.
    ///
    /// A receiver whose name is a top-level function is never meaningful
    /// otherwise. Khora's functions have no methods.
    ///
    /// `operation` is the `f`, and `called` whether it is called: what a name
    /// that resolves to nothing was asked to do says which effect it was
    /// meant to be. See [`crate::unasked`].
    fn lower_receiver(&mut self, e: &ast::Expr, operation: &str, called: bool) -> ExprId {
        let ast::Expr::Path(path) = e else { return self.lower_expr(e) };
        let range = e.syntax().text_range();
        let before = self.body.unresolved.len();
        if self.lambdas.is_empty() {
            let lowered = self.lower_expr(e);
            if let Some((mention, _, _)) = self.body.unresolved.get_mut(before) {
                mention.receiver = Some(crate::Receiver { operations: vec![operation.to_string()], called });
            }
            return lowered;
        }
        let segments: Vec<String> = path
            .syntax()
            .children()
            .find_map(ast::Path::cast)
            .map(|p| p.segments().filter_map(|s| s.ident()).collect())
            .unwrap_or_default();
        let [only] = segments.as_slice() else { return self.lower_expr(e) };

        let nearer = self.lookup(only).is_some()
            || self.is_own_lambda(only)
            || self.is_enclosing_lambda(only)
            || self.constants.iter().any(|(name, _)| name == only)
            // A constant has fields and methods, wherever it is declared; a
            // function, which is what else a file imports, has neither.
            || self.is_imported_const(only)
            // A name a failed import asked for is that import's, not a
            // capability this closure needs: inventing one made the checker
            // say it could not find it, after the import had. `lower_expr`
            // reaches the poison check in `lower_segments`, behind the
            // file's own declarations, which still win.
            || self.scope.is_poisoned(only);
        if nearer {
            return self.lower_expr(e);
        }

        let named = self.invented_capability(only, range);
        // Not in a constant's initializer, which has no signature to add a
        // `with` to: the function that mentions it is not what lacks one.
        let open = self.lambda_evidence.last().filter(|_| self.expanding.is_empty());
        if let Some((_, pat)) = open.and_then(|open| open.iter().find(|(l, _)| l == only)) {
            let asked = self.body.receivers.entry(*pat).or_insert(crate::Receiver { operations: Vec::new(), called });
            asked.operations.push(operation.to_string());
        }
        named
    }

    /// Whether `name` is a constant, of this file or imported.
    fn is_constant(&self, name: &str) -> bool {
        self.constants.iter().any(|(constant, _)| constant == name) || self.is_imported_const(name)
    }

    /// Whether `name` is a constant this file imported.
    fn is_imported_const(&self, name: &str) -> bool {
        self.map.item(name).is_none()
            && matches!(
                self.scope.get(name),
                Some(crate::Resolution::Item { kind: crate::ItemKind::Const, .. })
            )
    }

    /// The local standing for a capability this lambda takes as evidence.
    ///
    /// Reuses the one an earlier mention invented, and that is the whole of
    /// the function. `declare` files a name in the innermost lexical scope, so
    /// a first mention inside a nested block left scope with that block, the
    /// next mention looked it up and found nothing, and the lambda came out
    /// with two evidence entries for one capability object -- which the frame
    /// then released twice:
    ///
    /// ```text
    /// nursery(fn () => {
    ///   { nursery.adopt(Fiber::spawn(..)); };
    ///   nursery.adopt(Fiber::spawn(..));
    /// });
    /// ```
    ///
    /// A hundred percent `drop of an object whose refcount is already zero`,
    /// debug and release. The nested block never had to run: `if false { .. }`
    /// crashed too, because inventing the binding is something lowering does
    /// and lowering visits both arms. Two mentions in the *same* scope were
    /// always fine, which is why "spawn consumers, then spawn producers" was
    /// the shape that found it.
    fn invented_capability(&mut self, label: &str, range: TextRange) -> ExprId {
        let known = self.lambda_evidence.last().and_then(|open| {
            let (_, pat) = open.iter().find(|(l, _)| l == label)?;
            match self.body.pat(*pat) {
                Pat::Bind(local) => Some(*local),
                _ => None,
            }
        });
        if let Some(local) = known {
            return self.add_expr(Expr::Local(local), range);
        }
        // Asked before the binding exists, so the name does not suggest
        // itself. Only a local counts against a capability, as at the top
        // level; a constant is kept apart, for a name that is not one.
        let nearest = self.nearest_name(label);
        let constant = nearest.clone().filter(|n| !self.is_local(n) && self.is_constant(n));
        let near = nearest.filter(|n| self.is_local(n));
        let local = self.declare(label.to_string(), false, range);
        let pat = self.add_pat(Pat::Bind(local), range);
        if let Some(near) = near {
            self.body.near_names.insert(pat, near);
        }
        if let Some(constant) = constant {
            self.body.near_constants.insert(pat, constant);
        }
        if let Some(binding) = self.bound_before(label) {
            self.body.bound_later.insert(pat, binding);
        }
        if let Some(open) = self.lambda_evidence.last_mut() {
            open.push((label.to_string(), pat));
        }
        self.add_expr(Expr::Local(local), range)
    }

    /// The `with` binding whose value is being lowered, when its `with`
    /// binds `label` after it; innermost first. See `Ctx::binding`.
    fn bound_before(&self, label: &str) -> Option<String> {
        self.binding
            .iter()
            .rev()
            .find(|(_, later)| later.iter().any(|l| l == label))
            .map(|(binding, _)| binding.clone())
    }

    /// Records which of a literal's elements are `if` expressions. See
    /// [`Body::element_ifs`].
    pub(super) fn note_element_ifs(&mut self, elements: &[ExprId]) {
        for &id in elements {
            if matches!(self.body.expr(id), Expr::If { .. }) {
                self.body.element_ifs.insert(id);
            }
        }
    }

    /// Reports a `break` or `continue` with no loop of its own to leave.
    fn check_leaves_a_loop(&mut self, keyword: &str, range: TextRange) {
        match self.loop_depth {
            LoopDepth::Loops(0) => self.error(format!("`{keyword}` outside a loop"), range),
            LoopDepth::Loops(_) => {}
            LoopDepth::InElement => self.error(
                format!(
                    "`{keyword}`: a `for` inside `[..]` makes elements and cannot be left early; \
                     filter with `if` or use a `for` statement"
                ),
                range,
            ),
        }
    }

    pub(super) fn lower_segments(&mut self, segments: Vec<String>, range: TextRange) -> ExprId {
        // A bare name is a local first — shadowing is what people expect.
        if let [only] = segments.as_slice() {
            if let Some(local) = self.lookup(only) {
                return self.add_expr(Expr::Local(local), range);
            }
            if self.is_own_lambda(only) {
                return self.add_expr(Expr::LambdaSelf, range);
            }
            if self.is_enclosing_lambda(only) {
                // Reaching an *outer* lambda from an inner one would capture
                // it, and a closure that holds another closure holding it is a
                // cycle. Named functions have no closure object, so recursion
                // through one costs nothing.
                self.error(
                    format!(
                        "`{only}` is a closure being defined further out; only a closure's own \
                         name is in scope inside it. Use a named `fn` for mutual recursion"
                    ),
                    range,
                );
                return self.add_expr(Expr::Unresolved(only.clone()), range);
            }
            // A module-level `let` is a constant, so a mention of one *is* its
            // initializer. Checked before the item table, because the item is
            // only there to make the name resolve and to catch duplicates —
            // there is no function to call and no global to load.
            if let Some(expanded) = self.expand_constant(only, range) {
                return expanded;
            }
            // **A constructor named after its own type**, which is what
            // `type UserId = Int;` has: `UserId(7)` is one segment, because
            // there is no case to name apart from the type itself.
            //
            // Before the item table, because the item is the *type* and a type
            // is not a value — a bare `UserId` in expression position can only
            // be the constructor. Only a newtype has one of these: a record
            // declares no case, and a variant's cases have names of their own.
            // Its own declarations first, then what it imported: a local
            // `Money` shadows an imported one, which is what shadowing means.
            // **The imported half was missing entirely**, which is why
            // `Money(499)` failed in every file except the one declaring
            // `Money` -- the guard never fired, the name fell through to the
            // item table as a *type*, and a type is not callable.
            if let Some(variant) = self
                .map
                .variants_of(only)
                .chain(self.scope.variants_of(only))
                .find(|v| v.name == v.type_name)
                .cloned()
            {
                return self.add_expr(
                    Expr::Path(crate::Resolution::Variant {
                        // **The module that declares the type, not this one.**
                        // Stamping the current module here is what made
                        // `Money(499)` fail everywhere except the file that
                        // declared `Money`: the resolution claimed a `Money`
                        // declared *here*, no such type existed, and the
                        // inference variable was left for the "never worked
                        // out" audit to report. `Money::Money(499)` worked
                        // because the two-segment path carries the module it
                        // found. Same reasoning as errata 46, which fixed the
                        // pattern side and left this one.
                        module: self.home_of_type(only),
                        type_name: variant.type_name,
                        name: variant.name,
                    }),
                    range,
                );
            }
            if let Some(item) = self.map.item(only) {
                return self.add_expr(
                    Expr::Path(crate::Resolution::Item {
                        module: self
                            .map
                            .module
                            .clone()
                            .unwrap_or_else(|| crate::ModulePath::new(vec![])),
                        name: item.name.clone(),
                        kind: item.kind,
                    }),
                    range,
                );
            }
            if let Some(resolution) = self.scope.get(only) {
                let named = self.add_expr(Expr::Path(resolution.clone()), range);
                // **Another module's constant is called, not inlined.** Its
                // initializer's names are the other file's, and this one has
                // no way to read them. It costs a call per mention, where a
                // mention in the constant's own file costs a copy; both make
                // the value afresh each time. See `const_bodies`.
                if self.is_imported_const(only) {
                    return self.add_call(Expr::Call { callee: named, args: Vec::new() }, range);
                }
                return named;
            }
            if self.scope.is_poisoned(only) {
                return self.add_expr(Expr::Unresolved(only.clone()), range);
            }
            // `Int`, or this function's own `A`: found, and no value. "Cannot
            // find `Int` in this scope" is false, and sends the reader to look
            // for an import that does not exist.
            if crate::is_builtin_type(only) || self.generics.iter().any(|g| g == only) {
                self.error(format!("`{only}` is a type, not a value"), range);
                return self.add_expr(Expr::Unresolved(only.clone()), range);
            }
            // **A name a lambda cannot resolve may be a capability it
            // requires.**
            //
            // `capability-passing.md`'s rule is "resolve a capability lexically
            // if you can, and require it if you cannot", and a lambda could
            // already require one it never *mentioned* — a call inside it
            // carries the row. What it could not do was name one:
            //
            //     nursery(fn () => nursery.adopt(f))
            //
            // read `nursery` as the top-level function and failed somewhere
            // confusing, so every group of children needed a named function to
            // hold the label. Three in one program existed for no other reason.
            //
            // The objection on record was that inventing a binding for any
            // unresolved name turns a typo into a capability requirement and
            // loses "cannot find `x` in this scope". So the binding is invented
            // and the **error is deferred**: the checker knows the lambda's
            // expected row and reports exactly this message for a label that
            // row does not name. It moves rather than disappearing.
            //
            // Only inside a lambda. At the top level of a function there is no
            // row to be resolved against later, so an unresolved name is what
            // it has always been.
            if !self.lambdas.is_empty() {
                return self.invented_capability(only, range);
            }
            // Bound by the `with` this value is being made for, after it.
            // Not a typo and not a missing `with`: the order.
            if let Some(binding) = self.bound_before(only) {
                self.error(crate::bound_later(&binding, std::slice::from_ref(only)), range);
                return self.add_expr(Expr::Unresolved(only.clone()), range);
            }
            let near = self.nearest_name(only);
            let message = match &near {
                Some(near) => {
                    format!("cannot find `{only}` in this scope; did you mean `{near}`?")
                }
                None => format!("cannot find `{only}` in this scope"),
            };
            // A name with a close *local* in reach is a typo of it first:
            // `log` beside a local `logs` meant `logs`, and calling it a
            // capability would throw the right answer away. A close function
            // or type is not -- `clock` beside the type `Clock` is the case
            // that was always wrong -- so only a local keeps "did you mean".
            let typo = near.as_deref().is_some_and(|n| self.is_local(n));
            // Not inside a constant's initializer: a constant has no `with`
            // clause to add and is not installed anywhere, so neither spelling
            // the capability message offers would compile there.
            let in_constant = !self.expanding.is_empty();
            let meant = Meant::Name { near_local: near.clone().filter(|_| typo) };
            self.body.importable.push((only.clone(), self.body.errors.len(), meant));
            // A local that is itself a capability is what a name close to it
            // meant, whatever effects there are.
            let of_a_capability = typo && self.in_scope.iter().any(|(label, _)| Some(label) == near.as_ref());
            if only.starts_with(|c: char| c.is_lowercase()) && !of_a_capability && !in_constant {
                let site = self.site;
                let near_constant = near.as_deref().is_some_and(|n| self.is_constant(n));
                let mention = crate::Mention { label: only.clone(), receiver: None, near_local: typo, near_constant };
                self.body.unresolved.push((mention, self.body.errors.len(), site));
            }
            self.error(message, range);
            return self.add_expr(Expr::Unresolved(only.clone()), range);
        }

        // `F::pure` or `Applicative::pure`. Checked before module paths
        // because a type parameter in scope, or a trait declared here, is a
        // more specific reading than a module that happens to share the name.
        if let [owner, name] = segments.as_slice() {
            let is_param = self.generics.iter().any(|g| g == owner);
            let is_trait =
                self.map.item(owner).is_some_and(|i| i.kind == crate::ItemKind::Trait);
            if is_param || is_trait {
                return self.add_expr(
                    Expr::Path(crate::Resolution::TraitItem {
                        owner: owner.clone(),
                        name: name.clone(),
                    }),
                    range,
                );
            }
        }

        // A `::` path names a constructor or an item in another module.
        if let [type_name, case] = segments.as_slice() {
            if let Some(v) = self
                .map
                .variants_of(type_name)
                .chain(self.scope.variants_of(type_name))
                .find(|v| &v.name == case)
            {
                return self.add_expr(
                    Expr::Path(crate::Resolution::Variant {
                        module: self.home_of_type(type_name),
                        type_name: v.type_name.clone(),
                        name: v.name.clone(),
                    }),
                    range,
                );
            }
        }

        // A function the type declares for itself: `User::new()`. After the
        // constructors, so `Option::Some` still means the constructor even if
        // an `impl Option` happens to declare a `Some`. Which function it is
        // stays the checker's question, exactly as for `Applicative::pure` —
        // hence the same resolution.
        if let [owner, name] = segments.as_slice() {
            // An `effect` names a type too — the type of its handlers — so
            // `Scope::root()` reads the same way `Router::new()` does.
            //
            // **And a trait, so `Ord::cmp(a, b)` resolves.** It did not: the
            // owner of a `::` path had to be a type, so `std::core` could
            // write `Eq::eq(head, wanted)` — the trait is declared in that
            // file, and a declared trait *is* an item there — while a module
            // that imported `Ord` was told it could not resolve `Ord::cmp`.
            // The same call, refused for being one file further away.
            //
            // Which function it is stays the checker's question either way:
            // `Resolution::TraitItem` carries the owner as written, and
            // `calls.rs` looks for an impl and then for a trait of that name.
            let is_type = |kind: crate::ItemKind| {
                matches!(
                    kind,
                    crate::ItemKind::Type | crate::ItemKind::Effect | crate::ItemKind::Trait
                )
            };
            let declared_here = self.map.item(owner).is_some_and(|i| is_type(i.kind))
                || crate::BUILTIN_TYPES.contains(&owner.as_str());
            let imported = matches!(
                self.scope.get(owner),
                Some(crate::Resolution::Item { kind, .. }) if is_type(*kind)
            );
            if declared_here || imported {
                return self.add_expr(
                    Expr::Path(crate::Resolution::TraitItem {
                        owner: owner.clone(),
                        name: name.clone(),
                    }),
                    range,
                );
            }
        }

        // A path through a name an import failed to bring in: the import has
        // been told, and this has nothing to add. See `FileScope::poisoned`.
        if segments.first().is_some_and(|first| self.scope.is_poisoned(first)) {
            return self.add_expr(Expr::Unresolved(segments.join("::")), range);
        }

        // `List::empty()` with no `List`: the type is what to import. Not
        // where the name is here and is something else, which no import mends.
        if let [owner, _] = segments.as_slice() {
            if self.map.item(owner).is_none() && self.scope.get(owner).is_none() {
                self.body.importable.push((owner.clone(), self.body.errors.len(), Meant::Owner));
            }
        }
        self.error(
            format!("cannot resolve `{}` in this scope", segments.join("::")),
            range,
        );
        self.add_expr(Expr::Unresolved(segments.join("::")), range)
    }

    /// The labeled expressions of a record literal.
    pub(super) fn lower_record_fields(&mut self, e: &ast::RecordExpr) -> Vec<(String, ExprId)> {
        e.fields()
            .filter_map(|f| {
                let label = f.name()?.ident()?;
                let range = f.syntax().text_range();
                let value = match f.value() {
                    Some(v) => self.lower_expr(&v),
                    None => self.add_expr(Expr::Missing, range),
                };
                Some((label, value))
            })
            .collect()
    }

    pub(super) fn check_assignable(&mut self, target: ExprId, range: TextRange) {
        match self.body.exprs[target.index()] {
            Expr::Local(local) => {
                // A capture is a copy, so writing to it would change the
                // closure's own copy and nothing else — silently, which is the
                // worst way for it to behave. Saying so is better than either
                // lying or quietly promoting the capture to a shared cell.
                if self.is_captured(local) {
                    let name = self.body.locals[local.index()].name.clone();
                    self.error(
                        format!(
                            "cannot assign to `{name}` inside a closure: it is captured by \
                             value, so the assignment would not be visible outside"
                        ),
                        range,
                    );
                    return;
                }
                let local = &self.body.locals[local.index()];
                if !local.is_mut {
                    let name = local.name.clone();
                    self.error(
                        format!("cannot assign to `{name}`, which is not declared `mut`"),
                        range,
                    );
                }
            }
            Expr::Field { .. } => {}
            Expr::Missing => {}
            _ => self.error("this expression cannot be assigned to", range),
        }
    }

    pub(super) fn lower_binary(&mut self, e: &ast::BinExpr, range: TextRange) -> ExprId {
        let op = e.op().and_then(|t| BinOp::from_token(t.text()));
        let lhs = match e.lhs() {
            Some(l) => self.lower_expr(&l),
            None => self.add_expr(Expr::Missing, range),
        };
        let rhs = match e.rhs() {
            Some(r) => self.lower_expr(&r),
            None => self.add_expr(Expr::Missing, range),
        };
        match op {
            Some(op) => self.add_expr(Expr::Binary { op, lhs, rhs }, range),
            None => self.add_expr(Expr::Missing, range),
        }
    }

    /// `x |> f(a)` becomes `f(x, a)`; `x |> f(_, a)` becomes `f(x, a)` with the
    /// placeholder taking the piped value instead of the leading position.
    ///
    /// The pipeline exists only in the syntax; nothing downstream needs to know
    /// a call was written this way.
    pub(super) fn lower_pipe(&mut self, e: &ast::PipeExpr, range: TextRange) -> ExprId {
        let piped = match e.lhs() {
            Some(l) => self.lower_expr(&l),
            None => self.add_expr(Expr::Missing, range),
        };

        let Some(rhs) = e.rhs() else {
            return self.add_expr(Expr::Missing, range);
        };

        self.pipe_into(piped, &rhs, range)
    }

    /// One pipeline stage, over a value that is already lowered.
    ///
    /// Split out of [`Self::lower_pipe`] for the flow operator, whose first
    /// stage pipes from a parameter the source never wrote. **Sharing this
    /// function is what makes `||> a |> b` and `fn x => x |> a |> b` the same
    /// program** rather than two things that happen to agree today: call
    /// insertion, the `_` placeholder, and where a `!` ends up are decided
    /// here, once.
    pub(super) fn pipe_into(
        &mut self,
        piped: ExprId,
        rhs: &ast::Expr,
        range: TextRange,
    ) -> ExprId {
        let rhs = rhs.clone();

        // `x |> f(y)!` means `f(x, y)!`. The other reading — `x |> (f(y)!)` —
        // is never meaningful: `f(y)` on the right of a pipe is a call with a
        // hole in it, so a `!` there has nothing to mark. Unwrapping the mark
        // here and putting it back around the finished call is what the reader
        // means and is where the branch actually belongs.
        let (rhs, marked) = match &rhs {
            ast::Expr::Try(t) => match t.operand() {
                Some(inner) => (inner, true),
                None => (rhs, false),
            },
            _ => (rhs, false),
        };
        let mark = |ctx: &mut Self, call: ExprId| {
            if marked { ctx.add_expr(Expr::Try(call), range) } else { call }
        };

        match &rhs {
            ast::Expr::Call(call) => {
                // A pipeline builds its own call, so the `struct` rewrite in
                // `lower_expr` never sees it; what it would have refused, this
                // refuses the same way.
                if self.is_schema_struct(call.callee().as_ref()) {
                    return self.refuse_struct(
                        "`struct` takes a record literal with one schema per field, such as \
                         `struct({ host: string(), port: int() })`, and cannot be piped into",
                        rhs.syntax().text_range(),
                    );
                }
                let callee = match call.callee() {
                    Some(c) => self.lower_expr(&c),
                    None => self.add_expr(Expr::Missing, range),
                };

                let written: Vec<ast::Expr> =
                    call.args().map(|l| l.args().collect()).unwrap_or_default();
                // Labels by position *in the finished call*: the piped value
                // takes slot 0, or the placeholder's slot.
                let written_labels: Vec<Option<(String, TextRange)>> = call
                    .args()
                    .map(|l| {
                        l.items()
                            .filter(|(_, v)| v.is_some())
                            .map(|(label, _)| {
                                label.and_then(|l| {
                                    let name = l.name().and_then(|n| n.ident())?;
                                    Some((name, self.shifted(l.syntax().text_range())))
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let placeholders: Vec<usize> = written
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| matches!(a, ast::Expr::Placeholder(_)))
                    .map(|(i, _)| i)
                    .collect();

                if placeholders.len() > 1 {
                    self.error(
                        "a pipeline stage may use `_` at most once".to_string(),
                        rhs.syntax().text_range(),
                    );
                }

                let mut args = Vec::with_capacity(written.len() + 1);
                if placeholders.is_empty() {
                    args.push(piped);
                    for a in &written {
                        let id = self.lower_expr(a);
                        args.push(id);
                    }
                } else {
                    let first = placeholders[0];
                    for (i, a) in written.iter().enumerate() {
                        if i == first {
                            args.push(piped);
                        } else {
                            let id = self.lower_expr(a);
                            args.push(id);
                        }
                    }
                }
                let shift = usize::from(placeholders.is_empty());
                let labels: Vec<(usize, String, TextRange)> = written_labels
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, l)| l.map(|(name, at)| (i + shift, name, at)))
                    .collect();
                if !labels.is_empty() {
                    self.body.labels.insert(callee, labels);
                }
                let call = self.add_call(Expr::Call { callee, args }, range);
                mark(self, call)
            }
            // `x |> f` is `f(x)`.
            _ => {
                if self.is_schema_struct(Some(&rhs)) {
                    return self.refuse_struct(
                        "`struct` takes a record literal with one schema per field, such as \
                         `struct({ host: string(), port: int() })`, and cannot be piped into",
                        rhs.syntax().text_range(),
                    );
                }
                let callee = self.lower_expr(&rhs);
                let call = self.add_call(Expr::Call { callee, args: vec![piped] }, range);
                mark(self, call)
            }
        }
    }
}
