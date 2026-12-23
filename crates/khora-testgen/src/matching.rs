//! Random `match`es whose right answers are known by brute force.
//!
//! **What this is for: a `match` accepted as exhaustive that is not.** That
//! program builds, and stops when the missing value arrives. The opposite, a
//! complete `match` refused, is a nuisance somebody reports; this one nobody
//! sees until it happens. The checker answers with an algorithm over a matrix
//! of patterns, and an algorithm cannot be its own second opinion, so a
//! [`Case`] answers the same questions by trying every value of the type.
//!
//! The types are small enough to enumerate, with two stand-ins:
//!
//! * `Int` and `String` are the three values patterns may name and one they
//!   never do, which speaks for all the rest.
//! * `Chain` contains itself. Values go one link further than any pattern
//!   looks ([`CHAIN_DEPTH`]).
//!
//! # What it does not generate
//!
//! `Char`, `Float` and the fixed-width integers, whose literals the checker
//! treats as it does `Int`'s; guards that read what the pattern bound (every
//! guard is a parameter, tried both ways); `catch` arms, which reach the same
//! algorithm by another door; and two types of one name.
//!
//! # Patterns that do not fit
//!
//! A [`Lone`] is one pattern against one value, in a `match` or a `let`, and
//! often a pattern the value's type has no room for: a literal of another
//! type, a case with a field too many. `khora check` accepted several of
//! those and the code generator panicked on them, so whether each is a
//! program is known here too, for both to be held to.

use crate::entropy::Entropy;

/// How many `Link`s a pattern may look through.
const CHAIN_DEPTH: usize = 3;

/// The declarations every generated function needs.
pub const DECLARATIONS: &str = "\
type Maybe<A> = | Some(v: A) | None;
type Either<A, B> = | Left(l: A) | Right(r: B);
type Color = | Red | Green | Blue;
type Tree<A> = | Leaf | One(a: A) | Two(a: A, b: Bool);
type Rec<A, B> = { first: A, second: B };
type Id = Int;
type Sole = | Only;
type Chain = | End | Link(on: Bool, rest: Chain);
";

/// A type a generated `match` is over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Bool,
    Int,
    Str,
    Color,
    Id,
    Sole,
    Chain,
    Maybe(Box<Ty>),
    Either(Box<Ty>, Box<Ty>),
    Tree(Box<Ty>),
    Rec(Box<Ty>, Box<Ty>),
    Tuple(Vec<Ty>),
}

/// How a constructor is written, in a pattern and in a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// `Maybe::Some(a)`, or `Color::Red` with nothing in it.
    Case(&'static str),
    /// `Id(a)`: a newtype's one case, named as its type is.
    Newtype,
    /// `Rec { first: a, second: b }`; a value is written without the name.
    Record,
    Tuple,
    Literal,
}

/// One way a value of a type can be built.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Built {
    /// `Some`, `true`, `0`: unique within its type, which is all that is asked.
    name: &'static str,
    shape: Shape,
    fields: Vec<Ty>,
}

/// The one `Int` and the one `String` no pattern names.
const OTHER: [&str; 2] = ["7", "\"other\""];

