//! Quick fixes: turning a diagnostic's own sentence into an edit.
//!
//! Khora's messages were written to say what to do rather than only what is
//! wrong — "`export` is spelled `pub`", "write `let _ =` to say the answer was
//! considered". Where the sentence names an edit exactly, this makes it one.
//!
//! # The rule for what qualifies
//!
//! **Only where the message names one edit and there is nothing to choose.**
//! A quick fix is applied by somebody who read four words of it, so an action
//! that guesses is worse than no action: they get a change they did not read
//! and did not want, in a file they will not re-read.
//!
//! So `Add the bound, as `T: Ord`` is *not* here, even though it names the
//! text. Where the bound goes depends on which parameter list the reader meant
//! and whether one already exists, and getting that wrong edits a signature.
//! Nor is `unused-capability`, whose fix is to delete part of a signature —
//! the lint exists precisely because the capability may be deliberate.
//!
//! # Why the missing-clause fix *does* qualify
//!
//! It edits a signature too, so it deserves the same suspicion. It survives
//! because nothing about the edit is a choice: the message names the label and
//! the type in full, there is exactly one function the call sits in, and a row
//! is a set — where in it the entry lands changes nothing. The `T: Ord` case
//! fails all three. And the alternative is not "no edit": it is the reader
//! retyping `with { db: Db }` by hand, which is the same edit with a chance of
//! a typo in it.
//!
//! It is offered with nothing beside it, and deliberately so. Propagating a
//! requirement outwards is one of two answers — the other is to satisfy it
//! here with a `with { db: .. }` block — and only this one is spelled out by
//! the message. An action that guessed between them would be the thing this
//! file refuses to do.
//!
//! # How a diagnostic is recognized
//!
//! By its lint `code` where it has one, and by exact message otherwise. Exact
//! matching on prose is a thing that rots, and the two it is used for are both
//! pinned by tests of their own in `khora-syntax` — so a change to either
//! breaks a test that names it, rather than silently removing a fix.

use text_size::{TextRange, TextSize};

/// One offered edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    /// What the action is called in the lightbulb menu.
    pub title: String,
    /// The range to replace.
    pub range: TextRange,
    /// What to put there.
    pub replacement: String,
}

/// One row of a signature, as it stands in the file.
///
/// The text comes along with the range because every edit here is decided by
/// what is already written — whether the row is empty, whether it has a tail
/// — and re-reading the document to find that out would make two sources of
/// truth for one question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// What the row covers, braces and all.
    pub range: TextRange,
    /// The source in that range.
    pub text: String,
}

/// The signature of the function a diagnostic sits inside.
///
/// Assembled by the caller, which has the tree. `None` when the diagnostic is
/// not inside a function declaration at all — at module level, or in a file
/// too broken to parse into one — and the fixes that need it are then simply
/// not offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// Just past the return type: where a clause the function has none of goes,
    /// unless it is a `raises` and there is a `with` row, which it follows.
    ///
    /// **After the return type rather than before the body**, because the space
    /// between them may already hold a clause of the other kind, and landing on
    /// the far side of `raises E` would write `raises E with { .. }` — which
    /// is a syntax error.
    pub clauses_at: TextSize,
    /// The `with` row, when the function already has one.
    pub with_row: Option<Row>,
    /// The `raises` row, when the function already has one.
    pub raises_row: Option<Row>,
}

/// The fixes for one diagnostic, given the text it points at.
///
/// `code` is the lint name where there is one; `at` is the source the
/// diagnostic covers, which is what lets a replacement keep the part of the
/// line it is not changing. `enclosing` is the signature of the function it
/// sits in, for the fixes that edit one.
pub fn for_diagnostic(
    message: &str,
    code: Option<&str>,
    range: TextRange,
    at: &str,
    source: &str,
    enclosing: Option<&Signature>,
) -> Vec<Fix> {
    match code {
        Some("discarded-result") => vec![Fix {
            title: "Bind it to `_` to say the answer was considered".to_string(),
            range,
            // The statement kept intact with a binding in front, which is the
            // spelling the message itself suggests.
            replacement: format!("let _ = {at}"),
        }],
        Some("unused-import") => for_unused_import(range, at, source).into_iter().collect(),
        Some("unused-binding") => for_unused_binding(range, at).into_iter().collect(),
        Some(_) => Vec::new(),
        None => {
            let mut out = for_parse_error(message, range);
            out.extend(enclosing.and_then(|sig| for_missing_clause(message, sig)));
            out.extend(enclosing.and_then(|sig| for_unasked_effect(message, sig)));
            out.extend(for_missing_try(message, range, at));
            out.extend(for_misspelling(message, range));
            out.extend(for_missing_field(message, range, source));
            out.extend(for_missing_arms(message, range, at));
            out.extend(for_bare_case(message, range));
            out.extend(for_near_case(message, range));
            out
        }
    }
}

