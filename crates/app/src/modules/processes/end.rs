//! End Process and Force Stop: the confirmation dialog, the signal sent off
//! the main thread, and a look a few seconds later at what still runs.

use super::guard::{self, Act, Verdict};
use super::row::ProcessRow;
use crate::{format, toast};
use adw::prelude::*;
use corewatch_core::process::{
    details, parse_proc_stat, send_signal, ProcessSignal, ProcessSource,
};
use corewatch_core::SysRoot;
use gtk::{gio, glib};
use std::io;
use std::time::Duration;

/// How long a process gets to quit before it counts as still running.
const GRACE: Duration = Duration::from_secs(4);

/// A process by its pid and start time.
type Key = (u32, u64);

/// What the dialog is about to end.
struct Plan {
    targets: Vec<Key>,
    warning: Option<&'static str>,
}

/// The processes of a row that may be ended. `Err`: none, and why.
fn plan(process: &ProcessRow) -> Result<Plan, &'static str> {
    let members: Vec<ProcessRow> = match process.children() {
        // A group ends all its processes.
        Some(children) => children.iter::<ProcessRow>().flatten().collect(),
        None => vec![process.clone()],
    };
    let mut plan = Plan {
        targets: Vec::new(),
        warning: None,
    };
    let mut refused = "It has already ended";
    for member in &members {
        match guard::check(Act::End, member) {
            // Left out of its app: ending Corewatch halfway through would
            // leave the rest running.
            Verdict::Refuse(why) => {
                refused = why;
                continue;
            }
            Verdict::Warn(warning) => plan.warning = plan.warning.or(Some(warning)),
            Verdict::Fine => {}
        }
        plan.targets.push(member.key());
    }
    if plan.targets.is_empty() {
        Err(refused)
    } else {
        Ok(plan)
    }
}