impl Ty {
    /// Every constructor, or for `Int` and `String` the values standing in for
    /// theirs.
    fn built(&self) -> Vec<Built> {
        let plain = |shape: Shape, name: &'static str| Built { name, shape, fields: Vec::new() };
        let case = |owner: &'static str, name: &'static str, fields: Vec<Ty>| Built {
            name,
            shape: Shape::Case(owner),
            fields,
        };
        match self {
            Ty::Bool => vec![plain(Shape::Literal, "true"), plain(Shape::Literal, "false")],
            Ty::Int => ["0", "1", "2", OTHER[0]].map(|n| plain(Shape::Literal, n)).into(),
            Ty::Str => ["\"a\"", "\"b\"", "\"\"", OTHER[1]].map(|n| plain(Shape::Literal, n)).into(),
            Ty::Color => ["Red", "Green", "Blue"].map(|n| case("Color", n, Vec::new())).into(),
            Ty::Id => vec![Built { name: "Id", shape: Shape::Newtype, fields: vec![Ty::Int] }],
            Ty::Sole => vec![case("Sole", "Only", Vec::new())],
            Ty::Chain => vec![
                case("Chain", "End", Vec::new()),
                case("Chain", "Link", vec![Ty::Bool, Ty::Chain]),
            ],
            Ty::Maybe(a) => {
                vec![case("Maybe", "Some", vec![(**a).clone()]), case("Maybe", "None", Vec::new())]
            }
            Ty::Either(a, b) => vec![
                case("Either", "Left", vec![(**a).clone()]),
                case("Either", "Right", vec![(**b).clone()]),
            ],
            Ty::Tree(a) => vec![
                case("Tree", "Leaf", Vec::new()),
                case("Tree", "One", vec![(**a).clone()]),
                case("Tree", "Two", vec![(**a).clone(), Ty::Bool]),
            ],
            Ty::Rec(a, b) => vec![Built {
                name: "Rec",
                shape: Shape::Record,
                fields: vec![(**a).clone(), (**b).clone()],
            }],
            Ty::Tuple(items) => {
                vec![Built { name: "", shape: Shape::Tuple, fields: items.clone() }]
            }
        }
    }

    fn written(&self) -> String {
        match self {
            Ty::Bool => "Bool".into(),
            Ty::Int => "Int".into(),
            Ty::Str => "String".into(),
            Ty::Color => "Color".into(),
            Ty::Id => "Id".into(),
            Ty::Sole => "Sole".into(),
            Ty::Chain => "Chain".into(),
            Ty::Maybe(a) => format!("Maybe<{}>", a.written()),
            Ty::Either(a, b) => format!("Either<{}, {}>", a.written(), b.written()),
            Ty::Tree(a) => format!("Tree<{}>", a.written()),
            Ty::Rec(a, b) => format!("Rec<{}, {}>", a.written(), b.written()),
            Ty::Tuple(items) => {
                let items: Vec<String> = items.iter().map(Ty::written).collect();
                format!("({})", items.join(", "))
            }
        }
    }

    /// Whether a literal can be written somewhere inside, so that no finite
    /// set of patterns names every value.
    fn unbounded(&self) -> bool {
        match self {
            Ty::Int | Ty::Str | Ty::Id => true,
            Ty::Bool | Ty::Color | Ty::Sole | Ty::Chain => false,
            Ty::Maybe(a) | Ty::Tree(a) => a.unbounded(),
            Ty::Either(a, b) | Ty::Rec(a, b) => a.unbounded() || b.unbounded(),
            Ty::Tuple(items) => items.iter().any(Ty::unbounded),
        }
    }

    /// Every value, or `None` for a type with more than `limit`.
    fn values(&self, limit: usize, links: usize) -> Option<Vec<Value>> {
        let mut all = Vec::new();
        for built in self.built() {
            let mut rows: Vec<Vec<Value>> = vec![Vec::new()];
            let mut possible = true;
            for field in &built.fields {
                let links = if *self == Ty::Chain { links + 1 } else { 0 };
                if *field == Ty::Chain && links > CHAIN_DEPTH + 1 {
                    possible = false;
                    break;
                }
                let held = field.values(limit, links)?;
                if rows.len() * held.len() > limit {
                    return None;
                }
                rows = rows
                    .iter()
                    .flat_map(|row| {
                        held.iter().map(move |v| row.iter().cloned().chain([v.clone()]).collect())
                    })
                    .collect();
            }
            if possible {
                all.extend(rows.into_iter().map(|fields| Value { built: built.clone(), fields }));
            }
        }
        (all.len() <= limit).then_some(all)
    }
}

/// A value, as the constructor that made it and what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Value {
    built: Built,
    fields: Vec<Value>,
}