/// `` `Color` has no case `Gren`. Did you mean `Color::Green`? ``, made an
/// edit: the suggested case in place of the misspelled name.
///
/// Its own function rather than a branch of [`for_misspelling`], which
/// keys on "cannot find" so that the manifest reader's "did you mean" about
/// a `khora.toml` key -- whose range is not source -- is never rewritten.
///
/// The message without a suggestion names a rule, not an edit, and has no
/// "Did you mean" to extract.
fn for_near_case(message: &str, range: TextRange) -> Option<Fix> {
    if !message.contains("` has no case `") {
        return None;
    }
    let meant = message.rsplit_once(". Did you mean `")?.1.strip_suffix("`?")?;
    if meant.is_empty() {
        return None;
    }
    Some(Fix {
        title: format!("Change it to `{meant}`"),
        range,
        replacement: meant.to_string(),
    })
}

/// `` `Red` is a case of `Color` ... Write `Color::Red` to match the case ``,
/// made an edit: the qualified name in place of the bare one.
///
/// **Not offered when the message also asks for an import**: that is two
/// edits, one elsewhere in the file, and applying the first alone leaves a
/// name that does not resolve. Refused twice over, on purpose: by the
/// explicit check, and because the import clause sits between the name and
/// "to match the case", so the extraction finds nothing either. Nor for the
/// only-case message, which names two answers (`_`, or a lower-case name)
/// and so has a choice in it -- its text has no "is a case of" in it, which
/// is what keeps it out. Renaming the binding, the other way out, is not
/// spelled out by the message and so is not offered either.
fn for_bare_case(message: &str, range: TextRange) -> Option<Fix> {
    if !message.contains("` is a case of `") || message.contains(" imported from `") {
        return None;
    }
    let written = message.split_once(". Write `")?.1.split_once("` to match the case")?.0;
    if written.is_empty() {
        return None;
    }
    Some(Fix {
        title: format!("Match the case: `{written}`"),
        range,
        replacement: written.to_string(),
    })
}

/// `` `f` needs `db: Db`, which this function does not require ``, made an edit.
///
/// Matched on the clause that says so, with the entry read out of the
/// backticks in front of it. Both halves are written by `Clause::verb` and
/// `Clause::describe` in `khora-types`, and `rows.rs` there pins both sentences
/// — so a rewording breaks a test that quotes it, rather than quietly
/// dropping the action. What follows them is advice, and is read only for
/// whether the clause is an answer at all.
///
/// **Not offered where the clause would be a second error.** Nothing calls
/// `main` or a test to supply a `with` row, C cannot receive a failure, and a
/// trait's method has the signature its trait declares, which is what its
/// callers see. The message says what to write instead, and that is a block
/// around code this does not have in hand, or an edit in two places.
fn for_missing_clause(message: &str, sig: &Signature) -> Option<Fix> {
    let (head, advice, requires) = match message.split_once(", which this function does not require") {
        Some((head, advice)) => (head, advice, true),
        None => {
            let (head, advice) = message.split_once(", which this function does not raise")?;
            (head, advice, false)
        }
    };
    let elsewhere = ["where the program starts", "has no caller", "called from", " the trait `", "not a program's"];
    if elsewhere.iter().any(|phrase| advice.contains(phrase)) {
        return None;
    }
    let entry = head.rsplit_once("needs `")?.1.strip_suffix('`')?;
    if entry.is_empty() {
        return None;
    }
    if requires {
        add_to_with(entry, sig)
    } else {
        add_to_raises(entry, sig)
    }
}

