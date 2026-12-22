//! The details window of one process: what it is, what it does right now
//! (CPU, memory, GPU, disk, network connections), and controls to suspend
//! it, lower its priority or end it.
//!
//! It refreshes every second while open. The live numbers the process list
//! already has (CPU, memory, GPU) come from its row; the rest is read for
//! this one process only (`tuxvitals_core::process::details`).

use super::processes::guard::{self, Act, Verdict};
use super::processes::{confirm_end, row::ProcessRow};
use crate::{format, toast};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tuxvitals_core::process::net::{tcp_connections, Connection, TcpState};
use tuxvitals_core::process::{
    details, send_signal, set_priority, Details, ProcessSignal, ProcessSource,
};
use tuxvitals_core::SysRoot;

/// Niceness levels offered, with their names. Without root a process can
/// only be made nicer, so the list starts at "Normal".
const PRIORITIES: [(&str, i32); 4] = [("Normal", 0), ("Low", 5), ("Very Low", 10), ("Lowest", 19)];

/// The value of a row before its first reading.
const WAITING: &str = "…";

/// Everything the window updates.
struct Window {
    process: ProcessRow,
    source: ProcessSource,
    dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    banner: adw::Banner,
    command: adw::ActionRow,
    executable: adw::ActionRow,
    ids: adw::ActionRow,
    state: adw::ActionRow,
    started: adw::ActionRow,
    threads: adw::ActionRow,
    priority: adw::ComboRow,
    cpu: adw::ActionRow,
    memory: adw::ActionRow,
    gpu: adw::ActionRow,
    disk_read: adw::ActionRow,
    disk_write: adw::ActionRow,
    connections: adw::PreferencesGroup,
    connection_rows: RefCell<Vec<adw::ActionRow>>,
    /// What the connection rows show; `None` before the first reading.
    shown_connections: RefCell<Option<Connections>>,
    suspend: gtk::Button,
    end: gtk::Button,
    /// The last disk counters and when they were read, for the speeds.
    last_io: Cell<Option<((u64, u64), Instant)>>,
    /// The proportional memory (PSS) from the last details read.
    pss: Cell<Option<u64>>,
    /// The nice value shown, so a refresh does not undo a change in progress.
    nice: Cell<i32>,
    /// Set while the priority row is being filled, not changed by the user.
    filling: Cell<bool>,
    suspended: Cell<bool>,
    /// The process could not be read, and that was said.
    failed: Cell<bool>,
}

/// The process's TCP connections, as far as they can be known.
#[derive(Debug, Clone, PartialEq)]
enum Connections {
    /// Another user's process: its sockets are out of reach.
    Unreadable,
    /// In a network namespace of its own, which cannot be looked into.
    OwnNetwork,
    List(Vec<Connection>),
}

/// Open the details window of `process` over `parent`.
pub fn show(parent: &gtk::Widget, process: &ProcessRow) {
    let window = Rc::new(build(process));

    // The window's widgets live in `window`: what they call holds it weakly,
    // or it would never be freed.
    window.suspend.connect_clicked(glib::clone!(
        #[weak]
        window,
        move |_| {
            if window.suspended.get() {
                window.signal(ProcessSignal::Resume);
            } else {
                window.ask_to_suspend();
            }
        }
    ));
    window.priority.connect_selected_notify(glib::clone!(
        #[weak]
        window,
        move |row| {
            if window.filling.get() {
                return;
            }
            if let Some(&(_, nice)) = PRIORITIES.get(row.selected() as usize) {
                window.change_priority(nice);
            }
        }
    ));
    // End Process…: the same dialog as in the list.
    window.end.connect_clicked(glib::clone!(
        #[weak]
        window,
        move |button| confirm_end(button.upcast_ref(), &window.toasts, &window.process)
    ));

    window.dialog.present(Some(parent));

    // Refresh once now, then every second until the window closes or the
    // process ends. The loop holds the window's widgets, so it cannot wait
    // for them to be freed: the dialog's closed signal stops it.
    let closed = Rc::new(Cell::new(false));
    window.dialog.connect_closed(glib::clone!(
        #[strong]
        closed,
        move |_| closed.set(true)
    ));
    glib::spawn_future_local(async move {
        let mut first = true;
        while !closed.get() {
            // Nothing to show while TuxVitals only runs in the background.
            if std::mem::take(&mut first) || window.dialog.is_mapped() {
                window.live();
                // Closed while the details were read: show nothing more.
                if !window.refresh().await || closed.get() {
                    break;
                }
            }
            glib::timeout_future(Duration::from_secs(1)).await;
        }
    });
}

