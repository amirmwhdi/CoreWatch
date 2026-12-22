//! Disk page: one block per physical disk (activity graph, read and write
//! speed, temperature and SMART health), then the space used on each local filesystem.

use super::{Module, ResourcePage};
use crate::format;
use crate::widgets::rows::{set_bar, usage_bar};
use crate::widgets::{set_label, set_subtitle, text_row, Graph, SensorGroup};
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use corewatch_core::disk::{DiskCollector, DiskDevice, DiskKind, Filesystem};
use corewatch_core::sensors::Home;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;

mod health;

fn collector(root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(DiskCollector::new(root)?))
}

fn page() -> Box<dyn ResourcePage> {
    Box::new(DiskPage::new())
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
    pages: None,
    sync: None,
};

/// Filesystems above this share of used space are called almost full.
const SPACE_WARNING: f32 = 0.9;

struct DiskPage {
    sensors: SensorGroup,
    root: gtk::Widget,
    disks_box: gtk::Box,
    no_disks: gtk::Label,
    /// Widgets per disk, by kernel name; kept while the disk stays plugged
    /// in so its graph keeps its history.
    disks: RefCell<HashMap<String, DiskBlock>>,
    /// The disks shown, in order; `None` before the first sample.
    order: RefCell<Option<Vec<DiskId>>>,
    fs_group: adw::PreferencesGroup,
    pressure_group: adw::PreferencesGroup,
    pressure: adw::ActionRow,
    /// `None` before the first sample.
    fs_rows: RefCell<Option<Vec<(PathBuf, adw::ActionRow, gtk::LevelBar)>>>,
}

/// What tells one disk from the next that gets its name (two USB drives
/// that are both `sdb`): the name, the model and the size.
type DiskId = (String, String, u64);

fn disk_id(d: &DiskDevice) -> DiskId {
    (d.name.clone(), d.model.clone(), d.size)
}

impl DiskPage {
    /// The layout comes from `disk-page.blp`; disk blocks and filesystem
    /// rows are added at run time.
    fn new() -> Self {
        let view = view::DiskView::new();
        let ui = view.imp();
        Self {
            disks_box: ui.disks_box.get(),
            no_disks: ui.no_disks.get(),
            disks: RefCell::default(),
            order: RefCell::default(),
            fs_group: ui.fs_group.get(),
            pressure_group: ui.pressure_group.get(),
            pressure: ui.pressure.get(),
            fs_rows: RefCell::default(),
            sensors: SensorGroup::new(ui.sensors_group.get(), Home::Disk),
            root: view.upcast(),
        }
    }

    /// Add blocks for new disks and drop blocks for unplugged ones; blocks of
    /// disks that stay keep their widgets.
    fn sync_disks(&self, devices: &[DiskDevice]) {
        let mut ids: Vec<DiskId> = devices.iter().map(disk_id).collect();
        ids.sort_by(|a, b| natural(&a.0, &b.0));
        let mut order = self.order.borrow_mut();
        if order.as_ref() == Some(&ids) {
            return;
        }
        // The first sample's disks were there at boot, as far as is known.
        let since_boot = order.is_none();
        let mut blocks = self.disks.borrow_mut();
        for old in order.iter().flatten().filter(|id| !ids.contains(id)) {
            if let Some(block) = blocks.remove(&old.0) {
                self.disks_box.remove(&block.container);
            }
            // The next disk with this name has a health of its own.
            crate::drive_smart::forget(&old.0);
        }
        for device in devices {
            blocks
                .entry(device.name.clone())
                .or_insert_with(|| DiskBlock::new(device, since_boot));
        }
        for (name, ..) in &ids {
            if let Some(block) = blocks.get(name) {
                if block.container.parent().is_some() {
                    self.disks_box.remove(&block.container);
                }
                self.disks_box.append(&block.container);
            }
        }
        self.no_disks.set_visible(ids.is_empty());
        *order = Some(ids);
    }

    /// Rebuild the rows only when the set of mount points changes; otherwise
    /// just refresh their text.
    fn sync_filesystems(&self, filesystems: &[Filesystem]) {
        let mut shown = self.fs_rows.borrow_mut();
        let same = shown.as_ref().is_some_and(|rows| {
            rows.iter()
                .map(|(path, ..)| path)
                .eq(filesystems.iter().map(|fs| &fs.mount_point))
        });
        if !same {
            for (_, row, _) in shown.iter().flatten() {
                self.fs_group.remove(row);
            }
            let rows = filesystems.iter().map(|fs| {
                let row = text_row(&fs.mount_point.to_string_lossy());
                row.set_subtitle_selectable(true);
                let bar = usage_bar(120);
                row.add_suffix(&bar);
                self.fs_group.add(&row);
                (fs.mount_point.clone(), row, bar)
            });
            *shown = Some(rows.collect());
            self.fs_group.set_visible(!filesystems.is_empty());
        }
        for ((_, row, bar), fs) in shown.iter().flatten().zip(filesystems) {
            set_subtitle(row, &filesystem_text(fs));
            let what = format!("Space used on {}", fs.mount_point.display());
            set_bar(bar, fs.space.used_fraction(), almost_full(fs), &what);
        }
    }
}