/// `` `f` calls `users.find`, but its signature does not ask for the effect
/// `Users`. Add `with { users: Users }` after its return type ``, made an edit.
///
/// The message has the whole clause, any other effect the function lacks
/// included, so it is written as it stands: over the row there is, or where
/// one goes. What that costs: a row written over several lines comes back on
/// one, until the file is formatted.
///
/// **Only where the clause is the whole answer.** `main` and a `test` install
/// a handler, which is the reader's to choose; a trait's method needs the
/// clause in the trait as well; a function that returns a function needs
/// brackets put around its return type; and an effect with type arguments
/// needs those. The message says each of these another way, or is caught here.
fn for_unasked_effect(message: &str, sig: &Signature) -> Option<Fix> {
    let (_, advice) = message.split_once("the effect `")?;
    let (_, advice) = advice.split_once(". Add `with ").or_else(|| advice.split_once(". Make its row `with "))?;
    let (row, place) = advice.split_once('`')?;
    if row.contains("<..>") || place.contains("in brackets") {
        return None;
    }
    // A row with a comment in it is the reader's to edit: this writes over it.
    if sig.with_row.as_ref().is_some_and(|there| there.text.contains("//") || there.text.contains("/*")) {
        return None;
    }
    let title = format!("Write `with {row}` in this function's signature");
    Some(match &sig.with_row {
        Some(there) => Fix { title, range: there.range, replacement: row.to_string() },
        None => Fix { title, range: TextRange::empty(sig.clauses_at), replacement: format!(" with {row}") },
    })
}

/// `with { .. }` is a set, so the entry goes on the end of it.
fn add_to_with(entry: &str, sig: &Signature) -> Option<Fix> {
    let title = format!("Add `{entry}` to this function's `with` clause");
    let Some(row) = &sig.with_row else {
        return Some(Fix {
            title,
            range: TextRange::empty(sig.clauses_at),
            replacement: format!(" with {{ {entry} }}"),
        });
    };
    // Everything up to the closing brace, so that the one comma this needs is
    // decided by what is actually written rather than by whether the row was
    // formatted with spaces inside it.
    let close = row.text.rfind('}')?;
    let kept = row.text[..close].trim_end();
    // `{` or `|` last means the row has no fields — `{}`, or a tail on its own
    // — and a leading comma would make it `{, db: Db }`.
    let separator = if kept.ends_with('{') || kept.ends_with('|') { "" } else { "," };
    Some(Fix {
        title,
        range: TextRange::new(row.range.start() + TextSize::of(kept), row.range.end()),
        replacement: format!("{separator} {entry} }}"),
    })
}

/// `raises A + B` is an open union, so the entry is one more term.
fn add_to_raises(entry: &str, sig: &Signature) -> Option<Fix> {
    let title = format!("Add `{entry}` to this function's `raises` clause");
    let Some(row) = &sig.raises_row else {
        // After the `with` row when there is one: `raises` before `with` is a
        // syntax error, so the return type is the right place only when the
        // function has no `with` clause.
        let at = sig.with_row.as_ref().map_or(sig.clauses_at, |with| with.range.end());
        return Some(Fix {
            title,
            range: TextRange::empty(at),
            replacement: format!(" raises {entry}"),
        });
    };
    // Appended rather than rewritten, so a row spelled `'e + HttpError` keeps
    // its tail in front and stays the row somebody wrote.
    let kept = row.text.trim_end();
    Some(Fix {
        title,
        range: TextRange::new(row.range.start() + TextSize::of(kept), row.range.end()),
        replacement: format!(" + {entry}"),
    })
}

