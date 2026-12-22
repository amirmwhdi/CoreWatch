//! Alerts: a desktop notification when something needs attention.
//!
//! Every tick the snapshot is checked against the limits set in
//! Preferences. A value must stay past its limit for a while before an alert
//! is sent (a short spike is not news), an alert is sent once, and it is
//! withdrawn when the value has come back a margin below the limit, so a
//! value that hovers at the limit does not send a stream of them.
//!
//! One thing sends one alert: a hot graphics card is one, whichever of its
//! limits it passes, and so is an app, however many of its processes are
//! busy.

use crate::format;
use crate::settings::{AlertSettings, AppSettings};
use gtk::gio;
use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};
use tuxvitals_core::process::ProcessInfo;
use tuxvitals_core::Snapshot;

/// One condition's state: past its limit since when, and whether its alert
/// is out.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Trigger {
    since: Option<Instant>,
    /// Under the limit since when, while `since` still runs.
    under: Option<Instant>,
    sent: bool,
}

/// What a [`Trigger`] step asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Send,
    Withdraw,
}

impl Trigger {
    /// One tick. `past`: the value is beyond the limit; `back`: it is back
    /// a margin on the right side of it; `hold`: how long it must stay past.
    /// A dip under the limit shorter than a fifth of the hold does not start
    /// the wait over: a sensor flickers around a limit, and a busy process
    /// has a slow second now and then.
    pub fn step(&mut self, past: bool, back: bool, hold: Duration, now: Instant) -> Option<Change> {
        let long_dip =
            |under: Instant| now.saturating_duration_since(under) >= hold / 5 && !hold.is_zero();
        if past {
            if self.under.take().is_some_and(long_dip) {
                self.since = None;
            }
            let since = *self.since.get_or_insert(now);
            if !self.sent && now.saturating_duration_since(since) >= hold {
                self.sent = true;
                return Some(Change::Send);
            }
            return None;
        }
        let under = *self.under.get_or_insert(now);
        if hold.is_zero() || long_dip(under) {
            self.since = None;
        }
        if self.sent && back {
            *self = Self::default();
            return Some(Change::Withdraw);
        }
        None
    }
}

/// How long a value stays past its limit before an alert.
const HOLD_TEMPERATURE: Duration = Duration::from_secs(10);
const HOLD_MEMORY: Duration = Duration::from_secs(30);
const HOLD_DISK: Duration = Duration::ZERO;
const HOLD_PROCESS: Duration = Duration::from_secs(5 * 60);
const HOLD_GPU_SLOWDOWN: Duration = Duration::from_secs(60);
/// A graphics card's sensor this close to where it slows down is news.
pub const GPU_NEAR_LIMIT_C: f32 = 10.0;
const GPU_VRAM_FULL: f32 = 0.95;
/// How far back a value must come before its alert goes.
const MARGIN_CELSIUS: f32 = 5.0;
const MARGIN_SHARE: f32 = 0.05;
/// A process "keeps a core busy" at this share of one core.
const BUSY_CORE: f32 = 0.9;
/// A condition missing from the snapshot this long is over (a process ended,
/// a disk was unmounted). Shorter, a reading failed: nothing changed.
const FORGET_AFTER: Duration = Duration::from_secs(20);

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// A trigger and when its condition was last seen.
struct Watched {
    trigger: Trigger,
    seen: Instant,
}

#[derive(Default)]
struct State {
    triggers: HashMap<String, Watched>,
    busy: Busy,
}

/// What a tick asks the desktop to do.
#[derive(Debug, PartialEq)]
enum Request {
    Send(Alert),
    Withdraw(String),
}

impl State {
    /// One tick: step every condition of `alerts`.
    fn step(&mut self, alerts: Vec<Alert>, now: Instant) -> Vec<Request> {
        let mut requests = Vec::new();
        for alert in alerts {
            let watched = self
                .triggers
                .entry(alert.id.clone())
                .or_insert_with(|| Watched {
                    trigger: Trigger::default(),
                    seen: now,
                });
            watched.seen = now;
            match watched
                .trigger
                .step(alert.past, alert.back, alert.hold, now)
            {
                Some(Change::Send) => requests.push(Request::Send(alert)),
                Some(Change::Withdraw) => requests.push(Request::Withdraw(alert.id)),
                None => {}
            }
        }
        self.triggers.retain(|id, watched| {
            let keep = now.saturating_duration_since(watched.seen) < FORGET_AFTER;
            if !keep && watched.trigger.sent {
                requests.push(Request::Withdraw(id.clone()));
            }
            keep
        });
        requests
    }

