//! What a check is, how two values are compared, and the printed table.

use super::tools::run;
use std::fmt::Write as _;

/// How one value compares.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Within the margin.
    Match,
    /// A value that moves, just outside the margin: read again to be sure.
    Close,
    /// Wrong.
    Differs,
    /// The system's tool reports it but TuxVitals shows nothing.
    NotShown,
    /// Nothing to compare with (why).
    NoReference(String),
}

/// One value, as TuxVitals shows it and as the system reports it.
#[derive(Debug, Clone)]
pub struct Check {
    pub section: &'static str,
    pub item: String,
    pub shown: String,
    pub reference: String,
    pub source: String,
    pub verdict: Verdict,
}

/// How far apart two readings may be.
#[derive(Clone, Copy)]
pub(super) struct Margin {
    pub(super) abs: f64,
    pub(super) rel: f64,
    /// Read a moment apart: a little more is only "close".
    moving: bool,
}

pub(super) const EXACT: Margin = Margin {
    abs: 0.0,
    rel: 0.0,
    moving: false,
};

pub(super) fn margin(abs: f64, rel: f64) -> Margin {
    Margin {
        abs,
        rel,
        moving: false,
    }
}

pub(super) fn moving(abs: f64, rel: f64) -> Margin {
    Margin {
        abs,
        rel,
        moving: true,
    }
}

pub(super) const MIB: f64 = 1024.0 * 1024.0;

#[derive(Default)]
pub(super) struct Report {
    pub(super) checks: Vec<Check>,
    /// Tools that are missing or failed, said once each.
    pub(super) missing: Vec<String>,
}

impl Report {
    #[allow(
        clippy::too_many_arguments,
        reason = "one line of the report, told in one call"
    )]
    pub(super) fn number(
        &mut self,
        section: &'static str,
        item: impl Into<String>,
        unit: &str,
        shown: Option<f64>,
        reference: Result<Option<f64>, String>,
        source: &str,
        m: Margin,
    ) {
        let (shown_text, reference_text, verdict) = match (shown, reference) {
            (_, Err(why)) => (
                fmt(shown, unit),
                String::from("—"),
                Verdict::NoReference(why),
            ),
            (None, Ok(None)) => return,
            (Some(s), Ok(None)) => (
                fmt(Some(s), unit),
                String::from("—"),
                Verdict::NoReference(format!("{source} does not report it")),
            ),
            (None, Ok(Some(r))) => (
                String::from("(not shown)"),
                fmt(Some(r), unit),
                Verdict::NotShown,
            ),
            (Some(s), Ok(Some(r))) => {
                let allowed = m.abs.max(m.rel * r.abs());
                let diff = (s - r).abs();
                let verdict = if diff <= allowed + 1e-9 {
                    Verdict::Match
                } else if m.moving && diff <= 2.0 * allowed + 1e-9 {
                    Verdict::Close
                } else {
                    Verdict::Differs
                };
                (fmt(Some(s), unit), fmt(Some(r), unit), verdict)
            }
        };
        self.checks.push(Check {
            section,
            item: item.into(),
            shown: shown_text,
            reference: reference_text,
            source: source.to_owned(),
            verdict,
        });
    }

    /// A name for the same thing: equal once spaces, case and `(R)`/`(TM)`
    /// marks are set aside, or one holding the other (a model with and
    /// without its maker). For names only: see [`Report::word`].
    pub(super) fn text(
        &mut self,
        section: &'static str,
        item: impl Into<String>,
        shown: Option<&str>,
        reference: Result<Option<String>, String>,
        source: &str,
    ) {
        let norm = |s: &str| {
            s.to_lowercase()
                .replace("(r)", "")
                .replace("(tm)", "")
                .replace(['®', '™'], "")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        self.words(section, item, shown, reference, source, |s, r| {
            let (a, b) = (norm(s), norm(r));
            a == b || (!a.is_empty() && !b.is_empty() && (a.contains(&b) || b.contains(&a)))
        });
    }

    /// One of a few words, or an address: it has to be the same one.
    /// "discharging" holds "charging" and is its opposite.
    pub(super) fn word(
        &mut self,
        section: &'static str,
        item: impl Into<String>,
        shown: Option<&str>,
        reference: Result<Option<String>, String>,
        source: &str,
    ) {
        self.words(section, item, shown, reference, source, |s, r| {
            s.trim().eq_ignore_ascii_case(r.trim())
        });
    }

    fn words(
        &mut self,
        section: &'static str,
        item: impl Into<String>,
        shown: Option<&str>,
        reference: Result<Option<String>, String>,
        source: &str,
        same: impl Fn(&str, &str) -> bool,
    ) {
        let shown_text = shown.unwrap_or("(not shown)").to_owned();
        let (reference_text, verdict) = match reference {
            Err(why) => (String::from("—"), Verdict::NoReference(why)),
            Ok(None) => (
                String::from("—"),
                Verdict::NoReference(format!("{source} does not report it")),
            ),
            Ok(Some(r)) => {
                let verdict = match shown {
                    None => Verdict::NotShown,
                    Some(s) if same(s, &r) => Verdict::Match,
                    Some(_) => Verdict::Differs,
                };
                (r, verdict)
            }
        };
        self.checks.push(Check {
            section,
            item: item.into(),
            shown: shown_text,
            reference: reference_text,
            source: source.to_owned(),
            verdict,
        });
    }

    /// A tool's output, or the reason it is not there (said once).
    pub(super) fn tool(&mut self, program: &str, args: &[&str]) -> Result<String, String> {
        run(program, args).inspect_err(|why| {
            if !self.missing.contains(why) {
                self.missing.push(why.clone());
            }
        })
    }
}