/// An import nobody uses, taken out of the list it is in.
///
/// **The comma is the whole difficulty.** The diagnostic covers the name and
/// nothing else, and deleting just that leaves `{List, , print}`, which does
/// not parse. So the range grows to swallow one separator: the one after the
/// name, or the one before it when the name is last. A list with a single
/// entry has no separator and the whole import goes.
fn for_unused_import(range: TextRange, at: &str, source: &str) -> Option<Fix> {
    let start = usize::from(range.start());
    let end = usize::from(range.end());
    if end > source.len() || source.get(start..end) != Some(at) {
        return None;
    }

    let after = &source[end..];
    let trailing = after.len() - after.trim_start().len();
    if after[trailing..].starts_with(',') {
        // `X, Y` — take the comma and the space after it.
        let comma = trailing + 1;
        let gap = after[comma..].len() - after[comma..].trim_start_matches(' ').len();
        return Some(Fix {
            title: format!("Remove the unused import `{at}`"),
            range: TextRange::new(range.start(), range.end() + text_size(comma + gap)),
            replacement: String::new(),
        });
    }

    let before = &source[..start];
    let kept = before.trim_end_matches(' ');
    if kept.ends_with(',') {
        // `Y, X` — take the comma in front instead.
        let back = before.len() - kept.len() + 1;
        return Some(Fix {
            title: format!("Remove the unused import `{at}`"),
            range: TextRange::new(range.start() - text_size(back), range.end()),
            replacement: String::new(),
        });
    }

    // No separator on either side means a list with one name in it, and there
    // is nothing safe to do with the `import` line holding it. The lint refuses
    // to fire in that case anyway -- it reports a name only when another name
    // in the same list survives -- so this is a guard rather than a case.
    None
}

/// `` `y` is bound and never read. Delete it, or rename it to `_y` `` — the
/// second of those, which is the one that is always safe.
///
/// **Two edits are named and only one of them is unambiguous.** Deleting a
/// binding means deciding what to do with its initializer, which may be the
/// call that does the work; prefixing it is a rename of one token and changes
/// nothing else. So this offers the rename and leaves the deletion to a person
/// who has read the line.
fn for_unused_binding(range: TextRange, at: &str) -> Option<Fix> {
    if at.is_empty() || at.starts_with('_') || !at.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(Fix {
        title: format!("Rename it to `_{at}` to say it is deliberate"),
        range,
        replacement: format!("_{at}"),
    })
}

/// `` cannot find `prnt` in this scope; did you mean `print`? `` — so mean it.
fn for_misspelling(message: &str, range: TextRange) -> Option<Fix> {
    // Not every "did you mean" is about a name in a body: the manifest reader
    // writes one about a key in `khora.toml`, whose range is not source at all.
    if !message.starts_with("cannot find `") {
        return None;
    }
    let meant = message.rsplit_once("did you mean `")?.1.strip_suffix("`?")?;
    if meant.is_empty() {
        return None;
    }
    Some(Fix {
        title: format!("Change it to `{meant}`"),
        range,
        replacement: meant.to_string(),
    })
}

/// `` this `Point` is missing `y` `` — so add it.
///
/// The field is written with `todo()` for a value, for the reason the match
/// arms are: a plausible default would be a wrong answer where the error was a
/// refusal.
///
/// **The literal has to be found rather than read off the diagnostic.** The
/// checker points at the last field it did read, not at the braces around it,
/// so the closing brace is found by scanning forward through the source and
/// counting nesting — the new field goes just before it, after whatever was
/// written last.
fn for_missing_field(message: &str, range: TextRange, source: &str) -> Option<Fix> {
    let field = message.rsplit_once(" is missing `")?.1.strip_suffix('`')?;
    // `this impl is missing `m` from `T`` ends in a backtick too, and names a
    // method rather than a field. A suffix with a backtick inside it is that.
    if field.is_empty() || field.contains('`') {
        return None;
    }
    let from = usize::from(range.end());
    let close = from + closing_brace(source.get(from..)?)?;
    let before = source[..close].trim_end();
    // `{` last means the literal has no fields yet, and a leading comma would
    // make it `{, y: todo() }`.
    let separator = if before.ends_with('{') { "" } else { "," };
    Some(Fix {
        title: format!("Add the missing field `{field}`"),
        range: TextRange::new(text_size(before.len()), text_size(close)),
        replacement: format!("{separator} {field}: todo() "),
    })
}