    /// Forget everything; the ids of the alerts that are out.
    fn clear(&mut self) -> Vec<String> {
        self.busy = Busy::default();
        self.triggers
            .drain()
            .filter(|(_, w)| w.trigger.sent)
            .map(|(id, _)| id)
            .collect()
    }
}

/// Check one snapshot and send or withdraw notifications. Called once per
/// tick from the window's update loop.
pub fn check(app: &gio::Application, snapshot: &Snapshot) {
    let settings = AppSettings::load();
    if !settings.alerts.enabled {
        withdraw_all(app);
        return;
    }
    let now = Instant::now();
    let requests = STATE.with_borrow_mut(|state| {
        let mut list = alerts(snapshot, &settings.alerts);
        if settings.alerts.busy_process {
            if let (Some(p), Some(cpu)) = (&snapshot.processes, &snapshot.cpu) {
                let cores = cpu.info.logical.max(1) as f32;
                let apps = state
                    .busy
                    .step(&p.processes, cores, &settings.ignored_busy, now);
                list.extend(apps);
            }
        }
        state.step(list, now)
    });
    for request in requests {
        match request {
            Request::Send(alert) => send(app, &alert),
            Request::Withdraw(id) => app.withdraw_notification(&id),
        }
    }
}

/// Take back every alert that is out: alerts were turned off, or TuxVitals
/// ends and nobody would take them back later.
pub fn withdraw_all(app: &gio::Application) {
    for id in STATE.with_borrow_mut(State::clear) {
        app.withdraw_notification(&id);
    }
}

/// One condition this tick.
#[derive(Debug, Clone, PartialEq)]
struct Alert {
    /// Notification id: one per condition, so a new one replaces the old.
    id: String,
    title: String,
    body: String,
    /// The page the notification opens.
    page: String,
    /// Something may be lost or slow down now, not just worth knowing.
    urgent: bool,
    /// The app (see [`app_of`]) the notification offers to ignore.
    app: Option<String>,
    past: bool,
    back: bool,
    hold: Duration,
}

/// The app a process counts under for the busy alert: its app or service,
/// else its own name.
pub fn app_of(info: &ProcessInfo) -> &str {
    info.group.as_deref().unwrap_or(&info.name)
}

/// The processes that keep a core busy, each with its own wait: a stream of
/// short ones (a compiler's) is not one long one.
#[derive(Default)]
struct Busy {
    triggers: HashMap<(u32, u64), Trigger>,
}

impl Busy {
    /// One tick: one alert per app that has a process past the wait. An app
    /// stays in the list, back under the limit, for the tick its last busy
    /// process calms down or ends.
    fn step(
        &mut self,
        processes: &[ProcessInfo],
        cores: f32,
        ignored: &[String],
        now: Instant,
    ) -> Vec<Alert> {
        // Each app near the limit, with its processes past the wait.
        let mut apps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut alive = HashSet::new();
        for info in processes {
            // The share is of the whole machine; one core is 1/cores.
            let of_a_core = info.cpu * cores;
            let key = (info.pid, info.start_ticks);
            // Most processes were never near a whole core.
            if of_a_core < BUSY_CORE && !self.triggers.contains_key(&key) {
                continue;
            }
            let app = app_of(info);
            if ignored.iter().any(|i| i == app) {
                continue;
            }
            alive.insert(key);
            let trigger = self.triggers.entry(key).or_default();
            trigger.step(
                of_a_core >= BUSY_CORE,
                of_a_core < BUSY_CORE / 2.0,
                HOLD_PROCESS,
                now,
            );
            let names = apps.entry(app.to_owned()).or_default();
            if trigger.sent {
                names.push(info.name.to_string());
            }
        }
        self.triggers
            .retain(|key, t| alive.contains(key) && (t.sent || t.since.is_some()));
        apps.into_iter()
            .map(|(app, names)| {
                let busy = !names.is_empty();
                let body = match names.as_slice() {
                    [] | [_] => String::from(
                        "One of its processes has used a whole processor core for five minutes. \
                         If you do not expect that, the Processes page shows more.",
                    ),
                    many => format::fmt(
                        "{n} of its processes have each used a whole processor core for five \
                         minutes. If you do not expect that, the Processes page shows more.",
                        &[("n", &many.len())],
                    ),
                };
                Alert {
                    id: format!("busy-{app}"),
                    // The app's name is filled in when it is sent.
                    title: names.into_iter().next().unwrap_or_default(),
                    body,
                    page: "processes".into(),
                    urgent: false,
                    app: Some(app),
                    past: busy,
                    back: !busy,
                    hold: Duration::ZERO,
                }
            })
            .collect()
    }
}

