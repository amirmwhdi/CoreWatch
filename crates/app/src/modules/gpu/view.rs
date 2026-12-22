//! The widgets of a card's page, and what they show.

use super::text::*;
use super::tiles::{Tile, ValueRow};
use super::usage::{engines_of, own_load, OnCard};
use super::{engine_name, kind_label};
use crate::format;
use crate::widgets::rows::{set_bar, usage_bar};
use crate::widgets::{set_label, set_subtitle, text_row, Graph};
use adw::prelude::*;
use std::cell::RefCell;
use std::time::{Duration, Instant};
use tuxvitals_core::gpu::{EngineClass, GpuDevice, GpuInfo, GpuKind, Missing, Temp};
use tuxvitals_core::process::GpuAccess;

/// Every widget of a card's page.
pub(super) struct CardView {
    warnings: gtk::Box,
    banners: RefCell<Vec<adw::Banner>>,
    title: gtk::Label,
    badge: gtk::Label,
    subtitle: gtk::Label,
    state: adw::PreferencesGroup,
    state_row: adw::ActionRow,
    awake: ProcessRows,
    monitored: gtk::Box,
    load: Tile,
    memory: Tile,
    hottest: Tile,
    power: Tile,
    graph: Graph,
    engines: adw::PreferencesGroup,
    engine_rows: RefCell<Vec<(EngineClass, adw::ActionRow, gtk::LevelBar)>>,
    vram: ValueRow,
    gtt: ValueRow,
    memory_busy: ValueRow,
    clock: ValueRow,
    mem_clock: ValueRow,
    temps: adw::PreferencesGroup,
    temp_rows: RefCell<Vec<(String, ValueRow)>>,
    slowing: ValueRow,
    power_now: ValueRow,
    power_limit: ValueRow,
    energy: ValueRow,
    fans: ValueRow,
    voltage: ValueRow,
    perf_state: ValueRow,
    pcie: ValueRow,
    pcie_traffic: ValueRow,
    processes: adw::PreferencesGroup,
    process_rows: ProcessRows,
    no_processes: adw::ActionRow,
    specs: adw::ExpanderRow,
    spec_rows: SpecRows,
}

struct SpecRows {
    model: adw::ActionRow,
    board: adw::ActionRow,
    driver: adw::ActionRow,
    firmware: adw::ActionRow,
    gtt: adw::ActionRow,
    pcie: adw::ActionRow,
    ids: adw::ActionRow,
    displays: adw::ActionRow,
    power_range: adw::ActionRow,
    fans: adw::ActionRow,
    mig: adw::ActionRow,
}

