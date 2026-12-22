//! `version = "..."` on a dependency: which releases it accepts.
//!
//! **Every requirement starts from a minimum**, because Minimal Version
//! Selection chooses, for each package, the highest minimum anybody asked
//! for and never the newest release. An upper bound is a check on that
//! choice rather than a preference: nothing above the highest minimum is
//! ever picked, so `<0.7` can only turn a choice into an error naming who
//! asked for what, never into a different version.
//!
//! The forms, and what each accepts:
//!
//! - `"0.5"`, `"^0.5.1"`: that version or a later one on its *line*. A line is
//!   what the compatibility policy promises across: the major version from
//!   1.0 on, `0.minor` before it, and the exact patch at `0.0.z`. Cargo's
//!   caret rule.
//! - `"=0.5.1"`: that version and no other.
//! - `">=0.5, <0.7"`: anything in the range, across lines. `<=` takes a full
//!   version; a missing upper bound means none.
//!
//! **What is refused, and why each is not accepted-and-ignored:** `~` and
//! `*` (a range says the same thing explicitly), a requirement with no
//! minimum (`<2` would have MVS choose from nothing), a strict `>` (a minimum
//! is a version somebody tested against, so it is inclusive), build
//! metadata (it is not part of a version's order, so it would name two
//! releases as one), and a leading `v` (the tag has one; the version does
//! not).
//!
//! A pre-release is accepted only by a requirement that names a pre-release
//! of the same `major.minor.patch`: `"1.3.0-rc.1"` accepts `1.3.0-rc.2`, and
//! `"1.2"` accepts neither. A release candidate is something a person opts
//! into, not something a minimum drifts onto.

use std::fmt;

use crate::semver::Version;

/// A parsed `version = "..."` requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    /// The lowest version accepted. What MVS compares.
    pub minimum: Version,
    /// What else limits it.
    pub bound: Bound,
    /// The text as written, trimmed, for messages and for `khora update` to
    /// rewrite in the same form.
    text: String,
}

/// What a requirement accepts above its minimum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bound {
    /// `"1.2"` or `"^1.2"`: the minimum's line.
    Line,
    /// `"=1.2.3"`: only the minimum.
    Exact,
    /// `">=0.5, <0.7"`: up to the upper bound, or anything when there is none.
    Range(Option<Upper>),
}

/// The top of a range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upper {
    /// The bound.
    pub version: Version,
    /// `<=` rather than `<`.
    pub inclusive: bool,
}