/// Read a process's details and connections.
fn read(
    source: ProcessSource,
    pid: u32,
    start_ticks: u64,
) -> std::io::Result<(Details, Connections)> {
    let found = details(source, pid, start_ticks)?;
    let connections = match &found.sockets {
        None => Connections::Unreadable,
        // Connections only when it has sockets.
        Some(sockets) if sockets.is_empty() => Connections::List(Vec::new()),
        Some(_) if source == ProcessSource::Direct && own_network(pid) => Connections::OwnNetwork,
        Some(sockets) => {
            let all = tcp_connections().unwrap_or_default();
            Connections::List(
                sockets
                    .iter()
                    .filter_map(|inode| all.get(inode).cloned())
                    .collect(),
            )
        }
    };
    Ok((found, connections))
}

/// Whether the process is in another network namespace than TuxVitals (a
/// container's): the kernel lists only the connections of one's own.
fn own_network(pid: u32) -> bool {
    let namespace = |of: &str| std::fs::read_link(format!("/proc/{of}/ns/net"));
    match (namespace(&pid.to_string()), namespace("self")) {
        (Ok(its), Ok(ours)) => its != ours,
        _ => false,
    }
}

fn build(process: &ProcessRow) -> Window {
    let row = |title: &str| {
        adw::ActionRow::builder()
            .title(title)
            .subtitle(WAITING)
            // Command lines and paths are full of "&" and "<".
            .use_markup(false)
            .subtitle_selectable(true)
            .css_classes(["property"])
            .build()
    };
    let group = |title: &str, rows: &[&adw::ActionRow]| {
        let group = adw::PreferencesGroup::builder().title(title).build();
        for row in rows {
            group.add(*row);
        }
        group
    };

    let command = row("Command Line");
    let executable = row("Executable");
    let ids = row("Process ID");
    let state = row("State");
    let started = row("Started");
    let threads = row("Threads");
    let priority = adw::ComboRow::builder()
        .title("Priority")
        .subtitle("Low priority lets other programs run first. Raising it again may need administrator rights.")
        .model(&gtk::StringList::new(&PRIORITIES.map(|(name, _)| name)))
        .build();
    let process_group = group(
        "Process",
        &[&command, &executable, &ids, &state, &started, &threads],
    );
    process_group.add(&priority);

    let cpu = row("CPU");
    let memory = row("Memory");
    let gpu = row("Graphics Card");
    let disk_read = row("Disk Read");
    let disk_write = row("Disk Write");
    let activity = group("Activity", &[&cpu, &memory, &gpu, &disk_read, &disk_write]);

    let connections = adw::PreferencesGroup::builder()
        .title("Network Connections")
        .description("TCP connections of this process")
        .build();

    let suspend = gtk::Button::builder()
        .label("_Suspend")
        .use_underline(true)
        .tooltip_text("Freeze the process until it is resumed")
        .build();
    let end = gtk::Button::builder()
        .label("_End Process…")
        .use_underline(true)
        .css_classes(["destructive-action"])
        .build();
    let buttons = gtk::Box::builder()
        .spacing(12)
        .halign(gtk::Align::Center)
        .homogeneous(true)
        .build();
    buttons.append(&suspend);
    buttons.append(&end);
    let actions = adw::PreferencesGroup::new();
    actions.add(&buttons);

    let page = adw::PreferencesPage::new();
    page.add(&process_group);
    page.add(&activity);
    page.add(&connections);
    page.add(&actions);

    let banner = adw::Banner::new("This process has ended");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&banner);
    content.append(&page);
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&content));
    let toolbar = adw::ToolbarView::builder().content(&toasts).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let dialog = adw::Dialog::builder()
        .title(process.name())
        .content_width(520)
        .content_height(680)
        .child(&toolbar)
        .build();

    Window {
        process: process.clone(),
        source: ProcessSource::detect(&SysRoot::from_env()),
        dialog,
        toasts,
        banner,
        command,
        executable,
        ids,
        state,
        started,
        threads,
        priority,
        cpu,
        memory,
        gpu,
        disk_read,
        disk_write,
        connections,
        connection_rows: RefCell::default(),
        shown_connections: RefCell::default(),
        suspend,
        end,
        last_io: Cell::new(None),
        pss: Cell::new(None),
        nice: Cell::new(0),
        filling: Cell::new(false),
        suspended: Cell::new(false),
        failed: Cell::new(false),
    }
}