impl CardView {
    pub(super) fn new(content: &gtk::Box) -> Self {
        let warnings = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.append(&warnings);

        let title = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["title-2"])
            .build();
        let badge = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .css_classes(["caption-heading", "tv-badge"])
            .build();
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        heading.append(&title);
        heading.append(&badge);
        let subtitle = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["dim-label"])
            .build();
        let header = gtk::Box::new(gtk::Orientation::Vertical, 4);
        header.append(&heading);
        header.append(&subtitle);
        content.append(&header);

        // Asleep, resting, kept awake: the card's state and why.
        let state = adw::PreferencesGroup::builder().visible(false).build();
        let state_row = text_row("");
        state.add(&state_row);
        content.append(&state);

        // Everything below is for cards that are monitored at all.
        let monitored = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.append(&monitored);
        let flow = || {
            gtk::FlowBox::builder()
                .homogeneous(true)
                .min_children_per_line(1)
                .max_children_per_line(4)
                .column_spacing(12)
                .row_spacing(12)
                .selection_mode(gtk::SelectionMode::None)
                .build()
        };
        let tiles = flow();
        tiles.set_min_children_per_line(2);
        let load = Tile::new(&tiles, "Load");
        let memory = Tile::new(&tiles, "Video memory");
        let hottest = Tile::new(&tiles, "Temperature");
        let power = Tile::new(&tiles, "Power");
        monitored.append(&tiles);

        let graph = Graph::new(140);
        graph.show_captions();
        monitored.append(&graph);

        let engines = adw::PreferencesGroup::builder().title("Engines").build();
        monitored.append(&engines);

        let groups = flow();
        groups.set_max_children_per_line(3);
        let group = |title: &str| {
            let g = adw::PreferencesGroup::builder().title(title).build();
            groups.append(&g);
            g
        };
        let mem_group = group("Memory and Clocks");
        let vram = ValueRow::new(&mem_group, "Video memory");
        let gtt = ValueRow::new(&mem_group, "Shared memory (GTT)");
        let memory_busy = ValueRow::new(&mem_group, "Memory controller");
        let clock = ValueRow::new(&mem_group, "Core clock");
        let mem_clock = ValueRow::new(&mem_group, "Memory clock");
        let temps = group("Temperatures");
        let slowing = ValueRow::new(&temps, "Slowing down");
        let power_group = group("Power and Fans");
        let power_now = ValueRow::new(&power_group, "Power");
        let power_limit = ValueRow::new(&power_group, "Power limit");
        let energy = ValueRow::new(&power_group, "Energy used");
        let fans = ValueRow::new(&power_group, "Fans");
        let voltage = ValueRow::new(&power_group, "Core voltage");
        let perf_state = ValueRow::new(&power_group, "Performance state");
        let pcie = ValueRow::new(&power_group, "PCIe link");
        let pcie_traffic = ValueRow::new(&power_group, "PCIe traffic");
        monitored.append(&groups);

        let processes = adw::PreferencesGroup::builder()
            .title("Processes on This Card")
            .build();
        let no_processes = text_row("No process uses this card now");
        processes.add(&no_processes);
        monitored.append(&processes);

        let spec_group = adw::PreferencesGroup::new();
        let specs = adw::ExpanderRow::builder().title("Specifications").build();
        spec_group.add(&specs);
        content.append(&spec_group);
        let spec = |title: &str| {
            let row = text_row(title);
            row.set_subtitle_selectable(true);
            row.set_visible(false);
            row.add_css_class("property");
            specs.add_row(&row);
            row
        };
        let spec_rows = SpecRows {
            model: spec("Model"),
            board: spec("Board"),
            driver: spec("Driver"),
            firmware: spec("VBIOS"),
            gtt: spec("Shared memory (GTT)"),
            pcie: spec("PCIe link at most"),
            ids: spec("PCI ID"),
            displays: spec("Displays"),
            power_range: spec("Power limit range"),
            fans: spec("Fans"),
            mig: spec("MIG instances"),
        };

        Self {
            warnings,
            banners: RefCell::default(),
            title,
            badge,
            subtitle,
            awake: ProcessRows::new(&state),
            state,
            state_row,
            monitored,
            load,
            memory,
            hottest,
            power,
            graph,
            engines,
            engine_rows: RefCell::default(),
            vram,
            gtt,
            memory_busy,
            clock,
            mem_clock,
            temps,
            temp_rows: RefCell::default(),
            slowing,
            power_now,
            power_limit,
            energy,
            fans,
            voltage,
            perf_state,
            pcie,
            pcie_traffic,
            process_rows: ProcessRows::new(&processes),
            processes,
            no_processes,
            specs,
            spec_rows,
        }
    }

    /// The card is gone (unplugged, driver unloaded).
    pub(super) fn gone(&self) {
        self.state.set_visible(true);
        self.state_row.set_title("This card is no longer connected");
        self.state_row
            .set_subtitle("It shows here again when it comes back.");
        self.monitored.set_visible(false);
        // Nothing keeps it awake, and nothing is wrong with it any more.
        self.awake.set(&[], false);
        self.set_warnings(&[]);
    }

    /// Add the load to the graph, also while the page is hidden.
    pub(super) fn record(&self, d: &GpuDevice, load: Option<f32>) {
        let value = graph_value(d, load);
        if let Some(value) = value {
            self.graph.push(value);
        }
        // A driver that gives neither a load nor a clock has no graph.
        self.graph
            .set_visible(value.is_some() || d.load != Err(Missing::NotSupported));
    }

    pub(super) fn update(
        &self,
        d: &GpuDevice,
        processes: &[OnCard],
        access: Option<GpuAccess>,
        last_awake: Option<Instant>,
        slowing_since: Option<Instant>,
    ) {
        let info = &d.info;
        if self.title.label() != info.name.as_str() {
            self.title.set_label(&info.name);
            self.graph
                .update_property(&[gtk::accessible::Property::Label(&format::fmt(
                    "Load of {model}",
                    &[("model", &info.name)],
                ))]);
        }
        set_label(&self.badge, &kind_label(info.kind));
        let mut sub: Vec<String> = Vec::new();
        if let Some(board) = &info.board_vendor {
            sub.push(board.clone());
        }
        if let Some(driver) = &info.driver {
            sub.push(driver.clone());
        }
        if let Some(link) = d.pcie {
            sub.push(link_text(link));
        }
        set_label(&self.subtitle, &sub.join(" · "));
        self.update_specs(info);

        if !info.kind.is_gpu() {
            self.state.set_visible(true);
            self.state_row.set_title("No monitoring data");
            self.state_row.set_subtitle(match info.kind {
                GpuKind::Virtual => "A virtual machine's graphics; its host has the real card.",
                _ => "This device only drives displays.",
            });
            self.monitored.set_visible(false);
            return;
        }
        // Asleep, resting, resetting, no NVML: nothing to read, only why.
        let nothing = nothing_to_read(d.load);
        self.monitored.set_visible(!nothing);
        self.set_warnings(&warnings(d, slowing_since.map(|since| since.elapsed())));
        self.update_state(d, processes, last_awake);
        if nothing {
            return;
        }

        // The load: the card's own, else the processes' (ARM).
        let own = own_load(processes);
        let (load, load_detail) = match (d.load, own) {
            (Ok(load), _) => (Some(load), String::new()),
            (Err(Missing::NotSupported), Some(load)) => {
                (Some(load), String::from("From your own processes"))
            }
            (Err(missing), _) => (None, load_text(Err(missing))),
        };
        self.load.set(
            &load.map_or_else(|| "—".to_owned(), format::percent),
            &load_detail,
        );
        // Memory: video memory, else what an integrated card shares.
        let gtt_total = info.specs.as_ref().and_then(|s| s.gtt_total);
        match (d.vram_used, d.vram_total, d.gtt_used) {
            (Some(used), total, gtt) if info.kind == GpuKind::Discrete || gtt.is_none() => {
                self.memory.set(
                    &format::size(used),
                    &total.map_or_else(String::new, |t| of(format::size(t))),
                );
            }
            (_, _, Some(gtt)) => self.memory.set(
                &format::size(gtt),
                &gtt_total.map_or_else(|| String::from("Shared memory"), |t| of(format::size(t))),
            ),
            // Never reported by the card (Intel's integrated graphics share
            // memory and say nothing of it): what the processes hold.
            _ => {
                let held: Option<u64> = processes
                    .iter()
                    .filter_map(|p| p.usage.memory)
                    .reduce(|a, b| a + b);
                match held {
                    Some(bytes) => self
                        .memory
                        .set(&format::size(bytes), "Shared, held by apps"),
                    None => self.memory.show(false),
                }
            }
        }
        match d.hottest() {
            Some(t) => self.hottest.set(
                &format::celsius(t.celsius),
                &[
                    sensor_name(&t.label),
                    t.crit
                        .map(|c| format::fmt("limit {limit}", &[("limit", &format::celsius(c))])),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", "),
            ),
            None => self.hottest.show(false),
        }
        match (d.power_w, d.power_needs_root) {
            // An APU's sensor counts the processor too.
            (Some(w), _) if d.power_is_package => {
                self.power.set(&watts(w), "Whole processor package");
            }
            (Some(w), _) => self.power.set(
                &watts(w),
                &d.power_cap_w.map_or_else(String::new, |c| of(watts(c))),
            ),
            (None, true) => self
                .power
                .set("—", "Turn on Administrator Access in Preferences"),
            (None, false) if d.power_not_kept => {
                self.power.set("—", "Not reported by this processor");
            }
            (None, false) => self.power.show(false),
        }

        self.update_engines(d, processes);
        self.vram.set(match (d.vram_used, d.vram_total) {
            (Some(used), Some(total)) => Some(used_of(used, total)),
            (Some(used), None) => Some(format::size(used)),
            _ => None,
        });
        self.gtt.set(d.gtt_used.map(|used| match gtt_total {
            Some(total) => used_of(used, total),
            None => format::size(used),
        }));
        self.memory_busy.set(d.memory_busy.map(format::percent));
        self.clock.set(core_clock(d.freq_mhz, d.max_freq_mhz));
        self.mem_clock
            .set(pair(d.mem_freq_mhz, d.mem_max_freq_mhz, mhz));
        self.update_temps(&d.temps);
        self.slowing.set(d.throttle.as_deref().map(throttle_text));
        self.power_now.set(match (d.power_w, d.power_needs_root) {
            (Some(w), _) if d.power_is_package => Some(format::fmt(
                // an APU's power sensor covers the processor cores too
                "{power}, processor and graphics together",
                &[("power", &watts(w))],
            )),
            (Some(w), _) => Some(watts(w)),
            (None, true) => Some(String::from(
                "Needs administrator rights: turn on Administrator Access in Preferences",
            )),
            (None, false) if d.power_not_kept => Some(String::from(
                "Not reported: this processor lists an energy counter for its graphics \
                 but does not keep it (it stays at zero)",
            )),
            (None, false) => None,
        });
        self.power_limit.set(d.power_cap_w.map(|cap| {
            match info.specs.as_ref().and_then(|s| s.power_limit_range) {
                Some((min, max)) => format::fmt(
                    // a power limit and the range it can be set in
                    "{cap} ({min} to {max})",
                    &[
                        ("cap", &watts(cap)),
                        ("min", &watts(min)),
                        ("max", &watts(max)),
                    ],
                ),
                None => watts(cap),
            }
        }));
        self.energy.set(
            d.energy_j
                .map(|j| format!("{:.3} kWh since the driver loaded", j / 3.6e6)),
        );
        self.fans.set(fans_text(d));
        self.voltage.set(d.voltage_mv.map(|mv| {
            format::fmt(
                "{volts} V",
                &[("volts", &format!("{:.3}", mv as f32 / 1000.0))],
            )
        }));
        self.perf_state
            .set(d.perf_state.map(|p| format::fmt("P{p}", &[("p", &p)])));
        self.pcie.set(d.pcie.map(|now| {
            match info.specs.as_ref().and_then(|s| s.pcie_max) {
                Some(max) if max != now => format::fmt(
                    // the link now and at most, e.g. "Gen 3 x8 of Gen 4 x16"
                    "{now} of {max}",
                    &[("now", &link_text(now)), ("max", &link_text(max))],
                ),
                _ => link_text(now),
            }
        }));
        self.pcie_traffic.set(d.pcie_rx_tx.map(|(rx, tx)| {
            format::fmt(
                "In {rx} · Out {tx}",
                &[("rx", &format::speed(rx)), ("tx", &format::speed(tx))],
            )
        }));
        self.update_processes(processes, access, info);
        show_group_with_rows(
            &self.vram.group(),
            &[
                &self.vram,
                &self.gtt,
                &self.memory_busy,
                &self.clock,
                &self.mem_clock,
            ],
        );
        let temps = self.temp_rows.borrow();
        let mut temp_rows: Vec<&ValueRow> = temps.iter().map(|(_, r)| r).collect();
        temp_rows.push(&self.slowing);
        show_group_with_rows(&self.temps, &temp_rows);
        show_group_with_rows(
            &self.power_now.group(),
            &[
                &self.power_now,
                &self.power_limit,
                &self.energy,
                &self.fans,
                &self.voltage,
                &self.perf_state,
                &self.pcie,
                &self.pcie_traffic,
            ],
        );
    }

    /// The warnings at the top, in the banners already there: one that only
    /// changes a number keeps its place and its focus.
    fn set_warnings(&self, texts: &[String]) {
        let mut banners = self.banners.borrow_mut();
        while banners.len() > texts.len() {
            if let Some(banner) = banners.pop() {
                self.warnings.remove(&banner);
            }
        }
        while banners.len() < texts.len() {
            let banner = adw::Banner::builder()
                .use_markup(false)
                .revealed(true)
                .build();
            self.warnings.append(&banner);
            banners.push(banner);
        }
        for (banner, text) in banners.iter().zip(texts) {
            if banner.title() != text.as_str() {
                banner.set_title(text);
            }
        }
        self.warnings.set_visible(!texts.is_empty());
    }

    /// Asleep, resting, or awake and kept awake by apps.
    fn update_state(&self, d: &GpuDevice, processes: &[OnCard], last_awake: Option<Instant>) {
        let driver = d.info.driver.as_deref();
        if let Some((title, mut subtitle)) = d.load.err().and_then(|m| missing_text(m, driver)) {
            if d.asleep {
                if let Some(when) = last_awake {
                    subtitle = format::fmt(
                        "{text} Last awake {when} ago.",
                        &[
                            ("text", &subtitle),
                            ("when", &format::duration(when.elapsed().as_secs())),
                        ],
                    );
                }
            }
            self.state.set_visible(true);
            self.state_row.set_title(&title);
            self.state_row.set_subtitle(&subtitle);
            self.awake.set(&[], false);
            return;
        }
        // A discrete card that could sleep: say what keeps it awake.
        let can_sleep = d.info.kind == GpuKind::Discrete && d.info.sleeps_when_idle;
        if !can_sleep || (processes.is_empty() && d.info.displays.is_empty()) {
            self.state.set_visible(false);
            self.awake.set(&[], false);
            return;
        }
        self.state.set_visible(true);
        let mut why: Vec<String> = Vec::new();
        if !processes.is_empty() {
            let n = processes.len();
            why.push(format!("{n} {}", format::plural(n, "process", "processes")));
        }
        if !d.info.displays.is_empty() {
            why.push(format::fmt(
                "a display ({displays})",
                &[("displays", &d.info.displays.join(", "))],
            ));
        }
        self.state_row.set_title(&format::fmt(
            "Awake, kept awake by {why}",
            &[("why", &why.join(" and "))],
        ));
        self.state_row
            .set_subtitle("When they let go of it, the card can sleep and save power.");
        self.awake.set(&processes[..processes.len().min(8)], false);
    }

    /// One bar per kind of engine: the card's own figures where it has
    /// them (NVIDIA), else the sum of the processes'.
    fn update_engines(&self, d: &GpuDevice, processes: &[OnCard]) {
        let (engines, from_processes) = if d.engines.is_empty() {
            (engines_of(processes), true)
        } else {
            (d.engines.clone(), false)
        };
        self.engines.set_visible(!engines.is_empty());
        self.engines.set_description(from_processes.then_some(
            "From your own processes; other users' work counts only in the total load.",
        ));
        let mut rows = self.engine_rows.borrow_mut();
        let same = rows.len() == engines.len()
            && rows.iter().zip(&engines).all(|((c, _, _), (e, _))| c == e);
        if !same {
            for (_, row, _) in rows.drain(..) {
                self.engines.remove(&row);
            }
            for (class, _) in &engines {
                let row = text_row(&engine_name(class));
                let bar = usage_bar(160);
                row.add_suffix(&bar);
                self.engines.add(&row);
                rows.push((class.clone(), row, bar));
            }
        }
        for ((_, row, bar), (class, share)) in rows.iter().zip(&engines) {
            set_bar(bar, *share, false, &engine_name(class));
            set_subtitle(row, &format::percent(*share));
        }
    }

    fn update_temps(&self, temps: &[Temp]) {
        let mut rows = self.temp_rows.borrow_mut();
        let same = rows.len() == temps.len()
            && rows
                .iter()
                .zip(temps)
                .all(|((label, _), t)| *label == t.label);
        if !same {
            for (_, row) in rows.drain(..) {
                self.temps.remove(&row.row);
            }
            // The "Slowing down" row stays last.
            self.temps.remove(&self.slowing.row);
            for t in temps {
                let title = sensor_name(&t.label).unwrap_or_else(|| String::from("Temperature"));
                rows.push((t.label.clone(), ValueRow::new(&self.temps, &title)));
            }
            self.temps.add(&self.slowing.row);
        }
        for ((_, row), t) in rows.iter().zip(temps) {
            let value = format::celsius(t.celsius);
            row.set(Some(match t.crit {
                Some(crit) => format::fmt(
                    // a temperature and where the card slows down
                    "{value} / {limit}",
                    &[("value", &value), ("limit", &format::celsius(crit))],
                ),
                None => value,
            }));
        }
    }

    fn update_processes(&self, processes: &[OnCard], access: Option<GpuAccess>, info: &GpuInfo) {
        self.process_rows
            .set(&processes[..processes.len().min(10)], true);
        self.no_processes.set_visible(processes.is_empty());
        // NVML sees everyone's processes; DRM files only the user's own.
        let nvidia = info.driver.as_deref() == Some("nvidia");
        let note = match access {
            _ if nvidia => None,
            Some(GpuAccess::None) => {
                Some("Inside Flatpak the processes' graphics use cannot be read.")
            }
            Some(GpuAccess::Own) => Some(
                "Other users' processes are not shown without administrator rights: \
                     turn on Administrator Access in Preferences.",
            ),
            _ => None,
        };
        if self.processes.description().as_deref() != note {
            self.processes.set_description(note);
        }
    }

    fn update_specs(&self, info: &GpuInfo) {
        let r = &self.spec_rows;
        let specs = info.specs.as_ref();
        let set = |row: &adw::ActionRow, text: Option<String>| {
            row.set_visible(text.is_some());
            if let Some(text) = text {
                set_subtitle(row, &text);
            }
        };
        set(&r.model, Some(info.name.clone()));
        set(&r.board, info.board_vendor.clone());
        set(
            &r.driver,
            info.driver.as_ref().map(|driver| {
                match specs.and_then(|s| s.driver_version.as_ref()) {
                    Some(version) => format::fmt(
                        "{driver}, {version}",
                        &[("driver", driver), ("version", version)],
                    ),
                    None => driver.clone(),
                }
            }),
        );
        set(&r.firmware, specs.and_then(|s| s.firmware.clone()));
        set(&r.gtt, specs.and_then(|s| s.gtt_total).map(format::size));
        set(&r.pcie, specs.and_then(|s| s.pcie_max).map(link_text));
        set(
            &r.ids,
            match (&info.pci_ids, &info.board_ids) {
                (Some(ids), Some(board)) => Some(format::fmt(
                    "{ids} (board {board})",
                    &[("ids", ids), ("board", board)],
                )),
                (Some(ids), None) => Some(ids.clone()),
                _ => None,
            },
        );
        set(
            &r.displays,
            (!info.displays.is_empty()).then(|| info.displays.join(", ")),
        );
        set(
            &r.power_range,
            specs.and_then(|s| s.power_limit_range).map(|(min, max)| {
                format::fmt(
                    "{min} to {max}",
                    &[("min", &watts(min)), ("max", &watts(max))],
                )
            }),
        );
        set(
            &r.fans,
            specs
                .and_then(|s| s.fan_count)
                .filter(|n| *n > 0)
                .map(|n| n.to_string()),
        );
        set(
            &r.mig,
            specs
                .filter(|s| !s.mig_instances.is_empty())
                .map(|s| s.mig_instances.join(", ")),
        );
        self.specs.set_subtitle(match specs {
            None => "Read when the card is first seen awake",
            Some(_) => "",
        });
    }
}