/// What a graphics card needs attention for: too hot (one alert for the
/// limit of Preferences and the card's own), its video memory almost full,
/// or slowed down for a minute.
fn gpu_alerts(s: &Snapshot, limits: &AlertSettings, list: &mut Vec<Alert>) {
    use tuxvitals_core::gpu::Throttle;
    let Some(gpu) = &s.gpu else { return };
    for d in &gpu.devices {
        let name = &d.info.name;
        let id = &d.info.id;
        let page = String::from(crate::modules::gpu::page_of(gpu, id));
        let alert = |kind: &str, title: String, body: String| Alert {
            id: format!("gpu-{kind}-{id}"),
            title,
            body,
            page: page.clone(),
            urgent: false,
            app: None,
            past: false,
            back: false,
            hold: HOLD_TEMPERATURE,
        };
        // The card's own limit counts for the sensor nearest to it (the
        // junction, not just the edge).
        let own = d
            .hottest()
            .and_then(|t| Some((t.celsius, t.crit?)))
            .filter(|_| limits.gpu_limit);
        let general = d.temp_c.map(|t| t as f32);
        if own.is_some() || general.is_some() {
            let heat = Heat::of(general, own, limits.temperature_c);
            let (title, body) = match own.filter(|_| heat.near_own) {
                Some((t, crit)) => (
                    String::from("A graphics card is close to its temperature limit"),
                    format::fmt(
                        "{name}: {temp} of {limit}. Near its limit the card slows itself down.",
                        &[
                            ("name", name),
                            ("temp", &format::celsius(t)),
                            ("limit", &format::celsius(crit)),
                        ],
                    ),
                ),
                None => hot(name, general.unwrap_or_default(), limits.temperature_c),
            };
            list.push(Alert {
                urgent: true,
                past: heat.past,
                back: heat.back,
                ..alert("temperature", title, body)
            });
        }
        if let Some(used) = d.vram_fraction().filter(|_| limits.gpu_memory) {
            list.push(Alert {
                past: used >= GPU_VRAM_FULL,
                back: used < GPU_VRAM_FULL - MARGIN_SHARE,
                ..alert(
                    "memory",
                    String::from("Video memory is almost full"),
                    format::fmt(
                        "{name}: apps may slow down or move data to system memory.",
                        &[("name", name)],
                    ),
                )
            });
        }
        if let Some(reasons) = d.throttle.as_ref().filter(|_| limits.gpu_slowdown) {
            let slowing = reasons.iter().any(|r| {
                matches!(
                    r,
                    Throttle::Thermal | Throttle::PowerLimit | Throttle::Hardware
                )
            });
            list.push(Alert {
                past: slowing,
                back: !slowing,
                hold: HOLD_GPU_SLOWDOWN,
                ..alert(
                    "slowdown",
                    String::from("A graphics card has been slowed down for a minute"),
                    format::fmt(
                        "{name} runs below its speed because it is too hot or at its power limit.",
                        &[("name", name)],
                    ),
                )
            });
        }
    }
}

/// How a graphics card stands to its two limits: the one of Preferences, for
/// its main sensor, and its own.
#[derive(Debug, PartialEq, Eq)]
struct Heat {
    past: bool,
    back: bool,
    /// Past because of the card's own limit.
    near_own: bool,
}

