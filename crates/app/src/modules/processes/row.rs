//! `TvProcessRow`: one table row. Numbers are kept for sorting, text for
//! display; both are set only when they change.

use super::KERNEL;
use crate::app_icons::AppIcons;
use crate::format;
use adw::prelude::*;
use glib::subclass::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use tuxvitals_core::process::ProcessInfo;

/// What a process does on the graphics cards, as the page shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcGpu {
    /// Its busiest card's busiest engine; `None` when unknown.
    pub busy: Option<f32>,
    /// Graphics memory on every card.
    pub memory: Option<u64>,
    /// The cards it uses, by short name.
    pub cards: String,
    /// One line per card: engines and memory.
    pub detail: String,
}

/// The numbers of one row, of a process or of an app's processes together.
/// `None`: unknown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Values {
    pub cpu: f32,
    pub memory: u64,
    pub download: Option<u64>,
    pub upload: Option<u64>,
    pub disk_read: Option<u64>,
    pub disk_write: Option<u64>,
    pub gpu: ProcGpu,
}

impl Values {
    fn of(info: &ProcessInfo, gpu: ProcGpu) -> Self {
        Self {
            cpu: info.cpu,
            memory: info.memory,
            download: info.download,
            upload: info.upload,
            disk_read: info.disk_read,
            disk_write: info.disk_write,
            gpu,
        }
    }

    /// Several processes together. A number is unknown when no process has
    /// it; else the known ones are added up.
    fn total<'a>(members: impl Iterator<Item = &'a Values>) -> Self {
        let add = |sum: &mut Option<u64>, one: Option<u64>| {
            if let Some(one) = one {
                *sum = Some(sum.unwrap_or(0).saturating_add(one));
            }
        };
        let mut all = Self::default();
        let mut cards: Vec<&str> = Vec::new();
        for m in members {
            all.cpu += m.cpu;
            all.memory = all.memory.saturating_add(m.memory);
            add(&mut all.download, m.download);
            add(&mut all.upload, m.upload);
            add(&mut all.disk_read, m.disk_read);
            add(&mut all.disk_write, m.disk_write);
            add(&mut all.gpu.memory, m.gpu.memory);
            if let Some(busy) = m.gpu.busy {
                // Processes share a card: together at most all of it.
                all.gpu.busy = Some((all.gpu.busy.unwrap_or(0.0) + busy).min(1.0));
            }
            for card in m.gpu.cards.split(", ").filter(|c| !c.is_empty()) {
                if !cards.contains(&card) {
                    cards.push(card);
                }
            }
        }
        all.gpu.cards = cards.join(", ");
        all
    }
}

mod imp {
    use super::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::ProcessRow)]
    pub struct ProcessRow {
        #[property(get)]
        pub pid: Cell<u32>,
        pub start_ticks: Cell<u64>,
        /// The app or service this process belongs to (see
        /// `cgroup::group`); for a group row, the group itself.
        pub group: RefCell<Option<Arc<str>>>,
        /// A kernel thread, which cannot be ended or suspended.
        pub kernel_thread: Cell<bool>,
        /// The name of the app a process is listed under, for a search.
        pub app_name: RefCell<String>,
        /// What the columns show.
        pub values: RefCell<Values>,
        /// A group row: one app's processes, in `children`.
        pub children: RefCell<Option<gio::ListStore>>,
        /// A group row's name, without the count `name` adds.
        pub group_name: RefCell<String>,
        #[property(get)]
        pub pid_text: RefCell<String>,
        /// `u32::MAX` when unknown.
        #[property(get)]
        pub uid: Cell<u32>,
        #[property(get)]
        pub name: RefCell<String>,
        #[property(get)]
        pub icon: RefCell<Option<gio::Icon>>,
        #[property(get)]
        pub user: RefCell<String>,
        #[property(get)]
        pub cpu: Cell<f32>,
        #[property(get)]
        pub cpu_text: RefCell<String>,
        #[property(get)]
        pub memory: Cell<u64>,
        #[property(get)]
        pub memory_text: RefCell<String>,
        /// Bytes per second; 0 when unknown, so unknown sorts with idle.
        #[property(get)]
        pub download: Cell<u64>,
        #[property(get)]
        pub download_text: RefCell<String>,
        #[property(get)]
        pub upload: Cell<u64>,
        #[property(get)]
        pub upload_text: RefCell<String>,
        /// Storage bytes per second; 0 when unknown.
        #[property(get)]
        pub disk_read: Cell<u64>,
        #[property(get)]
        pub disk_read_text: RefCell<String>,
        #[property(get)]
        pub disk_write: Cell<u64>,
        #[property(get)]
        pub disk_write_text: RefCell<String>,
        /// 0.0..=1.0; 0 when unknown, so unknown sorts with idle.
        #[property(get)]
        pub gpu: Cell<f32>,
        #[property(get)]
        pub gpu_text: RefCell<String>,
        /// On hover: what it does on each card.
        #[property(get)]
        pub gpu_detail: RefCell<String>,
        /// Graphics memory on every card, bytes; 0 when unknown.
        #[property(get)]
        pub gpu_memory: Cell<u64>,
        #[property(get)]
        pub gpu_memory_text: RefCell<String>,
        /// The cards it uses, by short name.
        #[property(get)]
        pub gpu_card: RefCell<String>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ProcessRow {
        const NAME: &'static str = "TvProcessRow";
        type Type = super::ProcessRow;
    }

    #[glib::derived_properties]
    impl ObjectImpl for ProcessRow {}
}