impl Window {
    fn toast(&self, text: &str) {
        self.toasts.add_toast(toast::plain(text));
    }

    /// Read the process's details and show them; `false` once it has ended.
    async fn refresh(&self) -> bool {
        let ((pid, start_ticks), source) = (self.process.key(), self.source);
        let found = gio::spawn_blocking(move || read(source, pid, start_ticks)).await;
        match found {
            Ok(Ok((found, connections))) => {
                self.failed.set(false);
                self.show_details(&found);
                self.show_connections(connections);
                true
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                self.ended();
                false
            }
            Ok(Err(e)) => {
                self.unreadable(&e.to_string());
                true
            }
            Err(_) => {
                self.unreadable("the reading stopped");
                true
            }
        }
    }

    /// The details could not be read: say so once, and leave no row waiting.
    fn unreadable(&self, why: &str) {
        if self.failed.replace(true) {
            return;
        }
        tracing::warn!(pid = self.process.pid(), why, "cannot read the process");
        self.toast("Could not read the process's details");
        for row in [
            &self.command,
            &self.executable,
            &self.ids,
            &self.state,
            &self.started,
            &self.threads,
            &self.disk_read,
            &self.disk_write,
        ] {
            if row.subtitle().as_deref() == Some(WAITING) {
                row.set_subtitle("Not readable");
            }
        }
    }