impl Heat {
    /// `main`: the main sensor; `own`: the sensor nearest to its limit, and
    /// that limit.
    fn of(main: Option<f32>, own: Option<(f32, f32)>, limit: f32) -> Self {
        let near = |margin: f32| own.is_some_and(|(t, crit)| t >= crit - GPU_NEAR_LIMIT_C - margin);
        let over = |margin: f32| main.is_some_and(|t| t >= limit - margin);
        Self {
            past: near(0.0) || over(0.0),
            back: !near(MARGIN_CELSIUS) && !over(MARGIN_CELSIUS),
            near_own: near(0.0),
        }
    }
}

/// Title and body of "it is hotter than the limit of Preferences".
fn hot(what: &str, celsius: f32, limit: f32) -> (String, String) {
    (
        format::fmt("{what} is hot", &[("what", &what)]),
        format::fmt(
            "{what} is at {temp}, above the limit of {limit}.",
            &[
                ("what", &what),
                ("temp", &format::celsius(celsius)),
                ("limit", &format::celsius(limit)),
            ],
        ),
    )
}

fn alerts(s: &Snapshot, limits: &AlertSettings) -> Vec<Alert> {
    let mut list = Vec::new();
    if let Some(celsius) = s.sensors.as_ref().and_then(|s| s.cpu_celsius()) {
        let (title, body) = hot("The processor", celsius, limits.temperature_c);
        list.push(Alert {
            id: "cpu-temperature".into(),
            title,
            body,
            page: "cpu".into(),
            urgent: true,
            app: None,
            past: celsius >= limits.temperature_c,
            back: celsius < limits.temperature_c - MARGIN_CELSIUS,
            hold: HOLD_TEMPERATURE,
        });
    }
    if let Some(m) = &s.memory {
        let used = m.used_fraction();
        list.push(Alert {
            id: "memory".to_owned(),
            title: String::from("Memory is almost full"),
            body: format::fmt(
                "{used} of {total} is in use. Programs may slow down or be closed.",
                &[
                    ("used", &format::size(m.used)),
                    ("total", &format::size(m.total)),
                ],
            ),
            page: "memory".into(),
            urgent: true,
            app: None,
            past: used >= limits.memory_share,
            back: used < limits.memory_share - MARGIN_SHARE,
            hold: HOLD_MEMORY,
        });
    }
    gpu_alerts(s, limits, &mut list);
    // A read-only filesystem (an ISO, a DVD) is always full, and nothing
    // can be done about it.
    let filesystems = s.disk.iter().flat_map(|d| &d.filesystems);
    for fs in filesystems.filter(|fs| !fs.read_only) {
        let used = fs.space.used_fraction();
        let mount = fs.mount_point.display().to_string();
        list.push(Alert {
            id: format!("disk-{mount}"),
            title: format::fmt("{mount} is almost full", &[("mount", &mount)]),
            body: format::fmt(
                "Only {free} is left.",
                &[("free", &format::size(fs.space.available))],
            ),
            page: "disk".into(),
            urgent: false,
            app: None,
            past: used >= limits.disk_share,
            back: used < limits.disk_share - MARGIN_SHARE / 2.0,
            hold: HOLD_DISK,
        });
    }
    list
}

/// The name of the installed app with this desktop ID.
fn app_name(id: &str) -> Option<String> {
    let file = format!("{id}.desktop");
    gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().is_some_and(|i| i.eq_ignore_ascii_case(&file)))
        .map(|app| app.name().to_string())
}

fn send(app: &gio::Application, alert: &Alert) {
    // An app is named as the desktop names it; without one, by its process.
    let title = match &alert.app {
        Some(id) => format::fmt(
            "“{app}” has kept the processor busy",
            &[("app", &app_name(id).unwrap_or_else(|| alert.title.clone()))],
        ),
        None => alert.title.clone(),
    };
    tracing::info!(id = alert.id, title, "alert");
    let notification = gio::Notification::new(&title);
    notification.set_body(Some(&alert.body));
    notification.set_priority(if alert.urgent {
        gio::NotificationPriority::High
    } else {
        gio::NotificationPriority::Normal
    });
    notification
        .set_default_action_and_target_value("app.show-page", Some(&alert.page.to_variant()));
    if let Some(id) = &alert.app {
        notification.add_button_with_target_value(
            "Do Not Tell Again",
            "app.ignore-busy",
            Some(&id.to_variant()),
        );
    }
    app.send_notification(Some(&alert.id), &notification);
}