glib::wrapper! {
    pub struct ProcessRow(ObjectSubclass<imp::ProcessRow>);
}

/// Set a number property and tell its listeners when it changed.
macro_rules! set_number {
    ($row:ident, $cell:ident, $notify:ident, $value:expr) => {{
        let value = $value;
        if $row.imp().$cell.replace(value) != value {
            $row.$notify();
        }
    }};
}

/// Set a text property and tell its listeners when it changed.
macro_rules! set_text {
    ($row:ident, $cell:ident, $notify:ident, $text:expr) => {{
        let text: String = $text;
        if *$row.imp().$cell.borrow() != text {
            *$row.imp().$cell.borrow_mut() = text;
            $row.$notify();
        }
    }};
}

impl ProcessRow {
    pub fn new(info: &ProcessInfo, gpu: ProcGpu, icons: &AppIcons) -> Self {
        let row: Self = glib::Object::new();
        let imp = row.imp();
        imp.pid.set(info.pid);
        imp.start_ticks.set(info.start_ticks);
        imp.kernel_thread.set(info.kernel_thread);
        *imp.pid_text.borrow_mut() = info.pid.to_string();
        *imp.icon.borrow_mut() = Some(icons.lookup(&info.name));
        row.identify(info);
        row.show(Values::of(info, gpu), true);
        row
    }

    /// An empty group row for `group`; [`ProcessRow::set_group`] fills it.
    pub fn new_group(group: Option<Arc<str>>) -> Self {
        let row: Self = glib::Object::new();
        let imp = row.imp();
        *imp.group.borrow_mut() = group;
        *imp.children.borrow_mut() = Some(gio::ListStore::new::<ProcessRow>());
        row
    }

    pub fn group(&self) -> Option<Arc<str>> {
        self.imp().group.borrow().clone()
    }

    /// The processes of a group row; `None` for a process row.
    pub fn children(&self) -> Option<gio::ListStore> {
        self.imp().children.borrow().clone()
    }

    pub fn group_name(&self) -> String {
        self.imp().group_name.borrow().clone()
    }

    pub fn is_group(&self) -> bool {
        self.imp().children.borrow().is_some()
    }

    /// The app this process is listed under in "Group by App".
    pub fn app_name(&self) -> String {
        self.imp().app_name.borrow().clone()
    }

    pub fn is_kernel_thread(&self) -> bool {
        self.imp().kernel_thread.get()
    }

    /// Whether End Process applies: a process, or an app's group. Not
    /// kernel threads (they cannot be ended) nor their group, nor Other
    /// Processes, which holds processes that have nothing to do with
    /// each other.
    pub fn can_end(&self) -> bool {
        if self.is_group() {
            !matches!(self.group().as_deref(), None | Some(KERNEL))
        } else {
            !self.is_kernel_thread()
        }
    }

    /// A group row's name and totals, from its processes. `relabel` remakes
    /// every text, after the units changed. Whether anything changed.
    pub fn set_group(
        &self,
        name: &str,
        icon: gio::Icon,
        members: &[ProcessRow],
        relabel: bool,
    ) -> bool {
        let imp = self.imp();
        if *imp.group_name.borrow() != name {
            *imp.group_name.borrow_mut() = name.to_owned();
        }
        for member in members {
            if *member.imp().app_name.borrow() != name {
                *member.imp().app_name.borrow_mut() = name.to_owned();
            }
        }
        set_text!(
            self,
            name,
            notify_name,
            format!("{name} ({})", members.len())
        );
        if imp.icon.borrow().as_ref() != Some(&icon) {
            self.set_icon(icon);
        }
        // One user for all, or none shown.
        let first = members.first();
        let same = first.filter(|f| members.iter().all(|m| m.uid() == f.uid()));
        imp.uid.set(same.map_or(u32::MAX, ProcessRow::uid));
        set_text!(
            self,
            user,
            notify_user,
            same.map(ProcessRow::user).unwrap_or_default()
        );
        let values: Vec<_> = members.iter().map(|m| m.imp().values.borrow()).collect();
        let total = Values::total(values.iter().map(|v| &**v));
        drop(values);
        self.show(total, relabel)
    }

