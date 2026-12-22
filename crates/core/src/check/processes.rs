//! Processes: ps.

use super::report::{fmt, moving, Check, Report, Verdict, MIB};
use super::tools::number;
use crate::Snapshot;

pub(super) fn compare(r: &mut Report, snap: &Snapshot) {
    let Some(p) = &snap.processes else { return };
    const S: &str = "Processes";
    let ps = r
        .tool("ps", &["-e", "--no-headers", "-o", "pid"])
        .map(|t| Some(t.lines().count() as f64));
    r.number(
        S,
        "Count",
        "",
        Some(p.processes.len() as f64),
        ps,
        "ps -e",
        moving(5.0, 0.03),
    );
    let me = std::process::id();
    let mine = p.processes.iter().find(|q| q.pid == me);
    let user = r.tool("id", &["-un"]).map(|u| Some(u.trim().to_owned()));
    r.text(
        S,
        "This check's own user",
        mine.map(|q| &*q.user),
        user,
        "id -un",
    );
    let rss = r
        .tool("ps", &["-o", "rss=", "-p", &me.to_string()])
        .map(|t| number(&t).map(|kib| kib * 1024.0));
    // TuxVitals counts a process's own memory (not the shared libraries it
    // maps), ps its resident set: more than zero and no more than that.
    if let (Some(q), Ok(Some(rss))) = (mine, &rss) {
        let shown = q.memory as f64;
        r.checks.push(Check {
            section: S,
            item: String::from("This check's own memory (at most its resident set)"),
            shown: fmt(Some(shown), "B"),
            reference: fmt(Some(*rss), "B"),
            source: String::from("ps -o rss"),
            verdict: if shown > 0.0 && shown <= rss * 1.05 + MIB {
                Verdict::Match
            } else {
                Verdict::Differs
            },
        });
    }
}