impl Requirement {
    /// Parses a requirement, with a message saying what is wrong and what to
    /// write instead.
    pub fn parse(text: &str) -> Result<Requirement, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("a version requirement is empty; write a minimum, such as \"1.2\"".to_string());
        }
        let refused = |why: &str| Err(format!("`{text}`: {why}"));
        if text.starts_with('~') {
            return refused(
                "`~` is not a form this takes. \"1.2\" already means 1.2.0 or a later \
                 compatible release; to stop before 1.3, write \">=1.2, <1.3\"",
            );
        }
        if text.contains('*') || text.split(['.', ',', ' ']).any(|part| part == "x" || part == "X") {
            return refused(
                "a wildcard has no minimum, and a requirement starts from one. Write the \
                 oldest version that works, such as \"1.2\"",
            );
        }
        if text.contains(',') || text.starts_with('>') || text.starts_with('<') {
            return Requirement::range(text);
        }
        let (bound, rest) = if let Some(rest) = text.strip_prefix('=') {
            (Bound::Exact, rest.trim())
        } else if let Some(rest) = text.strip_prefix('^') {
            (Bound::Line, rest.trim())
        } else {
            (Bound::Line, text)
        };
        let minimum = match bound {
            Bound::Exact => full(text, rest)?,
            Bound::Line | Bound::Range(_) => partial(text, rest)?,
        };
        Ok(Requirement { minimum, bound, text: text.to_string() })
    }

    /// `">=a"`, `">=a, <b"`, `">=a, <=b"`.
    fn range(text: &str) -> Result<Requirement, String> {
        let mut minimum: Option<Version> = None;
        let mut upper: Option<Upper> = None;
        for part in text.split(',').map(str::trim) {
            if let Some(rest) = part.strip_prefix(">=") {
                if minimum.replace(partial(text, rest.trim())?).is_some() {
                    return Err(format!("`{text}` has two minimums; keep one"));
                }
            } else if let Some(rest) = part.strip_prefix("<=") {
                let version = full(text, rest.trim())?;
                if upper.replace(Upper { version, inclusive: true }).is_some() {
                    return Err(format!("`{text}` has two upper bounds; keep one"));
                }
            } else if let Some(rest) = part.strip_prefix('<') {
                let version = partial(text, rest.trim())?;
                if upper.replace(Upper { version, inclusive: false }).is_some() {
                    return Err(format!("`{text}` has two upper bounds; keep one"));
                }
            } else if let Some(rest) = part.strip_prefix('>') {
                return Err(format!(
                    "`{text}`: a minimum is a version somebody built against, so it is \
                     inclusive. Write `>={}`",
                    rest.trim()
                ));
            } else {
                return Err(format!(
                    "`{text}`: `{part}` is not a bound. A range is written \">=0.5, <0.7\""
                ));
            }
        }
        let Some(minimum) = minimum else {
            return Err(format!(
                "`{text}` has no minimum. The version chosen is the highest minimum anybody \
                 asked for, so a requirement needs one: write \">=<oldest that works>, {text}\""
            ));
        };
        if let Some(top) = &upper {
            let empty = if top.inclusive { top.version < minimum } else { top.version <= minimum };
            if empty {
                return Err(format!("`{text}` accepts no version at all: its upper bound is not above its minimum"));
            }
        }
        Ok(Requirement { minimum, bound: Bound::Range(upper), text: text.to_string() })
    }

    /// Whether `version` meets this requirement.
    pub fn accepts(&self, version: &Version) -> bool {
        use std::cmp::Ordering;
        if version.pre.is_some() {
            let same_release = (version.major, version.minor, version.patch)
                == (self.minimum.major, self.minimum.minor, self.minimum.patch);
            if self.minimum.pre.is_none() || !same_release {
                return false;
            }
        }
        match &self.bound {
            Bound::Line => line(version) == line(&self.minimum) && *version >= self.minimum,
            Bound::Exact => version.cmp(&self.minimum) == Ordering::Equal,
            Bound::Range(upper) => {
                *version >= self.minimum
                    && upper.as_ref().is_none_or(|top| match version.cmp(&top.version) {
                        Ordering::Less => true,
                        Ordering::Equal => top.inclusive,
                        Ordering::Greater => false,
                    })
            }
        }
    }

    /// The one line this requirement keeps to, if it keeps to one.
    ///
    /// `None` for a range, which may span lines; two requirements on
    /// different lines of a package are a conflict before any tag is read.
    pub fn line(&self) -> Option<String> {
        match self.bound {
            Bound::Line | Bound::Exact => Some(line(&self.minimum)),
            Bound::Range(_) => None,
        }
    }

    /// The same requirement, moved up to start at `to`.
    ///
    /// What `khora update` writes, in the form somebody chose: `"1.2"`
    /// becomes `"1.4.0"`, `"^1.2"` becomes `"^1.4.0"`, and a range keeps its
    /// upper bound. `"=1.2.0"` becomes `"=1.4.0"`, which `khora update` never
    /// asks for: it leaves an exact requirement where it is.
    pub fn raised_to(&self, to: &Version) -> Requirement {
        let core = Version { build: None, ..to.clone() };
        let text = match &self.bound {
            Bound::Exact => format!("={core}"),
            Bound::Line if self.text.starts_with('^') => format!("^{core}"),
            Bound::Line => core.to_string(),
            Bound::Range(None) => format!(">={core}"),
            Bound::Range(Some(top)) => {
                format!(">={core}, {}{}", if top.inclusive { "<=" } else { "<" }, top.version)
            }
        };
        Requirement { minimum: core, bound: self.bound.clone(), text }
    }

    /// What this accepts, in words, for a message that sets two askers side
    /// by side: `1.x (1.1.0 or later)`, `exactly 1.2.0`.
    pub fn describe(&self) -> String {
        match &self.bound {
            Bound::Line => format!("{} ({} or later)", line(&self.minimum), self.minimum),
            Bound::Exact => format!("exactly {}", self.minimum),
            Bound::Range(None) => format!("{} or later, on any line", self.minimum),
            Bound::Range(Some(top)) => format!(
                "{} or later, and {} {}",
                self.minimum,
                if top.inclusive { "at most" } else { "below" },
                top.version
            ),
        }
    }
}

impl fmt::Display for Requirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The compatibility line `version` belongs to, as a reader would write it:
/// `1.x`, `0.5.x`, or `0.0.3`.
pub fn line(version: &Version) -> String {
    if version.major > 0 {
        format!("{}.x", version.major)
    } else if version.minor > 0 {
        format!("0.{}.x", version.minor)
    } else {
        format!("0.0.{}", version.patch)
    }
}

/// `"1"`, `"1.2"` or `"1.2.3[-pre]"`, filled out with zeros.
fn partial(whole: &str, text: &str) -> Result<Version, String> {
    if let Some(rest) = text.strip_prefix('v') {
        return Err(format!("`{whole}`: the tag starts with `v`, and the version does not. Write `{rest}`"));
    }
    if text.contains('+') {
        return Err(format!(
            "`{whole}`: build metadata is not part of a version's order, so it cannot be \
             asked for. Leave out the `+...`"
        ));
    }
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    let parts = core.split('.').count();
    let filled = match (parts, pre) {
        (3, _) => text.to_string(),
        (1, None) => format!("{core}.0.0"),
        (2, None) => format!("{core}.0"),
        _ => {
            return Err(format!(
                "`{whole}`: a pre-release names all three numbers, as in `1.3.0-rc.1`"
            ))
        }
    };
    Version::parse(&filled).map_err(|why| format!("`{whole}`: {why}"))
}

