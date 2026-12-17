---
title: Lexical structure
sidebar:
  order: 1
---

Khora source is UTF-8 text. Whitespace and comments separate tokens where needed; the syntax tree retains trivia so formatting and documentation tools can preserve source faithfully.

## Identifiers

Ordinary identifiers begin with an ASCII letter or `_` and continue with ASCII letters, digits, or `_`:

```khora
user
user_id
HTTP2
_internal
```

Hard keywords cannot be used as identifiers.

## Character literals

One Unicode scalar value between apostrophes:

```khora
'a'
'é'
'\n'
'\u{1F600}'
```

The escapes are the string ones: `\n`, `\r`, `\t`, `\0`, `\\`, `\'`, `\"`, and `\u{...}` for a code point in hexadecimal.

**Exactly one character.** `''` is not a literal and neither is `'ab'` — a `String` is what holds any number of characters.

The apostrophe also begins a row variable, and the two are told apart by the closing quote: `'a'` is a character and `'a` is a row variable. A generic list such as `<'a, 'b>` is two row variables, not one character containing a comma.

## Row variables

A row variable begins with `'` followed by an identifier:

```khora
'ef
'raises
'capabilities
```

The spelling after `'` has no built-in semantic meaning.

## Integer literals

```khora
0
42
1_000_000
0xFF
0b1010_0101
0o17
```

Underscores may be used as visual separators, anywhere after the first digit
or the base prefix.

`0x` writes an integer in hexadecimal, `0b` in binary and `0o` in octal. The
prefix and the digits may be either case: `0xff`, `0XFF` and `0xFf` are the
same number. A literal in any base is typed exactly as a decimal one: an
`Int` unless the context asks for a narrower integer, in which case it must
fit that type's range.

```khora
let mask: U8 = 0xFF;      // 255
let low: I8 = -0x80;      // -128, the same as `-128`
let round = 0x428A_2F98;  // an `Int`
```

The value is the number written, not a bit pattern: `let b: I8 = 0xFF;` is
refused because 255 does not fit an `I8`, and `0xFFFF_FFFF_FFFF_FFFF` does not
fit an `Int` (write it as a `U64`). A digit the base does not have (`0b12`,
`0o8`, `0xG`) and a prefix with no digits (`0x`, `0x_`) are errors at the
literal. A `d` after a hexadecimal number is a digit, so `0x1d` is 29, and the
`Decimal` suffix below applies only to decimal numerals.

## Floating-point literals

```khora
0.5
3.14159
6.02e23
1.0E-6
```

A fractional literal without the decimal suffix is an IEEE `Float`.

**An exponent needs a fractional part in front of it.** `6.02e23` and `1.0E-6`
are literals; `1e19` is not, and is reported as ``expected `;` `` — the lexer
stops at the `1` and the `e19` that follows is not part of the number. Write
`1.0e19`. The same rule applies to a `d` suffix: `1.25e3d` is a `Decimal`
literal and `1e19d` is a parse error.

## Decimal literals

Append `d` directly to the number for an exact `Decimal` literal:

```khora
0d
0.01d
19.99d
1.25e3d
```

`d` is Khora's literal suffix; no whitespace may appear between the number and
suffix. The module needs `import std::decimal::{Decimal};` for the literal to
have a type. A fractional literal *without* the suffix is a `Float`:

```khora
let approximate = 0.1;
let exact = 0.1d;
```

The distinction is visible in the source so a reader can tell whether an API
does approximate binary arithmetic or exact decimal arithmetic.
[Decimals](/docs/stdlib/decimal/) is the rest of it.

## Boolean literals

```khora
true
false
```

## Quoted strings

```khora
"Khora"
"first\nsecond"
"say \"hello\""
```

Strings contain Unicode text. The escapes are `\n`, `\r`, `\t`, `\0`, `\\`, `\'`, `\"`, and `\u{...}` for a code point in hexadecimal:

```khora
"caf\u{e9}"        // café
"snowman \u{2603}"  // snowman ☃
```

`\u{...}` takes one to six hexadecimal digits. A code point that is not a character — a surrogate, or anything above `10FFFF` — is refused at compile time rather than producing a string that is not UTF-8.

## String interpolation

`${...}` evaluates an expression inside a string:

```khora
"user ${user.id}"
"count = ${count}"
"the point is ${point} and the list is ${items}"
```

Interpolation is expression syntax, not a separate formatting language.

A hole that already holds a `String` is used as it stands. Anything else is
shown through [`Show`](/docs/reference/traits/), so a value whose type has no
`Show` impl is a compile error naming the type:

```
error: `Color` has no `Show`, so it cannot go in a `${..}` hole. Write
       `derive(Show)` on it, or `impl Show for Color`
```

`Show` does not have to be imported to interpolate. The hole is the use, and
the trait is never named in the source. The value's *type* does have to be
imported, though: a hole over a `List<Int>` in a module that never wrote `List`
reports the same "has no `Show`" error even though `List` implements it.

A module with a `Show` trait of its own, declared there or imported, has its
holes call that trait. A hole whose value would reach `std::core`'s `Show`
instead — `${1}` in such a module — is refused, and the message says to rename
the module's trait.