    /// Suspend the process, after a warning when much depends on it.
    fn ask_to_suspend(self: &Rc<Self>) {
        let warning = match guard::check(Act::Suspend, &self.process) {
            Verdict::Fine => return self.signal(ProcessSignal::Suspend),
            Verdict::Refuse(why) => return self.toast(why),
            Verdict::Warn(warning) => warning,
        };
        let heading = format::fmt("Suspend “{name}”?", &[("name", &self.process.name())]);
        let dialog = adw::AlertDialog::new(Some(&heading), Some(warning));
        dialog.add_responses(&[("cancel", "_Cancel"), ("suspend", "_Suspend")]);
        dialog.set_response_appearance("suspend", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let window = Rc::downgrade(self);
        dialog.choose(
            Some(&self.dialog),
            gio::Cancellable::NONE,
            move |response| {
                if let Some(window) = window.upgrade().filter(|_| response == "suspend") {
                    window.signal(ProcessSignal::Suspend);
                }
            },
        );
    }

    /// Suspend or resume, off the main thread, and show what came of it.
    fn signal(self: &Rc<Self>, signal: ProcessSignal) {
        let window = self.clone();
        glib::spawn_future_local(async move {
            let ((pid, start_ticks), source) = (window.process.key(), window.source);
            let result =
                gio::spawn_blocking(move || send_signal(source, pid, start_ticks, signal)).await;
            match result {
                Ok(Ok(())) => {
                    window.refresh().await;
                }
                Ok(Err(e)) => window.toast(error_text(
                    e.kind(),
                    "Only your own processes can be suspended",
                    "Could not change the process",
                )),
                Err(_) => window.toast("Could not change the process"),
            }
        });
    }

    fn change_priority(self: &Rc<Self>, nice: i32) {
        if nice == self.nice.get() {
            return;
        }
        let window = self.clone();
        glib::spawn_future_local(async move {
            let ((pid, start_ticks), source) = (window.process.key(), window.source);
            let result =
                gio::spawn_blocking(move || set_priority(source, pid, start_ticks, nice)).await;
            match result {
                Ok(Ok(())) => return window.nice.set(nice),
                Ok(Err(e)) => window.toast(error_text(
                    e.kind(),
                    "Only your own processes can be changed, and only to a lower priority",
                    "Could not change the priority",
                )),
                Err(_) => window.toast("Could not change the priority"),
            }
            // Back to what it is.
            window.fill_priority(window.nice.get());
        });
    }

    /// The numbers the process list already has.
    fn live(&self) {
        let process = &self.process;
        set(&self.cpu, &process.cpu_text());
        set(
            &self.memory,
            &match self.pss.get() {
                // private memory, then the share of shared memory counted in
                Some(pss) => format::fmt(
                    "{private} private · {pss} with its share of shared memory",
                    &[
                        ("private", &process.memory_text()),
                        ("pss", &format::size(pss)),
                    ],
                ),
                None => process.memory_text(),
            },
        );
        // The GPU share, then what it does on each card and its memory.
        let gpu = process.gpu_text();
        let detail = process.gpu_detail();
        let text = match gpu.as_str() {
            "" if process.gpu_memory() == 0 => String::from("Not used"),
            "—" => detail,
            share => {
                let share = if share.is_empty() { "0%" } else { share };
                if detail.is_empty() {
                    share.to_owned()
                } else {
                    format::fmt(
                        "{share}\n{detail}",
                        &[("share", &share), ("detail", &detail)],
                    )
                }
            }
        };
        set(&self.gpu, &text);
    }

    fn show_details(&self, d: &Details) {
        set(
            &self.command,
            match d.command_line.as_str() {
                "" if self.process.is_kernel_thread() => "None (a kernel thread)",
                "" if d.state == 'Z' => "None (it has ended)",
                "" => "None",
                line => line,
            },
        );
        set(
            &self.executable,
            d.executable.as_deref().unwrap_or("Not readable"),
        );
        set(
            &self.ids,
            &format::fmt(
                "{pid} · parent {ppid}",
                &[("pid", &self.process.pid()), ("ppid", &d.ppid)],
            ),
        );
        set(&self.state, state_text(d.state));
        set(&self.started, &started_text(d.started_secs));
        set(&self.threads, &d.threads.to_string());
        self.suspended.set(d.state == 'T');
        self.suspend.set_label(if d.state == 'T' {
            "_Resume"
        } else {
            "_Suspend"
        });
        self.suspend.set_tooltip_text(Some(if d.state == 'T' {
            "Let the process run again"
        } else {
            "Freeze the process until it is resumed"
        }));
        if d.nice != self.nice.get() || self.priority.selected() == gtk::INVALID_LIST_POSITION {
            self.fill_priority(d.nice);
        }
        self.show_io(d.io);
        self.pss.set(d.pss);
    }

    /// Select the level of `nice`, or the nearest one below. A process that
    /// runs ahead of the others has no level here: its title says so.
    fn fill_priority(&self, nice: i32) {
        self.filling.set(true);
        self.nice.set(nice);
        self.priority.set_title(&if nice < 0 {
            format::fmt("Priority (now high, {nice})", &[("nice", &nice)])
        } else {
            String::from("Priority")
        });
        let index = PRIORITIES
            .iter()
            .rposition(|(_, level)| *level <= nice)
            .unwrap_or(0);
        self.priority.set_selected(index as u32);
        self.filling.set(false);
    }

    fn show_io(&self, io: Option<(u64, u64)>) {
        let Some(now) = io else {
            set(
                &self.disk_read,
                "Not known for another user's process without Administrator Access",
            );
            set(
                &self.disk_write,
                "Not known for another user's process without Administrator Access",
            );
            return;
        };
        let at = Instant::now();
        let speeds = self
            .last_io
            .replace(Some((now, at)))
            .and_then(|(before, then)| {
                let secs = at.duration_since(then).as_secs_f64();
                (secs > 0.0).then(|| {
                    let rate = |a: u64, b: u64| (a.saturating_sub(b) as f64 / secs) as u64;
                    (rate(now.0, before.0), rate(now.1, before.1))
                })
            });
        let text = |speed: Option<u64>, total: u64| match speed {
            Some(speed) => format::fmt(
                "{speed} · {total} in all",
                &[
                    ("speed", &format::speed(speed)),
                    ("total", &format::size(total)),
                ],
            ),
            None => format::fmt("{total} in all", &[("total", &format::size(total))]),
        };
        set(&self.disk_read, &text(speeds.map(|s| s.0), now.0));
        set(&self.disk_write, &text(speeds.map(|s| s.1), now.1));
    }

    fn show_connections(&self, connections: Connections) {
        if self.shown_connections.borrow().as_ref() == Some(&connections) {
            return;
        }
        for row in self.connection_rows.take() {
            self.connections.remove(&row);
        }
        let rows: Vec<adw::ActionRow> = match &connections {
            Connections::Unreadable => vec![note(
                "Not readable for another user's process without Administrator Access (Preferences)",
            )],
            Connections::OwnNetwork => vec![note(
                "In a network of its own (a container): its connections cannot be listed",
            )],
            Connections::List(list) if list.is_empty() => vec![note("No TCP connections")],
            Connections::List(list) => list.iter().map(connection_row).collect(),
        };
        for row in &rows {
            self.connections.add(row);
        }
        *self.connection_rows.borrow_mut() = rows;
        *self.shown_connections.borrow_mut() = Some(connections);
    }

    fn ended(&self) {
        self.banner.set_revealed(true);
        self.suspend.set_sensitive(false);
        self.end.set_sensitive(false);
        self.priority.set_sensitive(false);
    }
}

/// Set a row's subtitle only when it changed (keeps a text selection).
fn set(row: &adw::ActionRow, text: &str) {
    if row.subtitle().as_deref() != Some(text) {
        row.set_subtitle(text);
    }
}

fn note(text: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(text)
        .css_classes(["dim-label"])
        .build()
}

/// "93.184.216.34:443", "Established · from 192.168.1.10:51234".
fn connection_row(c: &Connection) -> adw::ActionRow {
    let (title, subtitle) = match c.state {
        TcpState::Listening => (
            format::fmt("Listening on {addr}", &[("addr", &c.local)]),
            String::from("Waits for connections"),
        ),
        state => (
            c.remote.to_string(),
            format::fmt(
                "{state} · from {local}",
                &[
                    (
                        "state",
                        &match state {
                            TcpState::Established => "Connected",
                            TcpState::Connecting => "Connecting",
                            _ => "Closing",
                        },
                    ),
                    ("local", &c.local),
                ],
            ),
        ),
    };
    adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .title_selectable(true)
        .css_classes(["property"])
        .build()
}

fn state_text(state: char) -> &'static str {
    match state {
        'R' => "Running",
        'S' => "Sleeping",
        'D' => "Waiting for the disk",
        'T' => "Suspended",
        't' => "Stopped by a debugger",
        'Z' => "Ended, waiting for its parent (zombie)",
        'I' => "Idle",
        _ => "Unknown",
    }
}