    pub fn set_icon(&self, icon: gio::Icon) {
        *self.imp().icon.borrow_mut() = Some(icon);
        self.notify_icon();
    }

    /// Pid and start time: which process this row is.
    pub fn key(&self) -> (u32, u64) {
        (self.imp().pid.get(), self.imp().start_ticks.get())
    }

    /// Show a new reading; whether anything changed.
    pub fn update(
        &self,
        info: &ProcessInfo,
        gpu: ProcGpu,
        icons: &AppIcons,
        relabel: bool,
    ) -> bool {
        if *self.imp().name.borrow() != *info.name {
            self.set_icon(icons.lookup(&info.name));
        }
        // Both must run.
        let renamed = self.identify(info);
        self.show(Values::of(info, gpu), relabel) || renamed
    }

    /// What names a process. Any of it can change while it lives: it starts
    /// another program in its place, the desktop moves it to an app's unit,
    /// it changes its user, or a slow user database answers late.
    fn identify(&self, info: &ProcessInfo) -> bool {
        let imp = self.imp();
        let uid = info.uid.unwrap_or(u32::MAX);
        let same = *imp.name.borrow() == *info.name
            && *imp.user.borrow() == *info.user
            && imp.uid.get() == uid
            && *imp.group.borrow() == info.group;
        if same {
            return false;
        }
        *imp.group.borrow_mut() = info.group.clone();
        set_number!(self, uid, notify_uid, uid);
        set_text!(self, name, notify_name, info.name.to_string());
        set_text!(self, user, notify_user, info.user.to_string());
        true
    }

    /// Fill the number columns. An idle process, most of them, has the same
    /// numbers as before and costs one comparison; of the others, only the
    /// numbers that changed are written out. `relabel` writes them all.
    fn show(&self, values: Values, relabel: bool) -> bool {
        if *self.imp().values.borrow() == values && !relabel {
            return false;
        }
        let v = values.clone();
        let old = self.imp().values.replace(values);
        // 0 when unknown, so unknown sorts with idle.
        let known = |n: Option<u64>| n.unwrap_or(0);
        if relabel || old.cpu != v.cpu {
            set_number!(self, cpu, notify_cpu, as_shown(v.cpu));
            set_text!(self, cpu_text, notify_cpu_text, cpu_text(v.cpu));
        }
        if relabel || old.memory != v.memory {
            set_number!(self, memory, notify_memory, v.memory);
            set_text!(
                self,
                memory_text,
                notify_memory_text,
                format::size(v.memory)
            );
        }
        if relabel || old.download != v.download {
            set_number!(self, download, notify_download, known(v.download));
            set_text!(
                self,
                download_text,
                notify_download_text,
                amount(v.download, format::net_speed)
            );
        }
        if relabel || old.upload != v.upload {
            set_number!(self, upload, notify_upload, known(v.upload));
            set_text!(
                self,
                upload_text,
                notify_upload_text,
                amount(v.upload, format::net_speed)
            );
        }
        if relabel || old.disk_read != v.disk_read {
            set_number!(self, disk_read, notify_disk_read, known(v.disk_read));
            set_text!(
                self,
                disk_read_text,
                notify_disk_read_text,
                amount(v.disk_read, format::speed)
            );
        }
        if relabel || old.disk_write != v.disk_write {
            set_number!(self, disk_write, notify_disk_write, known(v.disk_write));
            set_text!(
                self,
                disk_write_text,
                notify_disk_write_text,
                amount(v.disk_write, format::speed)
            );
        }
        if relabel || old.gpu != v.gpu {
            let gpu = as_shown(v.gpu.busy.unwrap_or(0.0));
            set_number!(self, gpu, notify_gpu, gpu);
            set_text!(self, gpu_text, notify_gpu_text, gpu_text(v.gpu.busy));
            set_text!(self, gpu_detail, notify_gpu_detail, v.gpu.detail);
            set_number!(self, gpu_memory, notify_gpu_memory, known(v.gpu.memory));
            // A process whose GPU use is known and that holds no memory
            // uses none.
            let gpu_memory = v.gpu.memory.or(v.gpu.busy.map(|_| 0));
            set_text!(
                self,
                gpu_memory_text,
                notify_gpu_memory_text,
                amount(gpu_memory, format::size)
            );
            set_text!(self, gpu_card, notify_gpu_card, v.gpu.cards);
        }
        true
    }
}

/// `share` as precise as [`cpu_text`] writes it. Rows are sorted by this:
/// those that show the same number keep their order, instead of changing
/// places over differences nobody sees.
fn as_shown(share: f32) -> f32 {
    let value = share * 100.0;
    if value < 9.95 {
        (value * 10.0).round() / 1000.0
    } else {
        value.round() / 100.0
    }
}