/// Whether the filesystem is worth a warning. One mounted read-only (a DVD,
/// an image) is always full.
fn almost_full(fs: &Filesystem) -> bool {
    !fs.read_only && fs.space.used_fraction() >= SPACE_WARNING
}

/// "120 GiB of 500 GiB used · ext4 · /dev/nvme0n1p2", with "Almost full" or
/// "read-only" where it is.
fn filesystem_text(fs: &Filesystem) -> String {
    let mut parts = Vec::new();
    if almost_full(fs) {
        parts.push(String::from("Almost full"));
    }
    parts.push(format!(
        "{} of {} used",
        format::size(fs.space.used),
        format::size(fs.space.total)
    ));
    if fs.read_only {
        parts.push(String::from("read-only"));
    }
    parts.push(fs.fs_type.clone());
    parts.push(fs.source.clone());
    parts.join(" · ")
}

/// Kernel names in the order people count: `nvme2n1` before `nvme10n1`.
fn natural(a: &str, b: &str) -> Ordering {
    // Split into runs of digits and of everything else.
    fn runs(s: &str) -> Vec<(Option<u64>, &str)> {
        let mut out = Vec::new();
        let mut rest = s;
        while let Some(first) = rest.chars().next() {
            let digits = first.is_ascii_digit();
            let end = rest
                .find(|c: char| c.is_ascii_digit() != digits)
                .unwrap_or(rest.len());
            let (run, tail) = rest.split_at(end);
            out.push((run.parse().ok(), run));
            rest = tail;
        }
        out
    }
    runs(a).cmp(&runs(b))
}

impl ResourcePage for DiskPage {
    fn id(&self) -> &'static str {
        "disk"
    }

    fn title(&self) -> String {
        String::from("Disks")
    }

    fn icon_name(&self) -> &'static str {
        "drive-harddisk-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn record(&self, snapshot: &Snapshot) {
        let Some(disk) = &snapshot.disk else { return };
        self.sync_disks(&disk.disks);
        let blocks = self.disks.borrow();
        for device in &disk.disks {
            if let (Some(block), Some(busy)) = (blocks.get(&device.name), device.busy) {
                block.graph.push(busy);
            }
        }
    }

    fn update(&self, snapshot: &Snapshot) {
        self.sensors.update(snapshot.sensors.as_ref());
        let Some(disk) = &snapshot.disk else { return };
        let blocks = self.disks.borrow();
        for device in &disk.disks {
            if let Some(block) = blocks.get(&device.name) {
                block.update(device);
            }
        }
        self.sync_filesystems(&disk.filesystems);
        self.pressure_group.set_visible(disk.pressure.is_some());
        format::set_pressure_row(&self.pressure, disk.pressure.as_ref(), true);
    }

    fn has_data(&self, snapshot: &Snapshot) -> bool {
        snapshot.disk.is_some()
    }

    fn summary(&self, snapshot: &Snapshot) -> Option<String> {
        snapshot.disk.as_ref().map(|d| format::speed(d.total_bps()))
    }
}

/// Heading, activity graph and the read and write rows of one disk.
struct DiskBlock {
    container: gtk::Box,
    description: gtk::Label,
    /// Since when the drive counts what it read and wrote: "since boot".
    since: &'static str,
    /// Units the description was written in; see `format::units_generation`.
    units: Cell<u32>,
    graph: Graph,
    activity: adw::ActionRow,
    read: adw::ActionRow,
    write: adw::ActionRow,
    /// Hidden for drives without a sensor.
    temp: adw::ActionRow,
    /// Hidden for drives without SMART data from UDisks.
    health: health::HealthRow,
}

impl DiskBlock {
    fn new(device: &DiskDevice, since_boot: bool) -> Self {
        let title = gtk::Label::builder()
            .label(device.model.as_str())
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["heading"])
            .build();
        let description = gtk::Label::builder()
            .label(block_description(device))
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();

        let graph = Graph::new(100);
        graph.show_captions();
        graph.update_property(&[gtk::accessible::Property::Label(&format::fmt(
            "Activity of {model}",
            &[("model", &device.model)],
        ))]);

        let row = |title: &str| {
            let row = text_row(title);
            row.set_subtitle("…");
            row
        };
        let activity = row("Activity");
        let (read, write) = (row("Read"), row("Write"));
        let rows = adw::PreferencesGroup::new();
        let temp = row("Temperature");
        temp.set_visible(false);
        let health = health::HealthRow::new();
        rows.add(&activity);
        rows.add(&read);
        rows.add(&write);
        rows.add(&temp);
        rows.add(health.widget());

        let header = gtk::Box::new(gtk::Orientation::Vertical, 2);
        header.append(&title);
        header.append(&description);

        let container = gtk::Box::new(gtk::Orientation::Vertical, 12);
        container.append(&header);
        container.append(&graph);
        container.append(&rows);

