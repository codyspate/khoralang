---
title: Patterns
sidebar:
  order: 6
---

Patterns appear in `match` and `catch` arms, local destructuring, `for` bindings, and other positions that bind or inspect a value.

## Wildcard

```khora
_
```

The wildcard matches a value without binding it. Prefer an explicit arm per
variant where the cases mean different things: a wildcard earns its place when
the remaining cases genuinely share a behavior, and costs something when they
do not, because it is the one arm a newly added variant will silently fall
into.

## Binding identifier

```khora
value
```

**A bare identifier binds the matched value.** `value => ..` matches anything and names it `value`.

**A bare identifier that is the name of one of the value's cases is an error.** Over a `Color`, `Red => ..` would bind every color, not match `Color::Red`, so the compiler refuses it and names the pattern to write. This applies in every pattern (`match`, `catch`, `let`, `for`, and nested inside others) and to cases with a payload as well: `NotFound => ..` over an `FsError` is refused too. **Write a constructor qualified** (`Color::Red`, `FsError::NotFound(path)`), and bind with a name that is not a case.

The check is against the value's type, not against what the file imports, so it applies to a value whose type the file never names. If a case is added to a type later, a binding that shares its name stops compiling. It does not silently start matching only that case.

**A capitalized bare name is an error too**, when it is no case of the
value's type. A name in a pattern that starts with a capital letter must be a
case, so `Gren => ..` over a `Color` is refused, and the message offers the
nearest case, `Color::Green`, when one is within two edits (or a third of the
name's length, if that is more). A `const` written as a pattern,
`FAVORITE => ..`, would bind every value rather than compare against the
constant; compare with a guard instead:

```khora
match n {
  n if n == FAVORITE => "lucky",
  _ => "ordinary",
}
```

Bind with a lower-case name.

## Literal patterns

```khora
0
-128
3.14
"ready"
'a'
true
false
```

Integer, floating-point, string, character, and boolean literals can be used as literal patterns. An integer may be negative: `-128` is a pattern, in any base (`-0x80`). No other literal takes a sign in a pattern, and `-x` is not a pattern.

An integer literal pattern has to fit the type of the value it is matched
against, as it would in `let b: U8 = 256;`. In any base, at the top of a
pattern or inside a tuple, a case's payload or a record, a literal the
type cannot hold is a compile error: `0x100 =>` against a `U8` is refused
with "`0x100` does not fit in `U8`, which holds 0 to 255" rather than
read as its low byte. A negative pattern against an unsigned type, or
`-129` against an `I8`, is refused the same way.

Two arms with the same value are one arm written twice, whatever the spelling: in `match b { 255 => .., 0xFF => .., _ => .. }` the second arm is reported as unreachable, on every integer type. Literal arms never cover every value of an integer, character, floating-point or string type, so a `match` over one of them needs a final `_` or binding arm; one without is a compile error rather than a program that stops when no arm matches.

```khora
fn kind(b: U8) -> String {
  match b {
    0xFF => "all ones",
    0x7F => "the top bit clear",
    _ => "other",
  }
}

fn sign(n: I8) -> String {
  match n {
    -128 => "the minimum",
    0 => "zero",
    _ => "other",
  }
}
```

## Nullary constructor path

```khora
Option::None
Status::Ready
```

A qualified path selects the named constructor.

## Constructor payload pattern

```khora
Option::Some(value)
Result::Err(error)
Message::Move(x, y)
```

The patterns inside parentheses correspond to the constructor's payload
positions, one for each: `Option::Some` alone, or with two patterns, is an
error. Write `_` for a value that does not matter, `Option::Some(_)`. A case
that holds nothing is written without parentheses, `Option::None`.

A type imported under another name is matched by that name: after
`import app::paint::{Shade as Tone};` its cases are `Tone::Dark` and
`Tone::Light(n)`.

## Record pattern

Shorthand field binding:

```khora
User { id, name }
```

Explicit nested pattern:

```khora
User {
  id: user_id,
  name: "admin",
}
```

General shape:

```text
Path {
  field,
  field: Pattern,
  ...
}
```

A record pattern begins with a path and may bind fields by shorthand or supply another pattern after `:`. A record type is matched by its own name, `User { id }` for `type User = { id: Int, name: String }`, and a case by its qualified name with its payload's field names, `Shape::Circle { radius }` for `| Circle(radius: Int)`. A field left out of the pattern matches anything.

## Tuple pattern

```khora
(left, right)
(x, y, z)
```

Tuple patterns may nest other patterns:

```khora
(Result::Ok(value), _)
```

## Lists have no pattern of their own

`[a, b]` builds a `List` and is not a pattern. A `List` is matched by its two
cases: `List::Nil` is an empty list, and `List::Cons(first, rest)` is the first
element and the list after it.

```khora
fn describe(names: List<String>) -> String {
  match names {
    List::Nil => "nobody",
    List::Cons(only, List::Nil) => only,
    List::Cons(first, List::Cons(second, List::Nil)) => "${first} and ${second}",
    List::Cons(first, _) => "${first} and others",
  }
}
```

## Patterns in `match`

```khora
match result {
  Result::Ok(value) => use_value(value),
  Result::Err(error) => handle(error),
}
```

The compiler checks exhaustiveness and unreachable arms. Adding a variant to a
type therefore turns every exhaustive match on it into a compile error, which
is the list of places that need a decision about the new case.

Both checks follow a pattern as deep as it goes, through payloads, records and
tuples, so a `match` that names every combination needs no `_`:

```khora
fn both(pair: (Option<Int>, Bool)) -> Int {
  match pair {
    (Option::Some(n), true) => n,
    (Option::Some(_), false) => 0,
    (Option::None, _) => -1,
  }
}
```

The error for a missing case names it as an arm would, `Option::Some(Option::None)`,
so it can be copied into the `match`.

An arm with a guard covers nothing, since its guard may be false. It can still
be unreachable, after arms that take everything it could.

## Match guards

A guard belongs to the arm after the pattern:

```khora
match score {
  value if value >= 90 => "high",
  value if value >= 50 => "medium",
  _ => "low",
}
```

General form:

```text
Pattern if BoolExpr => Expr
```

The guard runs only after the pattern itself matches.

## Patterns in `let`

```khora
let (left, right) = pair;
let User { id, name } = user;
```

A pattern used directly by `let` must match every value of the type. A type's only case does, so `let Token::Token = t;` is allowed for `type Token = | Token;`. A pattern that can fail belongs in `match`.

## Patterns in `for`

```khora
for entry in table {
  print("${entry.key}: ${entry.value}");
}
```

The pattern binds each yielded item, under the same rules as `let`: valid for the item's type, and irrefutable. A `Dict` or `Map` yields a `Pair`, which is a record — take it apart with `Pair { key, value }`; a tuple pattern such as `(key, value)` is only valid where the item's type is a tuple, and is refused otherwise.

`for` needs `Step` and `Iterator` in scope, and `Pair` too if the body reads the item's fields: `import std::core::{Dict, Iterator, Pair, Step, print};`. See [Control flow](./control-flow/#for).

## Patterns in `catch`

```khora
load_user(id)! catch {
  UserError::NotFound(missing_id) => fallback(missing_id),
  UserError::Unavailable(reason) => offline(reason),
}
```

`catch` reuses the pattern syntax but adds failure-row semantics: exhaustively handling a failure type removes that type from the failures that can leave the expression.

## Nesting

Patterns compose recursively:

```khora
match value {
  Envelope {
    payload: Result::Ok(User { id, name }),
  } => use_user(id, name),
  _ => fallback(),
}
```

Use nesting when it makes the shape clearer; split deeply nested business decisions into smaller matches when a single arm becomes difficult to read.

See [Control flow](./control-flow/) for `match` result rules and [Failures](./failures/) for `catch` semantics.