/// The notification's "Do Not Tell Again": leave this app's busy processes
/// alone from now on. Preferences can undo it.
pub fn ignore_busy(app: &gio::Application, id: &str) {
    AppSettings::change(|s| {
        if !s.ignored_busy.iter().any(|i| i == id) {
            s.ignored_busy.push(id.to_owned());
        }
    });
    app.withdraw_notification(&format!("busy-{id}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alert_waits_is_sent_once_and_goes_with_a_margin() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let hold = Duration::from_secs(10);
        let mut t = Trigger::default();
        // A spike shorter than the hold: nothing.
        assert_eq!(t.step(true, false, hold, at(0)), None);
        assert_eq!(t.step(false, false, hold, at(5)), None);
        // Past for the whole hold: sent once.
        assert_eq!(t.step(true, false, hold, at(10)), None);
        assert_eq!(t.step(true, false, hold, at(20)), Some(Change::Send));
        assert_eq!(t.step(true, false, hold, at(30)), None);
        // Just under the limit but not back by the margin: it stays.
        assert_eq!(t.step(false, false, hold, at(31)), None);
        // Back by the margin: withdrawn, and can come again.
        assert_eq!(t.step(false, true, hold, at(32)), Some(Change::Withdraw));
        assert_eq!(t.step(false, true, hold, at(33)), None);
        assert_eq!(t.step(true, false, hold, at(34)), None);
        assert_eq!(t.step(true, false, hold, at(44)), Some(Change::Send));
    }

    #[test]
    fn limits_decide_which_conditions_are_past() {
        use tuxvitals_core::disk::{DiskSample, Filesystem, Space};
        let mut snapshot = Snapshot::new();
        let fs = |mount: &str, used: u64, available: u64| Filesystem {
            mount_point: mount.into(),
            source: "/dev/sda1".into(),
            fs_type: "ext4".into(),
            read_only: false,
            space: Space {
                total: used + available,
                used,
                available,
            },
        };
        snapshot.disk = Some(DiskSample {
            filesystems: vec![
                fs("/", 97, 3),
                fs("/home", 50, 50),
                Filesystem {
                    read_only: true,
                    ..fs("/run/media/me/ISO", 100, 0)
                },
            ],
            ..DiskSample::default()
        });
        let limits = AlertSettings::default();
        let found = alerts(&snapshot, &limits);
        let past: Vec<&str> = found
            .iter()
            .filter(|a| a.past)
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(past, ["disk-/"]);
        assert_eq!(found[0].title, "/ is almost full");
        assert_eq!(found[0].page, "disk");
    }

    #[test]
    fn no_hold_sends_at_once() {
        let mut t = Trigger::default();
        assert_eq!(
            t.step(true, false, Duration::ZERO, Instant::now()),
            Some(Change::Send)
        );
    }

    #[test]
    fn a_short_dip_does_not_start_the_wait_over_and_a_long_one_does() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let hold = Duration::from_secs(10);
        let mut t = Trigger::default();
        t.step(true, false, hold, at(0));
        // One sample just under the limit.
        t.step(false, false, hold, at(5));
        t.step(true, false, hold, at(6));
        assert_eq!(t.step(true, false, hold, at(10)), Some(Change::Send));
        // Under it for a fifth of the wait: from the start.
        let mut t = Trigger::default();
        t.step(true, false, hold, at(0));
        t.step(false, false, hold, at(5));
        t.step(false, false, hold, at(7));
        t.step(true, false, hold, at(8));
        assert_eq!(t.step(true, false, hold, at(11)), None);
        assert_eq!(t.step(true, false, hold, at(18)), Some(Change::Send));
    }

    fn process(pid: u32, name: &str, group: Option<&str>, cpu: f32) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.into(),
            user: "me".into(),
            uid: Some(1000),
            cpu,
            memory: 0,
            threads: 1,
            state: 'R',
            start_ticks: 1,
            download: None,
            upload: None,
            disk_read: None,
            disk_write: None,
            group: group.map(Into::into),
            kernel_thread: false,
            gpu: None,
            gpu_cards: Vec::new(),
        }
    }

    /// Two ticks of a state, `secs` apart, and what the second asks for.
    fn busy_requests(
        state: &mut State,
        processes: &[ProcessInfo],
        ignored: &[String],
        at: Instant,
    ) -> Vec<Request> {
        let list = state.busy.step(processes, 4.0, ignored, at);
        state.step(list, at)
    }

    #[test]
    fn an_apps_busy_processes_are_one_alert() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut state = State::default();
        // Eight render workers on four cores' worth of share, and a quiet one.
        let mut list: Vec<ProcessInfo> = (1..=8)
            .map(|pid| process(pid, "blender", Some("org.blender.Blender"), 0.25))
            .collect();
        list.push(process(9, "bash", None, 0.0));
        assert!(busy_requests(&mut state, &list, &[], at(0)).is_empty());
        assert!(busy_requests(&mut state, &list, &[], at(150)).is_empty());
        let sent = busy_requests(&mut state, &list, &[], at(300));
        let [Request::Send(alert)] = sent.as_slice() else {
            panic!("one alert: {sent:?}");
        };
        assert_eq!(alert.id, "busy-org.blender.Blender");
        assert!(alert.body.starts_with("8 of its processes"));
        assert!(!alert.urgent);
        assert!(busy_requests(&mut state, &list, &[], at(301)).is_empty());
        // Done: the processes are idle again.
        for p in &mut list {
            p.cpu = 0.0;
        }
        assert_eq!(
            busy_requests(&mut state, &list, &[], at(302)),
            [Request::Withdraw("busy-org.blender.Blender".into())]
        );
    }

    #[test]
    fn short_processes_one_after_another_are_no_alert() {
        let t0 = Instant::now();
        let mut state = State::default();
        for minute in 0..20 {
            let cc = process(100 + minute, "cc1", None, 0.25);
            let now = t0 + Duration::from_secs(60 * u64::from(minute));
            assert!(busy_requests(&mut state, &[cc], &[], now).is_empty());
        }
    }

    #[test]
    fn an_app_that_ended_or_is_ignored_loses_its_alert() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let list = [process(1, "game", None, 0.25)];
        let mut state = State::default();
        busy_requests(&mut state, &list, &[], at(0));
        assert_eq!(busy_requests(&mut state, &list, &[], at(300)).len(), 1);
        assert_eq!(
            busy_requests(&mut state, &[], &[], at(330)),
            [Request::Withdraw("busy-game".into())]
        );
        let ignored = ["game".to_owned()];
        let mut state = State::default();
        busy_requests(&mut state, &list, &ignored, at(0));
        assert!(busy_requests(&mut state, &list, &ignored, at(300)).is_empty());
    }

    #[test]
    fn one_missed_reading_does_not_take_an_alert_back() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let full = Alert {
            id: "disk-/".into(),
            title: String::new(),
            body: String::new(),
            page: "disk".into(),
            urgent: false,
            app: None,
            past: true,
            back: false,
            hold: Duration::ZERO,
        };
        let mut state = State::default();
        assert_eq!(state.step(vec![full.clone()], at(0)).len(), 1);
        assert!(state.step(Vec::new(), at(1)).is_empty());
        assert!(state.step(vec![full], at(2)).is_empty(), "not sent again");
        assert_eq!(
            state.step(Vec::new(), at(60)),
            [Request::Withdraw("disk-/".into())]
        );
        assert!(state.clear().is_empty());
    }

    #[test]
    fn a_hot_graphics_card_is_one_condition_for_both_limits() {
        // Junction 104 of 110 and edge 96 with a limit of 90: both.
        let both = Heat::of(Some(96.0), Some((104.0, 110.0)), 90.0);
        assert!(both.past && both.near_own && !both.back);
        // Only the limit of Preferences.
        let general = Heat::of(Some(96.0), None, 90.0);
        assert!(general.past && !general.near_own);
        // Back only when it is a margin away from both.
        let nearly = Heat::of(Some(80.0), Some((97.0, 110.0)), 90.0);
        assert!(!nearly.past && !nearly.back);
        let cool = Heat::of(Some(80.0), Some((90.0, 110.0)), 90.0);
        assert!(!cool.past && cool.back);
    }
}
