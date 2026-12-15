//! `khora test --format json` and `--format junit`: what a test run says to
//! a program rather than to a person.
//!
//! **What this prevents: a CI system that cannot read a Khora test run.**
//! `test a ... ok` is for a reader; a CI dashboard wants one record per test
//! with its failure and its output, and the common shape for that is a JUnit
//! document. The test executable writes JSON events (`khora_rt::testing`), one
//! per line; `json` passes them through, and `junit` is built here from them,
//! because only the driver sees every member of a workspace and how each run
//! ended -- one document has to cover all of them, and has to be finished even
//! when a run ends early on a trap nothing could contain.

use std::fmt::Write as _;

/// How `khora test` reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum TestFormat {
    /// `test a ... ok`, a line per test and a summary.
    Human,
    /// One JSON object per line, as the test executable writes them.
    Json,
    /// One JUnit XML document on stdout, for the whole run.
    Junit,
}

/// One package's run, as a JUnit `testsuite`.
#[derive(Debug)]
pub(crate) struct Suite {
    name: String,
    cases: Vec<Case>,
    /// Why the run did not finish, when it did not: no `run_finished` event.
    ended: Option<String>,
    /// The run's own `duration_ms`, in seconds, when it reported one.
    time: f64,
    /// Lines on stdout that were not events: something the test executable
    /// did not write, such as a C library's `printf`.
    stray: String,
    /// How many tests the filter left out, from `run_started`.
    filtered_out: u64,
}

/// One test, as a JUnit `testcase`.
#[derive(Debug)]
struct Case {
    name: String,
    time: f64,
    outcome: Outcome,
    output: String,
}

/// How one test ended, as far as the events said.
///
/// **Matched exhaustively** in the counts and the rendering, so a new way to
/// end is counted and written, not dropped by a catch-all.
#[derive(Debug)]
enum Outcome {
    Passed,
    /// A `test_failed` event: its `kind`, `message` and `location`.
    Failed { kind: String, message: String, location: Option<String> },
    /// A `run_ended` event named this test: it ended the run, saying
    /// `message`.
    EndedRun { message: String },
    /// A `not_run` event: another test ended the run first.
    NotRun { reason: String },
    /// Named by `run_started` and in no later event: the process ended
    /// without saying how this test went.
    NotReported,
}

impl Suite {
    /// A package whose tests did not compile, as one errored test case: a CI
    /// system shows that run red rather than as a suite with nothing in it.
    pub(crate) fn not_built(name: &str, why: &str) -> Suite {
        Suite {
            name: name.to_string(),
            cases: Vec::new(),
            ended: Some(why.to_string()),
            time: 0.0,
            stray: String::new(),
            filtered_out: 0,
        }
    }

    /// A run whose events went straight to stdout (`json`): only how the
    /// process ended is known here.
    pub(crate) fn streamed(name: &str, succeeded: bool, status: &str) -> Suite {
        let mut suite = Suite::not_built(name, status);
        if succeeded {
            suite.ended = None;
        }
        suite
    }