/// Where the brace closing the literal this sits inside is, counting nesting.
///
/// `None` where the text runs out first, or where a `;` or a `)` arrives at
/// depth zero — both mean the scan left the literal without finding its end,
/// and inserting a field into whatever came next would be a guess.
fn closing_brace(rest: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (at, c) in rest.char_indices() {
        match c {
            '{' | '[' | '(' => depth += 1,
            '}' if depth == 0 => return Some(at),
            '}' | ']' | ')' => depth = depth.checked_sub(1)?,
            ';' if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// A byte count as a `TextSize`, which is what every range here is built from.
fn text_size(bytes: usize) -> TextSize {
    TextSize::new(bytes as u32)
}

/// `` the call needs `!`: write `f(..)!` `` — so write it.
///
/// **The message already contains the edit**, which is this module's whole
/// rule for what qualifies. A call that can leave the function is marked at
/// the call rather than at the signature, and the mark is one character in one
/// place: there is nothing to choose.
fn for_missing_try(message: &str, range: TextRange, at: &str) -> Option<Fix> {
    if !message.contains("so the call needs `!`") {
        return None;
    }
    // Appended to what the diagnostic covers rather than inserted at an
    // offset, because the range is the call and the `!` goes after all of it.
    let trimmed = at.trim_end();
    if trimmed.is_empty() || trimmed.ends_with('!') {
        return None;
    }
    Some(Fix {
        title: "Add `!` to say this call can leave the function".to_string(),
        range: TextRange::new(range.start() + TextSize::of(trimmed), range.end()),
        replacement: at[trimmed.len()..].to_string() + "!",
    })
}

/// `` this `match` is not exhaustive: pattern `Color::Blue` not covered `` — so cover
/// it. A `catch` is told the same, and its arms are written the same way.
///
/// **The checker names the pattern, which is the part a person cannot work
/// out from the error.** Writing the arm from there is mechanical: it goes
/// before the closing brace, indented like the arms above it, with a body of
/// `todo()` so the case is marked rather than answered. An arm that silently
/// returned a plausible value would turn a refusal into a wrong answer, which
/// is the one outcome worse than an error.
///
/// `std::core::todo` is generic in its result, so the arm type-checks against
/// whatever its neighbors produce and the file compiles with the hole in it;
/// running that arm stops the program and says so. Where `todo` is not
/// imported the result is "cannot find `todo` in this scope", which the
/// auto-import action already answers -- so the follow-up is one click and the
/// program then builds, which writing `()` here never achieved.
fn for_missing_arms(message: &str, range: TextRange, at: &str) -> Option<Fix> {
    if !message.contains("not exhaustive") {
        return None;
    }
    // A `for` is told the same about its pattern, and has a body where a
    // `match` has arms.
    if at.trim_start().starts_with("for ") {
        return None;
    }
    // The checker joins several with `, ` between backticks, and all of them
    // are missing, so all of them are written. One arm at a time would mean
    // applying the same action once per case with a recompile between.
    let named = message.rsplit_once("pattern `")?.1.rsplit_once("` not covered")?.0;
    let patterns: Vec<&str> = named.split("`, `").filter(|p| !p.is_empty()).collect();
    if patterns.is_empty() {
        return None;
    }

    // The closing brace of the `match`, and the indentation of whatever the
    // last arm was written at. Read from the text the diagnostic covers, so a
    // file indented with tabs gets tabs.
    let close = at.rfind('}')?;
    let before = &at[..close];
    let last = before.rfind('\n')? + 1;
    let indent: String =
        before[last..].chars().take_while(|c| c.is_whitespace() && *c != '\n').collect();
    let inner = if indent.is_empty() { "  ".to_string() } else { indent.clone() };

    // **Written as the message has them.** It spells every case with its type,
    // the inner ones too, so what is inserted matches cases rather than
    // binding names: `Option::Some(None)` would take every `Some`.
    let title = match patterns.as_slice() {
        [one] => format!("Add the missing `{one}` arm"),
        many => format!("Add the {} missing arms", many.len()),
    };
    let written: String = patterns
        .iter()
        .map(|pattern| format!("{inner}{pattern} => todo(),\n"))
        .collect();
    Some(Fix {
        title,
        range: TextRange::empty(range.start() + TextSize::of(before)),
        replacement: format!("{written}{indent}"),
    })
}

/// The two parser messages that name a keyword to swap.
///
/// Both are pinned by tests in `khora-syntax`, so the exact-match here cannot
/// rot without something failing that says so.
fn for_parse_error(message: &str, range: TextRange) -> Vec<Fix> {
    if message.contains("`export` is spelled `pub`") {
        return vec![Fix {
            title: "Replace `export` with `pub`".to_string(),
            range,
            replacement: "pub".to_string(),
        }];
    }
    if message.contains("a binding at module level is a `const`, not a `let`") {
        return vec![Fix {
            title: "Replace `let` with `const`".to_string(),
            range,
            replacement: "const".to_string(),
        }];
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range() -> TextRange {
        TextRange::new(0.into(), 6.into())
    }

    #[test]
    fn a_discarded_result_is_offered_a_binding() {
        let fixes = for_diagnostic("", Some("discarded-result"), range(), "db.execute(sql)!;", "", None);
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0].replacement, "let _ = db.execute(sql)!;");
    }

    #[test]
    fn the_renamed_keyword_is_offered_the_rename() {
        let fixes = for_diagnostic("`export` is spelled `pub`", None, range(), "export", "", None);
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0].replacement, "pub");
    }

    #[test]
    fn a_module_level_let_is_offered_a_const() {
        let fixes = for_diagnostic(
            "a binding at module level is a `const`, not a `let`",
            None,
            range(),
            "let",
            "",
            None,
        );
        assert_eq!(fixes[0].replacement, "const");
    }

    /// **A lint whose fix is a judgment gets no action**, which is the rule
    /// this file exists to hold: an action applied by somebody who read four
    /// words of the message must not guess.
    #[test]
    fn a_lint_that_needs_a_decision_is_offered_nothing() {
        assert!(for_diagnostic("", Some("unused-capability"), range(), "", "", None).is_empty());
        assert!(for_diagnostic("", Some("reference-cycle"), range(), "", "", None).is_empty());
    }

    #[test]
    fn an_ordinary_type_error_is_offered_nothing() {
        assert!(for_diagnostic("expected `Int`, found `String`", None, range(), "x", "", None)
            .is_empty());
    }

    /// The qualified name the message spells out, in place of the bare one.
    #[test]
    fn a_bare_case_name_is_qualified_in_place() {
        let message = "`Red` is a case of `Color`, and a bare name in a pattern binds rather \
                       than matching one -- this would match every `Color`. Write `Color::Red` \
                       to match the case, or pick another name to bind the value";
        let fixes = for_diagnostic(message, None, range(), "Red", "", None);
        assert_eq!(fixes.len(), 1, "{fixes:?}");
        assert_eq!(fixes[0].replacement, "Color::Red");
        assert_eq!(fixes[0].range, range());
    }

    /// **Not when the type also has to be imported**: that is two edits, one
    /// of them elsewhere in the file, and applying half of it leaves a name
    /// that does not resolve.
    #[test]
    fn a_bare_case_name_whose_type_needs_importing_is_offered_nothing() {
        let message = "`Light` is a case of `Shade`, and a bare name in a pattern binds rather \
                       than matching one -- this would match every `Shade`. Write `Shade::Light` \
                       (with `Shade` imported from `xmod::errs`) to match the case, or pick \
                       another name to bind the value";
        assert!(for_diagnostic(message, None, range(), "Light", "", None).is_empty());
    }

    /// A2's suggestion, made an edit: the case it was one typo away from.
    #[test]
    fn a_misspelled_case_is_replaced_by_the_suggested_case() {
        let message = "`Color` has no case `Gren`. Did you mean `Color::Green`?";
        let fixes = for_diagnostic(message, None, range(), "Gren", "", None);
        assert_eq!(fixes.len(), 1, "{fixes:?}");
        assert_eq!(fixes[0].replacement, "Color::Green");
        assert_eq!(fixes[0].range, range());
    }

    /// With no near case the message names a rule, not an edit.
    #[test]
    fn a_capitalized_name_near_no_case_is_offered_nothing() {
        let message = "`Color` has no case `Other`. A name in a pattern that starts with a \
                       capital letter must be a case; bind the value with a lower-case name.";
        assert!(for_diagnostic(message, None, range(), "Other", "", None).is_empty());
    }

    /// A signature over one line, with the offsets read out of it rather than
    /// counted by hand -- a test that miscounts a column proves nothing.
    fn signature(text: &str) -> (String, Signature) {
        let with_row = text.find("with ").map(|at| {
            let start = at + "with ".len();
            let end = text[start..].find('}').expect("a with row ends") + start + 1;
            Row {
                range: TextRange::new((start as u32).into(), (end as u32).into()),
                text: text[start..end].to_string(),
            }
        });
        let raises_row = text.find("raises ").map(|at| {
            let start = at + "raises ".len();
            let end = text[start..].find(" {").map_or(text.len(), |o| o + start);
            Row {
                range: TextRange::new((start as u32).into(), (end as u32).into()),
                text: text[start..end].to_string(),
            }
        });
        let arrow = text.find("-> ").expect("a return type") + "-> ".len();
        let clauses_at = arrow + text[arrow..].find(' ').unwrap_or(text.len() - arrow);
        (
            text.to_string(),
            Signature { clauses_at: (clauses_at as u32).into(), with_row, raises_row },
        )
    }

    /// What an editor would end up with, so the assertions read as source.
    fn applied(text: &str, fix: &Fix) -> String {
        let mut out = text.to_string();
        out.replace_range(
            usize::from(fix.range.start())..usize::from(fix.range.end()),
            &fix.replacement,
        );
        out
    }

    const NEEDS_DB: &str = "`load` needs `db: Db`, which this function does not require";
    const NEEDS_ERR: &str = "`load` needs `DbError`, which this function does not raise";

    #[test]
    fn a_missing_capability_is_added_to_the_row_that_is_there() {
        let (text, sig) = signature("fn main() -> Int with { log: Log } { load() }");
        let fixes = for_diagnostic(NEEDS_DB, None, range(), "load()", "", Some(&sig));
        assert_eq!(fixes.len(), 1);
        assert_eq!(applied(&text, &fixes[0]), "fn main() -> Int with { log: Log, db: Db } { load() }");
    }

    /// The message goes on to show the row to write, and the edit is still
    /// read out of the front of it.
    #[test]
    fn a_missing_capability_is_added_when_the_message_shows_the_row() {
        let (text, sig) = signature("fn run() -> Int { load() }");
        let message = format!("{NEEDS_DB}. Add `with {{ db: Db }}` to `run`, after its return type");
        let fixes = for_diagnostic(&message, None, range(), "load()", "", Some(&sig));
        assert_eq!(applied(&text, &fixes[0]), "fn run() -> Int with { db: Db } { load() }");
    }

    /// **A row on `main`, on a test or a failure out of an export is a second
    /// error**, so an action that wrote one would trade one for another.
    #[test]
    fn a_clause_an_entry_point_cannot_have_is_not_offered() {
        let (_, sig) = signature("fn main() -> Int { load() }");
        for message in [
            format!("{NEEDS_DB}. `main` is where the program starts, so it makes its own: `with {{ db: .. }} {{ .. }}` around the call"),
            format!("{NEEDS_DB}. A `test` or `bench` has no caller, so it makes its own: `with {{ db: .. }} {{ .. }}` around the call"),
            format!("{NEEDS_DB}. `load` is called from outside the program, so it makes its own: `with {{ db: .. }} {{ .. }}` around the call"),
            format!("{NEEDS_DB}, and this `main` is not a program's: a package's programs are `src/main.kh` and each file in `src/bin`"),
            format!("{NEEDS_DB}. The signature of `Desk::ask` is the trait `Ask`'s, so write `with {{ db: Db }}` in both"),
            format!("{NEEDS_ERR}. Declare `raises DbError` on `Desk::ask` and in the trait `Ask`, or handle it here with `catch {{ .. }}`"),
            format!("{NEEDS_ERR}. `size` is called from C, which cannot receive a failure: handle it here with `catch {{ .. }}`"),
        ] {
            assert!(for_diagnostic(&message, None, range(), "load()", "", Some(&sig)).is_empty(), "{message}");
        }
    }

    #[test]
    fn a_function_with_no_with_clause_is_given_one() {
        let (text, sig) = signature("fn main() -> Int { load() }");
        let fixes = for_diagnostic(NEEDS_DB, None, range(), "load()", "", Some(&sig));
        assert_eq!(applied(&text, &fixes[0]), "fn main() -> Int with { db: Db } { load() }");
    }

    /// **The clause lands before an existing `raises`**, which is the order
    /// every signature in `std` is written in.
    #[test]
    fn a_with_clause_goes_in_front_of_the_raises_clause() {
        let (text, sig) = signature("fn main() -> Int raises IoError { load() }");
        let fixes = for_diagnostic(NEEDS_DB, None, range(), "load()", "", Some(&sig));
        assert_eq!(
            applied(&text, &fixes[0]),
            "fn main() -> Int with { db: Db } raises IoError { load() }"
        );
    }

    /// An empty row takes no comma, and a row that is only a tail takes none
    /// either -- `{, db: Db }` and `{ 'e |, db: Db }` are both nonsense.
    #[test]
    fn an_empty_row_is_not_given_a_leading_comma() {
        for (before, after) in [
            ("fn main() -> Int with {} { load() }", "fn main() -> Int with { db: Db } { load() }"),
            (
                "fn main() -> Int with { 'e | } { load() }",
                "fn main() -> Int with { 'e | db: Db } { load() }",
            ),
        ] {
            let (text, sig) = signature(before);
            let fixes = for_diagnostic(NEEDS_DB, None, range(), "load()", "", Some(&sig));
            assert_eq!(applied(&text, &fixes[0]), after, "from {before}");
        }
    }

    #[test]
    fn a_missing_error_becomes_another_term_of_the_union() {
        let (text, sig) = signature("fn main() -> Int raises 'e + IoError { load() }");
        let fixes = for_diagnostic(NEEDS_ERR, None, range(), "load()", "", Some(&sig));
        assert_eq!(
            applied(&text, &fixes[0]),
            "fn main() -> Int raises 'e + IoError + DbError { load() }"
        );
    }

    #[test]
    fn a_function_that_raises_nothing_is_given_a_raises_clause() {
        let (text, sig) = signature("fn main() -> Int { load() }");
        let fixes = for_diagnostic(NEEDS_ERR, None, range(), "load()", "", Some(&sig));
        assert_eq!(applied(&text, &fixes[0]), "fn main() -> Int raises DbError { load() }");
    }

    /// **A `raises` clause lands after an existing `with`**, because `raises`
    /// in front of `with` is a syntax error: a fix that wrote it would turn
    /// one diagnostic into another.
    #[test]
    fn a_raises_clause_goes_after_the_with_clause() {
        let (text, sig) = signature("fn main() -> Int with { log: Log } { load() }");
        let fixes = for_diagnostic(NEEDS_ERR, None, range(), "load()", "", Some(&sig));
        let after = applied(&text, &fixes[0]);
        assert_eq!(after, "fn main() -> Int with { log: Log } raises DbError { load() }");
        assert!(khora_syntax::parse(&format!("module m;\n{after}\n")).errors().is_empty(), "{after}");
    }

    /// The advice after the words the fix is found by does not hide them. Where
    /// it says a clause is no answer,
    /// `a_clause_an_entry_point_cannot_have_is_not_offered`.
    #[test]
    fn the_advice_after_a_missing_clause_is_read() {
        let (text, sig) = signature("fn load_all() -> Int { load() }");
        let raises = format!("{NEEDS_ERR}. Declare `raises DbError` on `load_all`, or handle it here with `catch {{ .. }}`");
        let fixes = for_diagnostic(&raises, None, range(), "load()", "", Some(&sig));
        assert_eq!(applied(&text, &fixes[0]), "fn load_all() -> Int raises DbError { load() }");
    }

    /// **Nothing is offered without a signature to edit**, which is the state a
    /// diagnostic at module level arrives in.
    #[test]
    fn a_missing_clause_outside_a_function_is_offered_nothing() {
        assert!(for_diagnostic(NEEDS_DB, None, range(), "load()", "", None).is_empty());
    }
}