/// A version with all three numbers.
fn full(whole: &str, text: &str) -> Result<Version, String> {
    if text.split('-').next().is_some_and(|core| core.split('.').count() != 3) {
        return Err(format!(
            "`{whole}`: an exact version or an inclusive upper bound names all three \
             numbers, as in `=1.2.3`"
        ));
    }
    partial(whole, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(text: &str) -> Requirement {
        Requirement::parse(text).unwrap_or_else(|why| panic!("`{text}` should parse: {why}"))
    }

    fn v(text: &str) -> Version {
        Version::parse(text).expect("a version")
    }

    #[test]
    fn short_requirements_are_minimums_on_a_line() {
        assert_eq!(req("1").minimum.to_string(), "1.0.0");
        assert_eq!(req("1.2").minimum.to_string(), "1.2.0");
        assert_eq!(req("^0.5.1").minimum.to_string(), "0.5.1");
        assert_eq!(req("1.3.0-rc.1").minimum.to_string(), "1.3.0-rc.1");
        assert!(req("0.5").accepts(&v("0.5.9")));
        assert!(!req("0.5").accepts(&v("0.6.0")), "0.5 and 0.6 are separate lines");
        assert!(!req("0.5.1").accepts(&v("0.5.0")));
        assert!(req("1.2").accepts(&v("1.9.0")));
        assert!(!req("1.2").accepts(&v("2.0.0")));
        assert!(!req("0.0.3").accepts(&v("0.0.4")), "at 0.0.z the line is the patch");
    }

    #[test]
    fn exact_and_range_requirements_accept_what_they_say() {
        assert!(req("=0.5.1").accepts(&v("0.5.1")));
        assert!(!req("=0.5.1").accepts(&v("0.5.2")));
        let range = req(">=0.5, <0.7");
        assert!(range.accepts(&v("0.5.0")) && range.accepts(&v("0.6.9")));
        assert!(!range.accepts(&v("0.7.0")) && !range.accepts(&v("0.4.9")));
        assert!(!range.accepts(&v("0.8.0")) && !range.accepts(&v("1.0.0")), "nothing above the bound");
        assert_eq!(range.line(), None, "a range may span lines");
        assert!(req(">=1.0, <=1.4.0").accepts(&v("1.4.0")));
        assert!(req(">=1").accepts(&v("7.0.0")));
    }

    #[test]
    fn a_pre_release_is_accepted_only_when_named() {
        assert!(!req("1.2").accepts(&v("1.3.0-rc.1")));
        assert!(!req(">=1.0").accepts(&v("1.3.0-rc.1")));
        assert!(req("1.3.0-rc.1").accepts(&v("1.3.0-rc.2")));
        assert!(req("1.3.0-rc.1").accepts(&v("1.3.0")));
        assert!(!req("1.3.0-rc.1").accepts(&v("1.4.0-rc.1")));
    }

    #[test]
    fn forms_without_a_minimum_or_with_no_meaning_are_refused_with_the_reason() {
        for (text, says) in [
            ("~1.2", "\">=1.2, <1.3\""),
            ("*", "wildcard"),
            ("1.x", "wildcard"),
            ("<2", "has no minimum"),
            (">1.2", "inclusive"),
            ("=1.2", "all three numbers"),
            ("1.2.3+build", "build metadata"),
            ("v1.2", "write `1.2`"),
            ("1.3-rc.1", "all three numbers"),
            (">=1.2, <1.2", "accepts no version"),
            (">=1, >=2", "two minimums"),
        ] {
            let why = Requirement::parse(text).expect_err(text);
            assert!(why.to_lowercase().contains(&says.to_lowercase()), "`{text}`: {why}");
        }
    }

    #[test]
    fn raising_keeps_the_form_somebody_wrote() {
        let to = v("1.4.0");
        assert_eq!(req("1.2").raised_to(&to).to_string(), "1.4.0");
        assert_eq!(req("^1.2").raised_to(&to).to_string(), "^1.4.0");
        assert_eq!(req("=1.2.0").raised_to(&to).to_string(), "=1.4.0");
        assert_eq!(req(">=1.0, <2").raised_to(&to).to_string(), ">=1.4.0, <2.0.0");
        let raised = req(">=1.0, <2").raised_to(&to);
        assert_eq!(Requirement::parse(&raised.to_string()), Ok(raised.clone()), "it parses back");
    }

    #[test]
    fn lines_follow_the_caret_rule() {
        assert_eq!(line(&v("1.2.3")), "1.x");
        assert_eq!(line(&v("0.5.1")), "0.5.x");
        assert_eq!(line(&v("0.0.3")), "0.0.3");
    }
}