/// Rows of processes that are kept from tick to tick: only their text
/// changes, so the pointer, the keyboard and a screen reader stay where
/// they are.
struct ProcessRows {
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<(adw::ActionRow, gtk::Label)>>,
}

impl ProcessRows {
    fn new(group: &adw::PreferencesGroup) -> Self {
        Self {
            group: group.clone(),
            rows: RefCell::default(),
        }
    }

    /// Show `processes`, with their busiest engine's share at the end.
    fn set(&self, processes: &[OnCard], with_share: bool) {
        let mut rows = self.rows.borrow_mut();
        while rows.len() > processes.len() {
            if let Some((row, _)) = rows.pop() {
                self.group.remove(&row);
            }
        }
        while rows.len() < processes.len() {
            let row = text_row("");
            let share = gtk::Label::builder()
                .css_classes(["numeric"])
                .visible(with_share)
                .build();
            row.add_suffix(&share);
            self.group.add(&row);
            rows.push((row, share));
        }
        for ((row, share), p) in rows.iter().zip(processes) {
            if row.title() != p.name {
                row.set_title(&p.name);
            }
            set_subtitle(row, &process_line(p));
            set_label(share, &format::percent(p.usage.busy()));
        }
    }
}

/// What to warn about: a sensor close to its limit, video memory almost
/// full, a slowdown (`slowing_for`: how long) that lasts.
fn warnings(d: &GpuDevice, slowing_for: Option<Duration>) -> Vec<String> {
    let mut texts: Vec<String> = Vec::new();
    if let Some((t, crit)) = d
        .hottest()
        .and_then(|t| Some((t, t.crit?)))
        .filter(|(t, crit)| t.celsius >= crit - NEAR_LIMIT_C)
    {
        let what = match sensor_name(&t.label) {
            Some(sensor) => format!("{sensor} temperature"),
            None => String::from("The temperature"),
        };
        let now = format::celsius(t.celsius);
        let left = crit - t.celsius;
        texts.push(if left < 0.5 {
            format!("{what} is {now}, at its limit")
        } else {
            format!(
                "{what} is {now}, {} below its limit",
                format::celsius_delta(left)
            )
        });
    }
    if d.crash_dump {
        texts.push(String::from(
            "The card hung and the driver reset it; apps using it may have closed. \
             The kernel log (journalctl -k) says why.",
        ));
    }
    if d.vram_fraction().is_some_and(|f| f >= VRAM_ALMOST_FULL) {
        texts.push(format!(
            "Video memory is almost full: {}",
            used_of(d.vram_used.unwrap_or(0), d.vram_total.unwrap_or(0))
        ));
    }
    if let (Some(time), Some(reasons)) = (slowing_for, &d.throttle) {
        if time >= LONG_SLOWDOWN {
            texts.push(format!(
                "Slowed down for {}: {}",
                format::duration(time.as_secs() / 60 * 60),
                throttle_text(reasons)
            ));
        }
    }
    texts
}

/// Show or hide a widget in a flow box, with the box's child around it.
pub(super) fn show_in_flow(widget: &gtk::Widget, visible: bool) {
    widget.set_visible(visible);
    if let Some(child) = widget.parent() {
        child.set_visible(visible);
    }
}

/// A group shows only with at least one row to show.
fn show_group_with_rows(group: &adw::PreferencesGroup, rows: &[&ValueRow]) {
    show_in_flow(group.upcast_ref(), rows.iter().any(|r| r.row.is_visible()));
}