        Self {
            container,
            description,
            since: match device.kind {
                DiskKind::Usb | DiskKind::Removable => "since it was connected",
                _ if since_boot => "since boot",
                _ => "since it was connected",
            },
            units: Cell::new(format::units_generation()),
            graph,
            activity,
            read,
            write,
            temp,
            health,
        }
    }

    fn update(&self, device: &DiskDevice) {
        let units = format::units_generation();
        if self.units.replace(units) != units {
            set_label(&self.description, &block_description(device));
        }
        set_subtitle(
            &self.activity,
            &device.busy.map_or_else(
                || "…".to_owned(),
                |busy| format!("Busy {} of the time", format::percent(busy)),
            ),
        );
        set_subtitle(
            &self.read,
            &transfer(device.read_bps, device.read_total, self.since),
        );
        set_subtitle(
            &self.write,
            &transfer(device.write_bps, device.written_total, self.since),
        );
        // The kernel's sensor when there is one, otherwise UDisks (SMART).
        let smart = crate::drive_smart::temperature(&device.name);
        let temp = match (device.temp_c, smart) {
            (Some(now), _) => Some(format::celsius(now)),
            // UDisks reads it every ten minutes, but not while a hard disk
            // sleeps: say how old it is then.
            (None, Some((then, age))) if age >= OLD_READING => Some(format!(
                "{}, read {} ago",
                format::celsius(then),
                format::duration(age.as_secs())
            )),
            (None, Some((then, _))) => Some(format::celsius(then)),
            (None, None) => None,
        };
        // Drives that never report one say so; others (UDisks may still
        // be asked) show the row once a value comes.
        let never = match device.kind {
            DiskKind::Usb | DiskKind::Removable => {
                Some("Not reported: USB enclosures and card readers hide the drive's sensor")
            }
            DiskKind::Emmc => Some("Not reported by eMMC"),
            _ => None,
        };
        self.temp.set_visible(temp.is_some() || never.is_some());
        if let Some(text) = temp.as_deref().or(never) {
            set_subtitle(&self.temp, text);
        }
        self.health
            .update(crate::drive_smart::health(&device.name).as_ref());
    }
}

/// A temperature from UDisks older than this is shown with its age.
const OLD_READING: std::time::Duration = std::time::Duration::from_secs(20 * 60);

/// "NVMe · 512 GiB · nvme0n1"
fn block_description(device: &DiskDevice) -> String {
    format::fmt(
        // disk type, size and kernel name, e.g. "NVMe · 512 GiB · nvme0n1"
        "{kind} · {size} · {name}",
        &[
            ("kind", &kind_label(device.kind)),
            ("size", &format::size(device.size)),
            ("name", &device.name),
        ],
    )
}

/// "12.3 MiB/s · 4.1 GiB since boot"; "…" while the speed is not known yet.
fn transfer(bps: Option<u64>, total: u64, since: &str) -> String {
    match bps {
        Some(bps) => format!("{} · {} {since}", format::speed(bps), format::size(total)),
        None => "…".to_owned(),
    }
}

fn kind_label(kind: DiskKind) -> String {
    match kind {
        DiskKind::Nvme => String::from("NVMe"),
        DiskKind::Ssd => String::from("SSD"),
        DiskKind::Hdd => String::from("Hard disk"),
        DiskKind::Removable => String::from("Removable"),
        DiskKind::Usb => String::from("External (USB)"),
        DiskKind::Emmc => String::from("eMMC"),
    }
}

// The `CwDiskPage` template from `data/ui/stable/disk-page.blp`.
page_template!(DiskView, "CwDiskPage", "/io/github/amirmwhdi/Corewatch/ui/disk-page.ui", {
    sensors_group: adw::PreferencesGroup,
    disks_box: gtk::Box,
    no_disks: gtk::Label,
    fs_group: adw::PreferencesGroup,
    pressure_group: adw::PreferencesGroup,
    pressure: adw::ActionRow,
});

#[cfg(test)]
mod tests {
    use super::*;
    use corewatch_core::disk::Space;

    #[test]
    fn disks_in_the_order_people_count() {
        let mut names = ["sdb", "nvme10n1", "nvme2n1", "sda", "nvme2n2"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["nvme2n1", "nvme2n2", "nvme10n1", "sda", "sdb"]);
    }

    #[test]
    fn full_filesystems_say_so_in_words() {
        let fs = |used, read_only| Filesystem {
            mount_point: "/mnt".into(),
            source: "/dev/sda1".into(),
            fs_type: "ext4".into(),
            read_only,
            space: Space {
                total: 100,
                used,
                available: 100 - used,
            },
        };
        assert!(filesystem_text(&fs(95, false)).starts_with("Almost full · "));
        assert!(!filesystem_text(&fs(50, false)).contains("full"));
        // A DVD is always full.
        assert!(!almost_full(&fs(100, true)));
        assert!(filesystem_text(&fs(100, true)).contains("read-only"));
    }
}