    /// Reads a test executable's JSON events. `status` is how the process
    /// ended, for a run that did not finish to say.
    pub(crate) fn from_events(name: &str, stdout: &str, status: &str) -> Suite {
        let mut suite = Suite::not_built(name, "");
        suite.ended = Some(format!("the test run ended before it finished ({status})"));
        for line in stdout.lines() {
            let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
                suite.stray.push_str(line);
                suite.stray.push('\n');
                continue;
            };
            let text = |key: &str| event.get(key).and_then(serde_json::Value::as_str).unwrap_or("").to_string();
            let seconds = event.get("duration_ms").and_then(serde_json::Value::as_f64).unwrap_or(0.0) / 1000.0;
            match event.get("event").and_then(serde_json::Value::as_str) {
                Some("run_started") => {
                    suite.filtered_out = event.get("filtered_out").and_then(serde_json::Value::as_u64).unwrap_or(0);
                    let names = event.get("names").and_then(serde_json::Value::as_array);
                    for name in names.into_iter().flatten().filter_map(serde_json::Value::as_str) {
                        suite.cases.push(Case {
                            name: name.to_string(),
                            time: 0.0,
                            outcome: Outcome::NotReported,
                            output: String::new(),
                        });
                    }
                }
                Some(finished @ ("test_passed" | "test_failed")) => {
                    let outcome = if finished == "test_passed" {
                        Outcome::Passed
                    } else {
                        Outcome::Failed {
                            kind: text("kind"),
                            message: text("message"),
                            location: event.get("location").and_then(serde_json::Value::as_str).map(str::to_string),
                        }
                    };
                    let name = text("name");
                    let case = Case { name: name.clone(), time: seconds, outcome, output: text("output") };
                    suite.settle(case, false);
                }
                Some("not_run") => {
                    let outcome = Outcome::NotRun { reason: text("reason") };
                    suite.settle(Case { name: text("name"), time: 0.0, outcome, output: text("output") }, false);
                }
                Some("run_ended") => {
                    let message = text("message");
                    suite.ended = Some(message.clone());
                    // A test whose child outlived it can end the run after
                    // the test itself passed: the ending is what the reader
                    // needs, so it replaces the pass.
                    if let Some(name) = event.get("name").and_then(serde_json::Value::as_str) {
                        let outcome = Outcome::EndedRun { message };
                        suite.settle(Case { name: name.to_string(), time: 0.0, outcome, output: text("output") }, true);
                    }
                }
                Some("run_finished") => {
                    suite.ended = None;
                    suite.time = seconds;
                }
                // `test_started`, and anything a later runtime adds: nothing
                // a JUnit document records.
                _ => {}
            }
        }
        suite
    }

    /// Puts `case` in the place `run_started` kept for it. Two tests may
    /// share a name; each result fills the first of them still waiting --
    /// or, with `replace`, the first of that name whatever it holds.
    fn settle(&mut self, case: Case, replace: bool) {
        let waiting = self.cases.iter().position(|c| c.name == case.name && matches!(c.outcome, Outcome::NotReported));
        let place = waiting.or_else(|| replace.then(|| self.cases.iter().position(|c| c.name == case.name)).flatten());
        match place {
            Some(at) => self.cases[at] = case,
            None => self.cases.push(case),
        }
    }

    /// Whether every test in it passed and the run finished.
    pub(crate) fn passed(&self) -> bool {
        self.ended.is_none() && self.cases.iter().all(|c| matches!(c.outcome, Outcome::Passed))
    }

    /// What to say of a run that `filter` left with no test to run, if this
    /// is one: the sentence `human` prints, so the `(run)` error says why
    /// rather than only the exit status.
    pub(crate) fn nothing_matched(&self, filter: Option<&str>) -> Option<String> {
        let want = filter?;
        (self.cases.is_empty() && self.filtered_out > 0)
            .then(|| format!("no tests matching `{want}` ({} declared)", self.filtered_out))
    }

    /// (tests, failures, errors, skipped) as JUnit counts them: a failure is
    /// a test that reported failing; an error is the test that ended the run,
    /// or one the run never said anything about; skipped is a test another
    /// test's ending kept from finishing. A suite that did not compile, or
    /// ended with no test to blame, counts one error of its own.
    fn counts(&self) -> (usize, usize, usize, usize) {
        let (mut failures, mut errors, mut skipped) = (0, 0, 0);
        for case in &self.cases {
            match case.outcome {
                Outcome::Passed => {}
                Outcome::Failed { .. } => failures += 1,
                Outcome::EndedRun { .. } | Outcome::NotReported => errors += 1,
                Outcome::NotRun { .. } => skipped += 1,
            }
        }
        let own = usize::from(self.run_error().is_some());
        (self.cases.len() + own, failures, errors + own, skipped)
    }

    /// Why the run ended, when no test case already carries it: then it is
    /// a `(run)` case of its own.
    fn run_error(&self) -> Option<&str> {
        let carried = self.cases.iter().any(|c| matches!(c.outcome, Outcome::EndedRun { .. } | Outcome::NotReported));
        self.ended.as_deref().filter(|_| !carried)
    }
}