impl Value {
    fn written(&self) -> String {
        let fields: Vec<String> = self.fields.iter().map(Value::written).collect();
        match self.built.shape {
            Shape::Literal => self.built.name.to_string(),
            Shape::Case(owner) if fields.is_empty() => format!("{owner}::{}", self.built.name),
            Shape::Case(owner) => format!("{owner}::{}({})", self.built.name, fields.join(", ")),
            Shape::Newtype => format!("Id({})", fields.join(", ")),
            Shape::Record => format!("{{ first: {}, second: {} }}", fields[0], fields[1]),
            Shape::Tuple => format!("({})", fields.join(", ")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pat {
    /// `_`.
    Any,
    /// `v3`: matches what `_` does.
    Bind,
    Of(Built, Vec<Pat>),
    /// Source for a pattern that fits no value of the type it stands at.
    Wrong(String),
}

impl Pat {
    fn matches(&self, value: &Value) -> bool {
        match self {
            Pat::Any | Pat::Bind => true,
            Pat::Wrong(_) => false,
            Pat::Of(built, fields) => {
                built.name == value.built.name
                    && fields.iter().zip(&value.fields).all(|(p, v)| p.matches(v))
            }
        }
    }

    /// The pattern as source. `names` numbers the bindings, which must differ
    /// within one pattern; `odd` picks among spellings that mean the same.
    fn written(&self, names: &mut usize, odd: &mut Entropy<'_>) -> String {
        let (built, fields) = match self {
            Pat::Any => return "_".into(),
            Pat::Bind => {
                *names += 1;
                return format!("v{names}");
            }
            Pat::Of(built, fields) => (built, fields),
            Pat::Wrong(text) => return text.clone(),
        };
        let parts: Vec<String> = fields.iter().map(|f| f.written(names, odd)).collect();
        match built.shape {
            // The same number in another base is the same pattern.
            Shape::Literal if built.name == "1" && odd.chance(60) => "0x1".into(),
            Shape::Literal => built.name.to_string(),
            Shape::Case(owner) if parts.is_empty() => format!("{owner}::{}", built.name),
            Shape::Case(owner) => format!("{owner}::{}({})", built.name, parts.join(", ")),
            Shape::Newtype => format!("Id({})", parts.join(", ")),
            // By name, so in either order, and a `_` may be left out.
            Shape::Record => {
                let mut named: Vec<String> = ["first", "second"]
                    .iter()
                    .zip(&parts)
                    .filter(|(_, p)| *p != "_" || !odd.chance(120))
                    .map(|(label, p)| format!("{label}: {p}"))
                    .collect();
                if odd.chance(80) {
                    named.reverse();
                }
                format!("Rec {{ {} }}", named.join(", "))
            }
            Shape::Tuple => format!("({})", parts.join(", ")),
        }
    }

    /// Every way to replace one `_` in this pattern by each constructor its
    /// type has: the step that keeps a set of patterns covering what it did.
    fn splits(&self, ty: &Ty, links: usize) -> Vec<Vec<Pat>> {
        match self {
            Pat::Any | Pat::Bind => {
                if *ty == Ty::Chain && links >= CHAIN_DEPTH {
                    return Vec::new();
                }
                let mut each: Vec<Pat> = ty
                    .built()
                    .into_iter()
                    .filter(|b| !OTHER.contains(&b.name))
                    .map(|b| {
                        let fields = vec![Pat::Any; b.fields.len()];
                        Pat::Of(b, fields)
                    })
                    .collect();
                if matches!(ty, Ty::Int | Ty::Str) {
                    each.push(Pat::Any);
                }
                vec![each]
            }
            Pat::Wrong(_) => Vec::new(),
            Pat::Of(built, fields) => {
                let mut all = Vec::new();
                for (i, (field, held)) in fields.iter().zip(&built.fields).enumerate() {
                    let links = if *ty == Ty::Chain { links + 1 } else { 0 };
                    for split in field.splits(held, links) {
                        all.push(
                            split
                                .into_iter()
                                .map(|p| {
                                    let mut fields = fields.clone();
                                    fields[i] = p;
                                    Pat::Of(built.clone(), fields)
                                })
                                .collect(),
                        );
                    }
                }
                all
            }
        }
    }

    /// Turns some of the pattern's parts into `_` or a binding.
    fn blurred(&self, src: &mut Entropy<'_>, odds: u8) -> Pat {
        match self {
            _ if src.chance(odds) => Pat::Any,
            Pat::Any if src.chance(90) => Pat::Bind,
            Pat::Any | Pat::Bind | Pat::Wrong(_) => self.clone(),
            Pat::Of(built, fields) => {
                Pat::Of(built.clone(), fields.iter().map(|f| f.blurred(src, odds)).collect())
            }
        }
    }
}

/// One arm: a pattern, and whether it has a guard.
#[derive(Debug, Clone)]
struct Arm {
    pat: Pat,
    guarded: bool,
    text: String,
}

/// A generated `match`, with every value it could be given.
#[derive(Debug, Clone)]
pub struct Case {
    ty: Ty,
    arms: Vec<Arm>,
    values: Vec<Value>,
}

fn ty(src: &mut Entropy<'_>, depth: usize) -> Ty {
    let leaf = |src: &mut Entropy<'_>| match src.choice(10) {
        0..=2 => Ty::Bool,
        3 | 4 => Ty::Color,
        5 => Ty::Int,
        6 => Ty::Str,
        7 => Ty::Id,
        8 => Ty::Sole,
        _ => Ty::Chain,
    };
    if depth == 0 {
        return leaf(src);
    }
    match src.choice(12) {
        0 => leaf(src),
        1..=4 => Ty::Maybe(Box::new(ty(src, depth - 1))),
        5 | 6 => Ty::Either(Box::new(ty(src, depth - 1)), Box::new(ty(src, depth - 1))),
        7 => Ty::Tree(Box::new(ty(src, depth - 1))),
        8 => Ty::Rec(Box::new(ty(src, depth - 1)), Box::new(ty(src, depth - 1))),
        9 | 10 => Ty::Tuple(vec![ty(src, depth - 1), ty(src, depth - 1)]),
        _ => Ty::Tuple(vec![ty(src, depth - 1), ty(src, depth - 1), ty(src, 0)]),
    }
}

/// A `match` over a type with at most `limit` values.
///
/// **Grown by splitting `_`, then damaged**, rather than drawn arm by arm.
/// Patterns drawn at random are almost never exhaustive, and a generator that
/// only ever produced incomplete matches would pass a checker that refused
/// everything.
pub fn case(src: &mut Entropy<'_>, limit: usize) -> Case {
    let depth = 1 + src.choice(4);
    let mut ty = ty(src, depth);
    // Too big to enumerate: keep one part of it, which is smaller. Ends at a
    // type with no parts, and every one of those is small.
    let values = loop {
        if let Some(values) = ty.values(limit, 0) {
            break values;
        }
        ty = match ty {
            Ty::Maybe(a) | Ty::Tree(a) | Ty::Either(a, _) | Ty::Rec(a, _) => *a,
            Ty::Tuple(items) => items.into_iter().next().unwrap_or(Ty::Bool),
            Ty::Bool | Ty::Int | Ty::Str | Ty::Color | Ty::Id | Ty::Sole | Ty::Chain => Ty::Bool,
        };
    };

    let mut pats = vec![Pat::Any];
    for _ in 0..1 + src.choice(7) {
        let at = src.choice(pats.len());
        let splits = pats[at].splits(&ty, 0);
        if splits.is_empty() {
            continue;
        }
        let split = splits[src.choice(splits.len())].clone();
        if pats.len() + split.len() > 24 {
            break;
        }
        pats.splice(at..=at, split);
    }

    // The damage. Each is absent often enough that a complete match with
    // every arm reachable is an ordinary outcome.
    if src.chance(90) {
        pats.remove(src.choice(pats.len()));
    }
    if src.chance(60) {
        let odds = 1 + src.choice(60) as u8;
        pats = pats.iter().map(|p| p.blurred(src, odds)).collect();
    }
    if src.chance(50) && !pats.is_empty() {
        let copied = pats[src.choice(pats.len())].blurred(src, 20);
        pats.insert(src.choice(pats.len() + 1), copied);
    }
    if src.chance(60) && pats.len() > 1 {
        let (a, b) = (src.choice(pats.len()), src.choice(pats.len()));
        pats.swap(a, b);
    }
    if src.chance(50) || pats.is_empty() {
        pats.push(Pat::Any);
    }
    let guards = src.chance(90);
    let mut arms = Vec::new();
    for pat in pats {
        let guarded = guards && src.chance(70);
        // Some guarded arms are followed by themselves without the guard,
        // which is the shape a guard is usually written in.
        let again = guarded && src.chance(120);
        for guarded in [guarded, false].into_iter().take(1 + usize::from(again)) {
            let text = pat.written(&mut 0, src);
            arms.push(Arm { pat: pat.clone(), guarded, text });
        }
    }
    Case { ty, arms, values }
}

impl Case {
    /// The `match` as a function of its value and of what every guard says,
    /// answering the number of the arm taken.
    pub fn function(&self, name: &str) -> String {
        let mut out = format!("fn {name}(x: {}, g: Bool) -> Int {{\n  match x {{\n", self.ty.written());
        for (i, arm) in self.arms.iter().enumerate() {
            let guard = if arm.guarded { " if g" } else { "" };
            out.push_str(&format!("    {}{guard} => {i},\n", arm.text));
        }
        out.push_str("  }\n}\n");
        out
    }

    fn uncovered(&self) -> impl Iterator<Item = &Value> {
        self.values.iter().filter(|v| !self.arms.iter().any(|a| !a.guarded && a.pat.matches(v)))
    }

    /// Whether every value has an arm that takes it whatever the guards say.
    pub fn is_exhaustive(&self) -> bool {
        self.uncovered().next().is_none()
    }

    /// The arms no value reaches, whatever the guards say.
    pub fn unreachable(&self) -> Vec<usize> {
        let hidden = |i: usize| {
            self.values.iter().filter(|v| self.arms[i].pat.matches(v)).all(|v| {
                self.arms[..i].iter().any(|earlier| !earlier.guarded && earlier.pat.matches(v))
            })
        };
        (0..self.arms.len()).filter(|i| hidden(*i)).collect()
    }

    /// How deep the constructors in the patterns nest, for a report of what
    /// was tried.
    pub fn depth(&self) -> usize {
        fn depth(pat: &Pat) -> usize {
            match pat {
                Pat::Any | Pat::Bind | Pat::Wrong(_) => 0,
                Pat::Of(_, fields) => 1 + fields.iter().map(depth).max().unwrap_or(0),
            }
        }
        self.arms.iter().map(|a| depth(&a.pat)).max().unwrap_or(0)
    }

    /// Checks one pattern a message called not covered.
    ///
    /// Some value it matches has to be uncovered. Where the type holds no
    /// `Int` or `String`, *every* value it matches has to be: the message is
    /// where a reader copies the missing arm from, and an arm wider than the
    /// hole hides what it overlaps. A type with literals is excused, because
    /// what is left over there is written `_`.
    pub fn check_witness(&self, text: &str) -> Result<(), String> {
        let mut rest = text;
        let pat = witness(&mut rest, &self.ty)?;
        if !rest.is_empty() {
            return Err(format!("`{text}` does not read as a pattern: `{rest}` is left over"));
        }
        if !self.uncovered().any(|v| pat.matches(v)) {
            return Err(format!("every value `{text}` matches is covered"));
        }
        if !self.ty.unbounded() {
            let taken = self.values.iter().find(|v| {
                pat.matches(v) && self.arms.iter().any(|a| !a.guarded && a.pat.matches(v))
            });
            if let Some(v) = taken {
                return Err(format!("`{text}` matches `{}`, which is covered", v.written()));
            }
        }
        Ok(())
    }

    /// Every value as an expression, with what the guards say and the number
    /// of the arm that takes it. `None` where none does.
    pub fn calls(&self) -> Vec<(String, bool, Option<usize>)> {
        let mut out = Vec::new();
        for value in &self.values {
            for g in [false, true] {
                let taken = self.arms.iter().position(|a| (g || !a.guarded) && a.pat.matches(value));
                out.push((value.written(), g, taken));
            }
        }
        out
    }
}

/// Reads a pattern as a message spells it, which has to be as a `match` would:
/// every case with its type, a record by its fields' names.
fn witness(rest: &mut &str, ty: &Ty) -> Result<Pat, String> {
    if let Some(after) = rest.strip_prefix('_') {
        *rest = after;
        return Ok(Pat::Any);
    }
    let head = |b: &Built| match b.shape {
        Shape::Case(owner) => format!("{owner}::{}", b.name),
        Shape::Newtype | Shape::Record | Shape::Tuple | Shape::Literal => b.name.to_string(),
    };
    let built = ty
        .built()
        .into_iter()
        .filter(|b| rest.starts_with(&head(b)))
        .max_by_key(|b| b.name.len())
        .ok_or_else(|| format!("`{rest}` names no case of `{}`", ty.written()))?;
    *rest = &rest[head(&built).len()..];
    if built.shape == Shape::Record {
        return witness_fields(rest, built);
    }
    let mut fields = Vec::new();
    for (i, field) in built.fields.iter().enumerate() {
        let opens = if i == 0 { "(" } else { ", " };
        *rest = rest.strip_prefix(opens).ok_or_else(|| format!("expected `{opens}` at `{rest}`"))?;
        fields.push(witness(rest, field)?);
    }
    if !fields.is_empty() {
        *rest = rest.strip_prefix(')').ok_or_else(|| format!("expected `)` at `{rest}`"))?;
    }
    Ok(Pat::Of(built, fields))
}

/// The ` { first: .., second: .. }` of a record, whose missing fields are `_`.
fn witness_fields(rest: &mut &str, built: Built) -> Result<Pat, String> {
    let mut fields = vec![Pat::Any; built.fields.len()];
    if let Some(after) = rest.strip_prefix(" {}") {
        *rest = after;
        return Ok(Pat::Of(built, fields));
    }
    let mut opens = " { ";
    for (i, label) in ["first", "second"].into_iter().enumerate() {
        if let Some(after) = rest.strip_prefix(&format!("{opens}{label}: ")) {
            *rest = after;
            fields[i] = witness(rest, &built.fields[i])?;
            opens = ", ";
        }
    }
    *rest = rest.strip_prefix(" }").ok_or_else(|| format!("expected ` }}` at `{rest}`"))?;
    Ok(Pat::Of(built, fields))
}

/// One pattern against one value, and whether that is a program.
#[derive(Debug, Clone)]
pub struct Lone {
    ty: Ty,
    pat: Pat,
    /// A `let`, which has nowhere to send a value the pattern turns away.
    is_let: bool,
    text: String,
    values: Vec<Value>,
}

/// One pattern in a `match` with a `_` after it, or in a `let`. Damaged more
/// often than not.
pub fn lone(src: &mut Entropy<'_>, limit: usize) -> Lone {
    let Case { ty, arms, values } = case(src, limit);
    let is_let = src.chance(120);
    let mut pat = match arms.get(src.choice(arms.len())) {
        // Most patterns can fail, and a `let` of one is refused for that
        // alone, so half of them are made not to.
        Some(arm) if !is_let || src.chance(128) => arm.pat.clone(),
        _ => unfailing(src, &ty),
    };
    if src.chance(150) {
        let mut at = src.choice(size(&pat));
        pat = damaged(&pat, &ty, &mut at, src);
    }
    let text = pat.written(&mut 0, src);
    Lone { ty, pat, is_let, text, values }
}

/// A pattern every value of `ty` matches, taking apart what it can.
fn unfailing(src: &mut Entropy<'_>, ty: &Ty) -> Pat {
    match ty.built().as_slice() {
        [only] if !src.chance(50) => {
            Pat::Of(only.clone(), only.fields.iter().map(|f| unfailing(src, f)).collect())
        }
        _ if src.chance(128) => Pat::Bind,
        _ => Pat::Any,
    }
}

fn size(pat: &Pat) -> usize {
    match pat {
        Pat::Any | Pat::Bind | Pat::Wrong(_) => 1,
        Pat::Of(_, fields) => 1 + fields.iter().map(size).sum::<usize>(),
    }
}

/// `pat` with the part numbered `at`, counting from the outside in, replaced
/// by one that does not fit there.
fn damaged(pat: &Pat, ty: &Ty, at: &mut usize, src: &mut Entropy<'_>) -> Pat {
    if *at == 0 {
        *at = usize::MAX;
        return Pat::Wrong(misfit(src, ty));
    }
    *at -= 1;
    match pat {
        Pat::Any | Pat::Bind | Pat::Wrong(_) => pat.clone(),
        Pat::Of(built, fields) => {
            let parts = fields.iter().zip(&built.fields);
            Pat::Of(built.clone(), parts.map(|(f, held)| damaged(f, held, at, src)).collect())
        }
    }
}

/// Source for a pattern that no `ty` can be matched with.
fn misfit(src: &mut Entropy<'_>, ty: &Ty) -> String {
    let literals = [("Int", "3"), ("String", "\"z\""), ("Bool", "true"), ("Char", "'c'"), ("Float", "2.5")];
    let cases = [
        ("Color", "Color::Red"),
        ("Sole", "Sole::Only"),
        ("Id", "Id(_)"),
        ("Maybe", "Maybe::Some(_)"),
        ("Rec", "Rec { first: _ }"),
        ("Tuple", "(_, _, _, _)"),
    ];
    let own = match ty {
        Ty::Maybe(_) => "Maybe".to_string(),
        Ty::Rec(..) => "Rec".to_string(),
        // Four parts is more than any tuple here has.
        Ty::Bool | Ty::Int | Ty::Str | Ty::Color | Ty::Id | Ty::Sole | Ty::Chain => ty.written(),
        Ty::Either(..) | Ty::Tree(_) | Ty::Tuple(_) => String::new(),
    };
    let mut all: Vec<String> = Vec::new();
    if src.chance(128) {
        // One of the type's own constructors, with the wrong things in it.
        for built in ty.built() {
            let blanks = |n: usize| vec!["_"; n].join(", ");
            let held = built.fields.len();
            match built.shape {
                Shape::Case(owner) => {
                    let head = format!("{owner}::{}", built.name);
                    all.push(format!("{head}({})", blanks(held + 1)));
                    all.push(format!("{head}({}v9)", "_, ".repeat(held)));
                    if held > 0 {
                        all.push(head.clone());
                        all.push(format!("{head}({})", blanks(held - 1)));
                    }
                }
                Shape::Newtype => all.extend(["Id()".to_string(), "Id(_, v9)".to_string()]),
                Shape::Record => all.extend([
                    "Rec { third: _ }".to_string(),
                    "Rec { first: _, second: _, first: v9 }".to_string(),
                ]),
                Shape::Tuple => {
                    all.push(format!("({})", blanks(held + 1)));
                    if held > 2 {
                        all.push(format!("({})", blanks(held - 1)));
                    }
                }
                Shape::Literal => {}
            }
        }
    }
    if all.is_empty() {
        let others = literals.iter().chain(&cases).filter(|(of, _)| *of != own);
        all.extend(others.map(|(_, text)| text.to_string()));
    }
    all[src.choice(all.len())].clone()
}

impl Lone {
    /// The function holding the pattern, for `f0` as `name`.
    pub fn function(&self, name: &str) -> String {
        let (ty, pat) = (self.ty.written(), &self.text);
        match self.is_let {
            true => format!("fn {name}(x: {ty}) -> Int {{\n  let {pat} = x;\n  0\n}}\n"),
            // Not when the pattern takes everything: the `_` would then be
            // an arm that never runs, which is another error.
            false if self.fits() && self.unfailing() => {
                format!("fn {name}(x: {ty}) -> Int {{\n  match x {{\n    {pat} => 1,\n  }}\n}}\n")
            }
            false => {
                format!("fn {name}(x: {ty}) -> Int {{\n  match x {{\n    {pat} => 1,\n    _ => 2,\n  }}\n}}\n")
            }
        }
    }

    /// Whether every part of the pattern fits the type it stands at.
    pub fn fits(&self) -> bool {
        fn fits(pat: &Pat) -> bool {
            match pat {
                Pat::Any | Pat::Bind => true,
                Pat::Wrong(_) => false,
                Pat::Of(_, fields) => fields.iter().all(fits),
            }
        }
        fits(&self.pat)
    }

    fn unfailing(&self) -> bool {
        self.values.iter().all(|v| self.pat.matches(v))
    }

    /// Whether this is a program: the pattern fits, and a `let`'s cannot fail.
    pub fn is_program(&self) -> bool {
        self.fits() && (!self.is_let || self.unfailing())
    }
}

/// `count` bytes from `seed`, for a caller that wants many cases rather than
/// one that shrinks. SplitMix64.
pub fn seeded(seed: u64, count: usize) -> Vec<u8> {
    let mut state = seed;
    let mut out = Vec::with_capacity(count + 8);
    while out.len() < count {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        out.extend_from_slice(&(z ^ (z >> 31)).to_le_bytes());
    }
    out.truncate(count);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The second opinion has to disagree with itself where it should.** A
    /// brute force that called everything exhaustive would agree with a
    /// checker that did, so the mix is pinned: both answers are common, and
    /// so are hidden arms, guards and patterns three deep.
    #[test]
    fn every_kind_of_case_is_common() {
        let (mut whole, mut hidden, mut deep, mut guarded) = (0, 0, 0, 0);
        for seed in 0..2000 {
            let bytes = seeded(seed, 600);
            let case = case(&mut Entropy::new(&bytes), 200);
            whole += usize::from(case.is_exhaustive());
            hidden += usize::from(!case.unreachable().is_empty());
            deep += usize::from(case.depth() >= 3);
            guarded += usize::from(case.arms.iter().any(|a| a.guarded));
        }
        for (what, count) in
            [("exhaustive", whole), ("hidden", hidden), ("deep", deep), ("guarded", guarded)]
        {
            assert!((200..1800).contains(&count), "{what}: {count} of 2000");
        }
    }

    /// Both answers are common for a [`Lone`] too, in both its forms.
    #[test]
    fn patterns_that_fit_and_that_do_not_are_both_common() {
        let mut seen = std::collections::BTreeMap::new();
        for seed in 0..2000 {
            let bytes = seeded(seed, 600);
            let lone = lone(&mut Entropy::new(&bytes), 200);
            *seen.entry((lone.is_let, lone.fits(), lone.is_program())).or_insert(0) += 1;
        }
        for (what, least) in [
            ((false, true, true), 200),
            ((false, false, false), 200),
            ((true, true, true), 100),
            ((true, true, false), 50),
            ((true, false, false), 200),
        ] {
            assert!(seen.get(&what).is_some_and(|n| *n >= least), "{what:?}: {seen:?}");
        }
    }

    /// An empty seed is the smallest case, which is what shrinking walks to.
    #[test]
    fn an_empty_seed_is_a_small_match() {
        let case = case(&mut Entropy::new(&[]), 200);
        assert_eq!(case.ty, Ty::Bool);
        assert!(case.is_exhaustive());
    }
}