**A quote inside a hole is written unescaped.** `${...}` is scanned as source,
not as string content, so the inner literal's quotes stand as they are:

<!-- unchecked: the second line is the one the compiler refuses -->
```khora
"len = ${String::byte_length("abc")}"     // correct
"len = ${String::byte_length(\"abc\")}"   // refused
```

The escaped form is refused by name:

```
error: a `${..}` hole is scanned as source, not as string text, so its quotes
       stand as they are: write `"` here, not `\"`
```

A hole that fails to parse for some other reason gets the general message,
``error: this `${..}` does not contain an expression``, with the hole
underlined. Binding the value to a `let` on the line before is the way out of
one that will not parse.

Interpolation is for text a person will read. Where another program consumes
the output, reach for a structured encoder such as `std::json` instead — a
value that renders one way for a human is not a serialization format.

## Backtick strings

Backticks delimit multiline strings:

```khora
let query = `
  select id, name
  from users
  where active = true
`;
```

`${...}` interpolation and backslash escapes work in backtick strings too. A literal backtick is escaped with `\``.

When a multiline backtick literal opens on its own line, common source indentation is stripped so the surrounding code can remain indented without changing the text's intended layout.

Three things are removed, and the last two are the ones that surprise people:

- the **common indentation**, measured over the whole body and taken off each line, so the deepest-indented line keeps whatever it has beyond the shallowest;
- the newline **immediately after the opening backtick**;
- the newline and indentation **before the closing backtick**.

So this literal is thirty bytes and three lines, with no leading or trailing newline:

```khora
fn block() -> String {
  `
  line one
    indented
  line three
  `
}
```

It is `"line one\n  indented\nline three"`. `indented` keeps two spaces because the common prefix was two, not four. A literal that should *end* with a newline needs a blank line before the closing backtick, and one that should start with a newline needs a blank line after the opening one.

When the content starts on the opening line, the opening line has nothing to
remove and, being at column zero, leaves no indentation common to every line,
so the text is taken as written. Only a closing backtick on a line of its own
still takes the line break and indentation before it:

```khora
let raw = `first
  second`;
```

is `"first\n  second"`, and so is the same text with the closing backtick
moved to the next line. To end such a literal with a line break, write `\n`
before the closing backtick.

## Line comments

```khora
// ordinary comment
```

API documentation uses three slashes:

```khora
/// Returns the user for `id`.
pub fn load_user(id: Id) -> User;
```

Module documentation uses `//!`:

```khora
//! User-domain types and operations.
module app::users;
```

`khora doc` reads `///` and `//!` comments as Markdown documentation.

## Block comments

```khora
/* a block comment */
```

Block comments may nest:

```khora
/* outer
   /* inner */
   outer again
*/
```

## Hard keywords

These words are reserved:

```text
module import type trait impl fn match let mut pub as
if else forall const effect with raises raise catch
while loop break continue for return true false
```

## Contextual keywords

These words are keywords only in their grammatical position and remain usable as ordinary identifiers elsewhere:

```text
handler in capability row test bench derive extern unstable
```

Examples of their keyword positions:

```khora
handler for Clock { unix_seconds: fn () => 0, unix_millis: fn () => 0, monotonic_millis: fn () => 0, sleep: fn _ms => () }
for item in items { process(item); }
context Production { clock: live_clock }
test "works" { assert(true); }
bench "parse" { parse(fixture); }
derive(Eq, Show)
type Point = { x: Int, y: Int };
extern fn strlen(text: Ptr) -> Int;
```

`in` is contextual in the `for pattern in expression` form. `unstable` is contextual between `pub` and the declaration's keyword, as in `pub unstable fn race(..)`, and only the standard library may write it there: it marks a [preview item](/docs/reference/compatibility/#preview-items).

## Reserved words

These words are refused as identifiers and mean nothing yet:

```text
where yield macro unsafe
```

Using one as a name is an error naming the word, not a syntax error:

```text
error: `yield` is reserved for a future version of Khora and cannot be used as
       a name. Nothing uses it yet -- it is held back because Khora has no
       editions, so a word claimed after 1.0 would break every program that
       had named something with it
```

They are held back because Khora has no editions, so a keyword introduced
after 1.0 would break every program that had used the word as a name, with no
mechanism to migrate one. Reserving a word now costs one name; reserving it
afterwards is not possible at all.

**A reservation is an option, not a promise.** None of these words is
scheduled, and the spellings are not fixed — if generators arrive written some
other way, `yield` will have been held back for nothing. The list is short for
that reason. They are also **not keywords**: an editor will not highlight them,
because there is no construct to highlight.

## Punctuation with language meaning

Common multi-character tokens include:

```text
::   compile-time path separator
->   function/type arrow
=>   match arm or lambda separator
|>   pipeline
||>  flow lambda
== != <= >=
&& ||
```

Single-character punctuation includes `; , . : | = + - * / % ! < > ( ) { } [ ] _`.

See [Expressions](./expressions/) for operator precedence and [Declarations](./declarations/) for the positions in which the declaration-oriented keywords appear.