/// The JUnit document for a whole run: `testsuites`, one `testsuite` per
/// package, one `testcase` per test, `failure` for a test that failed,
/// `error` for the test that ended the run (or one the run never said
/// anything about), and `skipped` for one another test's ending kept from
/// finishing.
///
/// The shape is the common one that Jenkins, GitLab and the GitHub test
/// reporters read (`junit-10.xsd`): every attribute they require, and a
/// `system-out` per test with what it printed. Times are the runs' own, so
/// the root's `time` is the suites' sum and leaves out compiling them.
pub(crate) fn junit_document(suites: &[Suite]) -> String {
    let (mut tests, mut failures, mut errors, mut time) = (0, 0, 0, 0.0);
    for suite in suites {
        let (t, f, e, _) = suite.counts();
        tests += t;
        failures += f;
        errors += e;
        time += suite.time;
    }
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(
        out,
        "<testsuites name=\"khora test\" tests=\"{tests}\" failures=\"{failures}\" errors=\"{errors}\" time=\"{time:.3}\">"
    );
    for suite in suites {
        let (t, f, e, s) = suite.counts();
        let _ = writeln!(
            out,
            "  <testsuite name=\"{}\" tests=\"{t}\" failures=\"{f}\" errors=\"{e}\" skipped=\"{s}\" time=\"{:.3}\">",
            escape(&suite.name),
            suite.time
        );
        for case in &suite.cases {
            let _ = write!(
                out,
                "    <testcase name=\"{}\" classname=\"{}\" time=\"{:.3}\"",
                escape(&case.name),
                escape(&suite.name),
                case.time
            );
            let body = match &case.outcome {
                Outcome::Passed => String::new(),
                Outcome::Failed { kind, message, location } => {
                    let first = message.lines().next().unwrap_or("");
                    let mut text = message.clone();
                    if let Some(at) = location {
                        text.push_str("\n  at ");
                        text.push_str(at);
                    }
                    format!(
                        "      <failure type=\"{}\" message=\"{}\">{}</failure>\n",
                        escape(kind),
                        escape(first),
                        escape(&text)
                    )
                }
                Outcome::EndedRun { message } => format!(
                    "      <error type=\"run_ended\" message=\"{}\">{}</error>\n",
                    escape(message.lines().next().unwrap_or("")),
                    escape(message)
                ),
                Outcome::NotRun { reason } => format!("      <skipped message=\"{}\"/>\n", escape(reason)),
                Outcome::NotReported => {
                    let why = suite.ended.as_deref().unwrap_or("the test was never reported");
                    format!("      <error type=\"run_ended\" message=\"{}\"/>\n", escape(why))
                }
            };
            let output = if case.output.is_empty() {
                String::new()
            } else {
                format!("      <system-out>{}</system-out>\n", escape(&case.output))
            };
            if body.is_empty() && output.is_empty() {
                out.push_str("/>\n");
            } else {
                let _ = write!(out, ">\n{body}{output}    </testcase>\n");
            }
        }
        if let Some(why) = suite.run_error() {
            let _ = writeln!(
                out,
                "    <testcase name=\"(run)\" classname=\"{}\" time=\"0.000\">\n      <error type=\"run_ended\" message=\"{}\"/>\n    </testcase>",
                escape(&suite.name),
                escape(why)
            );
        }
        if !suite.stray.is_empty() {
            let _ = writeln!(out, "    <system-out>{}</system-out>", escape(&suite.stray));
        }
        out.push_str("  </testsuite>\n");
    }
    out.push_str("</testsuites>\n");
    out
}