/// Empty for none (an idle process), a dash when unknown (another user's
/// process).
fn amount(n: Option<u64>, format: impl Fn(u64) -> String) -> String {
    match n {
        Some(0) => String::new(),
        Some(n) => format(n),
        None => "—".to_owned(),
    }
}

/// Empty for a process that does not use the GPU, a dash when unknown
/// (another user's process).
fn gpu_text(share: Option<f32>) -> String {
    match share {
        Some(s) if s < 0.0005 => String::new(),
        Some(s) => cpu_text(s),
        None => "—".to_owned(),
    }
}

/// One decimal below 10%, so light processes are not all "0%".
fn cpu_text(share: f32) -> String {
    let value = share * 100.0;
    // 9.96 rounds to 10, which is written without a decimal.
    if value < 9.95 {
        format!("{value:.1}%")
    } else {
        format!("{value:.0}%")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_have_a_decimal_below_ten() {
        assert_eq!(cpu_text(0.0), "0.0%");
        assert_eq!(cpu_text(0.0994), "9.9%");
        assert_eq!(cpu_text(0.0996), "10%");
        assert_eq!(cpu_text(0.37), "37%");
        assert_eq!(gpu_text(Some(0.0)), "");
        // Sorted by what they show.
        assert_eq!(as_shown(0.0011), as_shown(0.0009));
        assert!(as_shown(0.0994) < as_shown(0.0996));
        assert!(as_shown(0.361) > as_shown(0.354));
        assert_eq!(gpu_text(None), "—");
    }

    fn values(cpu: f32, download: Option<u64>, gpu: Option<f32>, cards: &str) -> Values {
        Values {
            cpu,
            memory: 10,
            download,
            gpu: ProcGpu {
                busy: gpu,
                cards: cards.into(),
                ..ProcGpu::default()
            },
            ..Values::default()
        }
    }

    #[test]
    fn an_apps_total_is_unknown_only_when_every_process_is() {
        let members = [
            values(0.1, Some(5), Some(0.75), "Radeon"),
            values(0.2, None, Some(0.75), "Radeon, Arc"),
            values(0.0, None, None, ""),
        ];
        let all = Values::total(members.iter());
        assert!((all.cpu - 0.3).abs() < 1e-6);
        assert_eq!(all.memory, 30);
        assert_eq!(all.download, Some(5));
        assert_eq!(all.upload, None);
        assert_eq!(all.gpu.busy, Some(1.0), "never more than the whole card");
        assert_eq!(all.gpu.cards, "Radeon, Arc");
    }

    fn info() -> ProcessInfo {
        ProcessInfo {
            pid: 42,
            name: "sh".into(),
            user: "1000".into(),
            uid: Some(1000),
            cpu: 0.0,
            memory: 0,
            threads: 1,
            state: 'S',
            start_ticks: 7,
            download: None,
            upload: Some(0),
            disk_read: None,
            disk_write: None,
            group: None,
            kernel_thread: false,
            gpu: None,
            gpu_cards: Vec::new(),
        }
    }

    #[test]
    fn a_row_follows_its_process() {
        let icons = AppIcons::empty();
        let mut info = info();
        let row = ProcessRow::new(&info, ProcGpu::default(), &icons);
        // Unknown from the first reading on, not blank.
        assert_eq!(row.gpu_memory_text(), "—");
        assert_eq!(row.download_text(), "—");
        assert_eq!(row.upload_text(), "");
        assert!(!row.update(&info, ProcGpu::default(), &icons, false));
        // It started another program and moved to an app.
        info.name = "firefox".into();
        info.group = Some("org.mozilla.firefox".into());
        assert!(row.update(&info, ProcGpu::default(), &icons, false));
        assert_eq!(row.name(), "firefox");
        assert_eq!(row.group().as_deref(), Some("org.mozilla.firefox"));
        let gpu = ProcGpu {
            busy: Some(0.0),
            ..ProcGpu::default()
        };
        assert!(row.update(&info, gpu, &icons, false));
        assert_eq!(row.gpu_memory_text(), "");
    }

    #[test]
    fn kernel_threads_and_mixed_groups_cannot_be_ended() {
        let icons = AppIcons::empty();
        let mut kernel = info();
        kernel.kernel_thread = true;
        assert!(!ProcessRow::new(&kernel, ProcGpu::default(), &icons).can_end());
        assert!(ProcessRow::new(&info(), ProcGpu::default(), &icons).can_end());
        assert!(!ProcessRow::new_group(None).can_end());
        assert!(!ProcessRow::new_group(Some(KERNEL.into())).can_end());
        assert!(ProcessRow::new_group(Some("firefox".into())).can_end());
    }
}