pub(super) fn fmt(v: Option<f64>, unit: &str) -> String {
    let Some(v) = v else {
        return String::from("(not shown)");
    };
    match unit {
        "B" => {
            let (value, unit) = if v.abs() >= 1024.0 * MIB {
                (v / (1024.0 * MIB), "GiB")
            } else {
                (v / MIB, "MiB")
            };
            format!("{value:.2} {unit}")
        }
        "" => format!("{v:.0}"),
        _ if v.abs() < 10.0 && v.fract() != 0.0 => format!("{v:.2} {unit}"),
        _ if v.fract() != 0.0 => format!("{v:.1} {unit}"),
        _ => format!("{v:.0} {unit}"),
    }
}

/// The report as a table, and a line of totals.
pub fn render(checks: &[Check]) -> String {
    let mut out = String::new();
    let width = |f: fn(&Check) -> &str| {
        checks
            .iter()
            .map(|c| f(c).chars().count())
            .max()
            .unwrap_or(0)
    };
    let (wi, ws, wr) = (
        width(|c| &c.item).min(52),
        width(|c| &c.shown).min(20),
        width(|c| &c.reference).min(20),
    );
    let mut section = "";
    for c in checks {
        if c.section != section {
            section = c.section;
            let _ = writeln!(out, "\n{section}");
        }
        let (mark, note) = match &c.verdict {
            Verdict::Match => ("ok  ", String::new()),
            Verdict::Close => (
                "~   ",
                String::from("moving value, just outside the margin"),
            ),
            Verdict::Differs => ("DIFF", String::new()),
            Verdict::NotShown => ("MISS", String::new()),
            Verdict::NoReference(why) => ("-   ", why.clone()),
        };
        if c.section == "Tools" {
            let _ = writeln!(out, "  -    {note}");
            continue;
        }
        let _ = writeln!(
            out,
            "  {mark} {:<wi$}  {:>ws$}  {:>wr$}  {}{}",
            c.item,
            c.shown,
            c.reference,
            c.source,
            if note.is_empty() {
                String::new()
            } else {
                format!("  ({note})")
            },
        );
    }
    let count = |v: fn(&Verdict) -> bool| checks.iter().filter(|c| v(&c.verdict)).count();
    let _ = writeln!(
        out,
        "\n{} match, {} close, {} differ, {} not shown by TuxVitals, {} without a reference",
        count(|v| *v == Verdict::Match),
        count(|v| *v == Verdict::Close),
        count(|v| *v == Verdict::Differs),
        count(|v| *v == Verdict::NotShown),
        count(|v| matches!(v, Verdict::NoReference(_))),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins() {
        let mut r = Report::default();
        r.number(
            "S",
            "a",
            "W",
            Some(10.0),
            Ok(Some(10.4)),
            "t",
            margin(0.5, 0.0),
        );
        r.number(
            "S",
            "b",
            "W",
            Some(10.0),
            Ok(Some(10.8)),
            "t",
            moving(0.5, 0.0),
        );
        r.number(
            "S",
            "c",
            "W",
            Some(10.0),
            Ok(Some(12.0)),
            "t",
            moving(0.5, 0.0),
        );
        r.number("S", "d", "W", None, Ok(Some(3.0)), "t", EXACT);
        r.number(
            "S",
            "e",
            "W",
            Some(1.0),
            Err("x is not installed".into()),
            "t",
            EXACT,
        );
        r.text(
            "S",
            "f",
            Some("Intel(R) Core(TM) i5"),
            Ok(Some("Intel Core i5".into())),
            "t",
        );
        let v: Vec<_> = r.checks.iter().map(|c| c.verdict.clone()).collect();
        assert_eq!(
            v,
            [
                Verdict::Match,
                Verdict::Close,
                Verdict::Differs,
                Verdict::NotShown,
                Verdict::NoReference("x is not installed".into()),
                Verdict::Match
            ]
        );
        assert!(render(&r.checks).contains("1 differ"));
    }

    #[test]
    fn opposite_words_differ_though_one_holds_the_other() {
        let mut r = Report::default();
        let reference = || Ok(Some(String::from("discharging")));
        r.word("S", "a", Some("charging"), reference(), "t");
        r.word("S", "b", Some("Discharging"), reference(), "t");
        assert_eq!(r.checks[0].verdict, Verdict::Differs);
        assert_eq!(r.checks[1].verdict, Verdict::Match);
    }
}