/// `text` as XML character data or an attribute value.
///
/// **Characters XML 1.0 cannot carry at all** -- the control characters other
/// than tab, newline and carriage return -- are written as U+FFFD. A test that
/// printed a raw `\u{1}` made a document every XML parser refused, so one
/// test's output lost the whole run's report.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if u32::from(c) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENTS: &str = concat!(
        "{\"event\":\"run_started\",\"tests\":3,\"filtered_out\":0,\"names\":[\"a\",\"b <&>\",\"c\"]}\n",
        "{\"event\":\"test_started\",\"name\":\"a\"}\n",
        "{\"event\":\"test_passed\",\"name\":\"a\",\"duration_ms\":1.5,\"output\":\"\"}\n",
        "{\"event\":\"test_failed\",\"name\":\"b <&>\",\"kind\":\"trap\",\"message\":\"Int division by zero\",",
        "\"location\":\"./main.kh:9:61\",\"duration_ms\":2,\"output\":\"{\\n\\u0001\"}\n",
    );

    /// A run that finished: one failure, no errors, the output escaped.
    #[test]
    fn a_finished_run_counts_failures_and_escapes_output() {
        let mut events = EVENTS.to_string();
        events.push_str("{\"event\":\"test_passed\",\"name\":\"c\",\"duration_ms\":0,\"output\":\"\"}\n");
        events.push_str("{\"event\":\"run_finished\",\"passed\":2,\"failed\":1,\"filtered_out\":0,\"duration_ms\":4}\n");
        let suite = Suite::from_events("app", &events, "exit status: 1");
        assert!(!suite.passed());
        assert_eq!(suite.counts(), (3, 1, 0, 0));
        let doc = junit_document(&[suite]);
        assert!(doc.contains("<testcase name=\"b &lt;&amp;&gt;\" classname=\"app\" time=\"0.002\">"), "{doc}");
        assert!(doc.contains("<failure type=\"trap\" message=\"Int division by zero\">Int division by zero\n  at ./main.kh:9:61</failure>"), "{doc}");
        assert!(doc.contains("<system-out>{\n\u{FFFD}</system-out>"), "{doc}");
        assert!(doc.contains("<testsuites name=\"khora test\" tests=\"3\" failures=\"1\" errors=\"0\" time=\"0.004\">"), "{doc}");
    }

    /// A run that ended early: the unreported test is an error naming why.
    #[test]
    fn a_run_that_ended_early_reports_what_it_never_reached() {
        let suite = Suite::from_events("app", EVENTS, "signal: 11");
        assert_eq!(suite.counts(), (3, 1, 1, 0));
        let doc = junit_document(&[suite]);
        assert!(doc.contains("<testcase name=\"c\" classname=\"app\" time=\"0.000\">\n      <error type=\"run_ended\" message=\"the test run ended before it finished (signal: 11)\"/>"), "{doc}");
    }

    /// A run that says how it ended: the test that ended it is the one error,
    /// with what it printed; the test it kept from starting is skipped; a
    /// test that passed first stays passed.
    #[test]
    fn a_run_ended_event_names_the_one_error_and_the_skipped() {
        let events = concat!(
            "{\"event\":\"run_started\",\"tests\":3,\"filtered_out\":0,\"names\":[\"a\",\"b\",\"c\"]}\n",
            "{\"event\":\"test_passed\",\"name\":\"a\",\"duration_ms\":1,\"output\":\"a said\\n\"}\n",
            "{\"event\":\"not_run\",\"name\":\"c\",\"started\":false,\"reason\":\"another test ended the run before this one started\",\"output\":\"\"}\n",
            "{\"event\":\"run_ended\",\"name\":\"b\",\"message\":\"Int division by zero\",\"output\":\"b said <\\n\"}\n",
        );
        let suite = Suite::from_events("app", events, "exit status: 134");
        assert!(!suite.passed());
        assert_eq!(suite.counts(), (3, 0, 1, 1));
        let doc = junit_document(&[suite]);
        assert!(doc.contains("<testcase name=\"a\" classname=\"app\" time=\"0.001\">\n      <system-out>a said\n</system-out>"), "{doc}");
        assert!(doc.contains("<error type=\"run_ended\" message=\"Int division by zero\">Int division by zero</error>\n      <system-out>b said &lt;\n</system-out>"), "{doc}");
        assert!(doc.contains("<skipped message=\"another test ended the run before this one started\"/>"), "{doc}");
        assert!(doc.contains("skipped=\"1\""), "{doc}");
        assert!(!doc.contains("(run)"), "{doc}");
    }

    /// A run that ended outside any test still says why, as a `(run)` error.
    #[test]
    fn a_run_ended_with_no_test_named_is_a_run_error() {
        let events = concat!(
            "{\"event\":\"run_started\",\"tests\":1,\"filtered_out\":0,\"names\":[\"a\"]}\n",
            "{\"event\":\"test_passed\",\"name\":\"a\",\"duration_ms\":1,\"output\":\"\"}\n",
            "{\"event\":\"run_ended\",\"name\":null,\"message\":\"the stack ran out\",\"output\":\"\"}\n",
        );
        let suite = Suite::from_events("app", events, "signal: 11");
        assert_eq!(suite.counts(), (2, 0, 1, 0));
        let doc = junit_document(&[suite]);
        assert!(doc.contains("<testcase name=\"(run)\" classname=\"app\" time=\"0.000\">\n      <error type=\"run_ended\" message=\"the stack ran out\"/>"), "{doc}");
    }

    /// A package that did not compile is one errored case, not an empty suite.
    #[test]
    fn a_suite_that_did_not_compile_is_an_error() {
        let suite = Suite::not_built("app", "the tests did not compile");
        assert_eq!(suite.counts(), (1, 0, 1, 0));
        let doc = junit_document(&[suite]);
        assert!(doc.contains("<testcase name=\"(run)\" classname=\"app\""), "{doc}");
    }
}