/// "Today at 10:32", or "3 Nov 2026 at 10:32".
fn started_text(started_secs: f64) -> String {
    let uptime = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|t| t.split_ascii_whitespace().next()?.parse::<f64>().ok());
    let (Some(uptime), Ok(now)) = (uptime, glib::DateTime::now_local()) else {
        return String::from("Unknown");
    };
    let Ok(at) = now.add_seconds(started_secs - uptime) else {
        return String::from("Unknown");
    };
    let time = format!("{:02}:{:02}", at.hour(), at.minute());
    if at.ymd() == now.ymd() {
        format::fmt("Today at {time}", &[("time", &time)])
    } else {
        // Not from `format`, whose month names follow the system's language.
        let (year, month, day) = at.ymd();
        format::fmt(
            "{day} {month} {year} at {time}",
            &[
                ("day", &day),
                ("month", &month_name(month)),
                ("year", &year),
                ("time", &time),
            ],
        )
    }
}

fn month_name(month: i32) -> &'static str {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    usize::try_from(month - 1)
        .ok()
        .and_then(|i| NAMES.get(i))
        .copied()
        .unwrap_or_default()
}

/// What to say about a change that failed; `denied`: when it is not allowed.
fn error_text<'a>(kind: std::io::ErrorKind, denied: &'a str, otherwise: &'a str) -> &'a str {
    match kind {
        std::io::ErrorKind::PermissionDenied => denied,
        std::io::ErrorKind::NotFound => "The process has already ended",
        _ => otherwise,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_in_english() {
        assert_eq!(month_name(1), "Jan");
        assert_eq!(month_name(12), "Dec");
        assert_eq!(month_name(0), "");
        assert!(started_text(0.0).contains(" at ") || started_text(0.0) == "Unknown");
    }

    #[test]
    fn errors_say_what_was_refused() {
        use std::io::ErrorKind;
        assert_eq!(error_text(ErrorKind::PermissionDenied, "no", "x"), "no");
        assert_eq!(error_text(ErrorKind::Other, "no", "x"), "x");
    }

    #[test]
    fn this_process_shares_its_own_network() {
        assert!(!own_network(std::process::id()));
        let me = std::process::id();
        let stat = std::fs::read_to_string(format!("/proc/{me}/stat")).unwrap();
        let start = tuxvitals_core::process::parse_proc_stat(stat.trim_end())
            .unwrap()
            .start_ticks;
        let (_, connections) = read(ProcessSource::Direct, me, start).unwrap();
        assert!(matches!(connections, Connections::List(_)));
    }
}