/// Ask before ending a process, then send the signal off the main thread.
pub(crate) fn confirm_end(parent: &gtk::Widget, toasts: &adw::ToastOverlay, process: &ProcessRow) {
    let first = match plan(process) {
        Ok(plan) => plan,
        Err(why) => return toasts.add_toast(toast::plain(why)),
    };
    let name = if process.is_group() {
        process.group_name()
    } else {
        process.name()
    };
    let count = first.targets.len();
    let heading = if process.is_group() {
        format::fmt(
            format::plural(
                count,
                "End the process of “{name}”?",
                "End all {n} processes of “{name}”?",
            ),
            &[("name", &name), ("n", &count)],
        )
    } else {
        format::fmt("End “{name}”?", &[("name", &name)])
    };
    let dialog = adw::AlertDialog::new(
        Some(&heading),
        Some(first.warning.unwrap_or(
            "Unsaved work in this program may be lost. Force Stop ends it at once, without letting it clean up.",
        )),
    );
    dialog.add_responses(&[
        ("cancel", "_Cancel"),
        ("kill", "_Force Stop"),
        ("end", "_End Process"),
    ]);
    dialog.set_response_appearance("kill", adw::ResponseAppearance::Destructive);
    dialog.set_close_response("cancel");
    if first.warning.is_some() {
        // Enter must not log the user out.
        dialog.set_response_appearance("end", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
    } else {
        dialog.set_response_appearance("end", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("end"));
    }

    let toasts = toasts.clone();
    let process = process.clone();
    dialog.choose(Some(parent), gio::Cancellable::NONE, move |response| {
        let signal = match response.as_str() {
            "end" => ProcessSignal::End,
            "kill" => ProcessSignal::ForceStop,
            _ => return,
        };
        // An app may have started or ended processes while the dialog was
        // open.
        let targets = plan(&process).map_or(first.targets, |plan| plan.targets);
        glib::spawn_future_local(end(toasts, name, targets, signal));
    });
}

/// Send `signal` to every target, say what went wrong, and later what still
/// runs.
async fn end(toasts: adw::ToastOverlay, name: String, targets: Vec<Key>, signal: ProcessSignal) {
    let source = ProcessSource::detect(&SysRoot::from_env());
    let sent = targets.clone();
    let results = gio::spawn_blocking(move || {
        sent.into_iter()
            .map(|key| signal_one(source, key, signal))
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    if let Some(message) = failure_text(&results, targets.len()) {
        toasts.add_toast(toast::plain(&message));
    }
    // Those the signal reached.
    let reached: Vec<Key> = targets
        .into_iter()
        .zip(&results)
        .filter(|(_, result)| result.is_ok())
        .map(|(key, _)| key)
        .collect();
    if reached.is_empty() {
        return;
    }
    glib::timeout_future(GRACE).await;
    let left = gio::spawn_blocking(move || {
        reached
            .into_iter()
            .filter(|key| still_runs(source, *key))
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    if left.is_empty() {
        return;
    }
    if signal == ProcessSignal::ForceStop {
        toasts.add_toast(toast::plain(&format::fmt(
            "“{name}” cannot stop yet: it waits for a drive or a device",
            &[("name", &name)],
        )));
        return;
    }
    let toast = toast::plain(&format::fmt(
        format::plural(
            left.len(),
            "“{name}” is still running",
            "{n} processes of “{name}” are still running",
        ),
        &[("name", &name), ("n", &left.len())],
    ));
    toast.set_button_label(Some("_Force Stop"));
    toast.set_timeout(10);
    toast.connect_button_clicked(glib::clone!(
        #[weak]
        toasts,
        move |_| {
            // Boxed: this future holds one of its own kind.
            let again = end(
                toasts.clone(),
                name.clone(),
                left.clone(),
                ProcessSignal::ForceStop,
            );
            glib::spawn_future_local(
                Box::pin(again) as std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>
            );
        }
    ));
    toasts.add_toast(toast);
}

fn signal_one(source: ProcessSource, (pid, start): Key, signal: ProcessSignal) -> io::Result<()> {
    let result = send_signal(source, pid, start, signal);
    match &result {
        // A suspended process acts on the request to quit only once it runs
        // again. It may already be gone.
        Ok(()) if signal == ProcessSignal::End => {
            let _ = send_signal(source, pid, start, ProcessSignal::Resume);
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            tracing::warn!(pid, %error, "cannot end process");
        }
        _ => {}
    }
    result
}

/// Whether the process still runs; one that only waits for its parent to
/// take note (a zombie) does not.
fn still_runs(source: ProcessSource, (pid, start): Key) -> bool {
    let state = match source {
        ProcessSource::Direct => std::fs::read(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| parse_proc_stat(String::from_utf8_lossy(&stat).trim_end()))
            .filter(|stat| stat.start_ticks == start)
            .map(|stat| stat.state),
        ProcessSource::FlatpakHost => details(source, pid, start).ok().map(|d| d.state),
    };
    state.is_some_and(|s| !matches!(s, 'Z' | 'X'))
}

/// What to say about the signals that did not arrive; `None` when they all
/// did. Gone already counts as ended.
fn failure_text(results: &[io::Result<()>], count: usize) -> Option<String> {
    let failed: Vec<&io::Error> = results
        .iter()
        .filter_map(|r| r.as_ref().err())
        .filter(|e| e.kind() != io::ErrorKind::NotFound)
        .collect();
    if results.is_empty() {
        return Some(String::from("Could not end the process"));
    }
    if failed.is_empty() {
        let gone = results.iter().all(Result::is_err);
        return gone.then(|| {
            String::from(format::plural(
                count,
                "The process has already ended",
                "The processes have already ended",
            ))
        });
    }
    let denied = |e: &&io::Error| e.kind() == io::ErrorKind::PermissionDenied;
    Some(if failed.iter().all(denied) {
        if failed.len() < results.len() {
            format::fmt(
                "{failed} of {count} processes belong to another user and were not ended",
                &[("failed", &failed.len()), ("count", &count)],
            )
        } else {
            String::from("You can only end your own processes")
        }
    } else if count == 1 {
        String::from("Could not end the process")
    } else {
        format::fmt(
            "Could not end {failed} of {count} processes",
            &[("failed", &failed.len()), ("count", &count)],
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};

    fn error(kind: io::ErrorKind) -> io::Result<()> {
        Err(kind.into())
    }

    #[test]
    fn what_is_said_about_failures() {
        use io::ErrorKind::{NotFound, Other, PermissionDenied};
        assert_eq!(failure_text(&[Ok(())], 1), None);
        assert_eq!(failure_text(&[Ok(()), error(NotFound)], 2), None);
        let text = |results: &[io::Result<()>]| failure_text(results, results.len()).unwrap();
        assert_eq!(text(&[error(NotFound)]), "The process has already ended");
        assert_eq!(
            text(&[error(PermissionDenied)]),
            "You can only end your own processes"
        );
        assert_eq!(
            text(&[Ok(()), error(PermissionDenied)]),
            "1 of 2 processes belong to another user and were not ended"
        );
        assert_eq!(text(&[error(Other)]), "Could not end the process");
        assert_eq!(
            text(&[error(Other), error(PermissionDenied), Ok(())]),
            "Could not end 2 of 3 processes"
        );
        assert_eq!(text(&[]), "Could not end the process");
    }

    fn key_of(child: &Child) -> Key {
        let pid = child.id();
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        (pid, parse_proc_stat(stat.trim_end()).unwrap().start_ticks)
    }

    #[test]
    fn a_suspended_process_is_ended_too() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let key = key_of(&child);
        let source = ProcessSource::Direct;
        send_signal(source, key.0, key.1, ProcessSignal::Suspend).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(still_runs(source, key));
        signal_one(source, key, ProcessSignal::End).unwrap();
        for _ in 0..100 {
            // Not waited for yet, it stays as a zombie, which counts as ended.
            if !still_runs(source, key) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let ended = !still_runs(source, key);
        let _ = child.kill();
        child.wait().unwrap();
        assert!(ended);
        assert!(!still_runs(source, (key.0, key.1 + 1)));
    }
}
