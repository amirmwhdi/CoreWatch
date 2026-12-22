//! CPU page: total usage graph, model, frequency, power, one small graph per
//! core.

use super::{Module, ResourcePage};
use crate::format;
use crate::widgets::{set_label, set_subtitle, Graph, SensorGroup};
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use corewatch_core::cpu::{CoreKind, CoreSample, CpuCollector, CpuSample, Topology};
use corewatch_core::sensors::Home;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use std::cell::{Cell, RefCell};

fn collector(root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(CpuCollector::new(root)?))
}

fn page() -> Box<dyn ResourcePage> {
    Box::new(CpuPage::new())
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
    pages: None,
    sync: None,
};

/// A power reading missing this many times in a row is no longer shown.
const POWER_MISSES: u32 = 3;

struct CpuPage {
    sensors: SensorGroup,
    root: gtk::Widget,
    total: Graph,
    model: adw::ActionRow,
    usage: adw::ActionRow,
    freq: adw::ActionRow,
    power: adw::ActionRow,
    /// Readings in a row without the power a counter should give.
    power_misses: Cell<u32>,
    pressure: adw::ActionRow,
    core_grid: gtk::FlowBox,
    cores: RefCell<Vec<CoreCell>>,
    /// The kernel numbers of the cores the grid shows, in order.
    core_ids: RefCell<Vec<usize>>,
}

/// One core in the grid: its name and usage over a small graph.
struct CoreCell {
    name: gtk::Label,
    usage: gtk::Label,
    graph: Graph,
}

impl CoreCell {
    fn new() -> (Self, gtk::Box) {
        let label = |xalign: f32| {
            gtk::Label::builder()
                .xalign(xalign)
                .css_classes(["caption", "numeric"])
                .build()
        };
        // In a narrow cell the name gives way, never the number.
        let name = label(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.set_hexpand(true);
        let usage = label(1.0);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        line.append(&name);
        line.append(&usage);
        let graph = Graph::new(48);
        graph.set_width_request(96);
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 4);
        cell.set_width_request(96);
        cell.append(&line);
        cell.append(&graph);
        (Self { name, usage, graph }, cell)
    }

    fn update(&self, core: &CoreSample) {
        set_label(&self.usage, &format::percent(core.usage));
        let name = match core.kind {
            None => format!("CPU {}", core.id),
            // On a hybrid processor: "CPU 3 · P".
            Some(kind) => format!("CPU {} · {}", core.id, kind_letter(kind)),
        };
        if self.name.label() != name {
            self.name.set_label(&name);
            // In full, for screen readers; the graph says the usage itself.
            let full = match core.kind {
                None => name,
                Some(kind) => format!("CPU {}, {}", core.id, kind_name(kind)),
            };
            self.graph
                .update_property(&[gtk::accessible::Property::Label(&full)]);
        }
        // The kind and the clock, in the tooltip.
        let details: Vec<String> = [
            core.kind.map(|k| String::from(kind_name(k))),
            core.freq_mhz.map(|mhz| format!("{} GHz", ghz(mhz))),
        ]
        .into_iter()
        .flatten()
        .collect();
        let tooltip = details.join(" · ");
        if self.name.tooltip_text().unwrap_or_default() != tooltip {
            self.name
                .set_tooltip_text((!tooltip.is_empty()).then_some(tooltip.as_str()));
        }
    }
}

impl CpuPage {
    /// The layout comes from `cpu-page.blp`; keep handles to the parts that
    /// change.
    fn new() -> Self {
        let view = view::CpuView::new();
        let ui = view.imp();
        ui.total.show_captions();
        ui.total
            .update_property(&[gtk::accessible::Property::Label("Processor usage")]);
        Self {
            total: ui.total.get(),
            model: ui.model.get(),
            usage: ui.usage.get(),
            freq: ui.freq.get(),
            power: ui.power.get(),
            pressure: ui.pressure.get(),
            power_misses: Cell::new(0),
            core_grid: ui.core_grid.get(),
            cores: RefCell::default(),
            core_ids: RefCell::default(),
            sensors: SensorGroup::new(ui.sensors_group.get(), Home::Cpu),
            root: view.upcast(),
        }
    }

    /// One small graph per online core, built on the first sample and again
    /// when a core goes offline or comes back (CPU hotplug).
    fn ensure_cores(&self, ids: &[usize]) {
        if self.core_ids.borrow().as_slice() != ids {
            self.core_grid.remove_all();
            self.cores.borrow_mut().clear();
            *self.core_ids.borrow_mut() = ids.to_vec();
        }
        let mut cores = self.cores.borrow_mut();
        while cores.len() < ids.len() {
            let (core, cell) = CoreCell::new();
            self.core_grid.append(&cell);
            cores.push(core);
        }
    }

    fn update_power(&self, cpu: &CpuSample) {
        let missing = cpu.power_w.is_none() && !cpu.power_needs_root && cpu.power_counters;
        self.power_misses.set(if missing {
            self.power_misses.get().saturating_add(1)
        } else {
            0
        });
        let text = match (cpu.power_w, cpu.power_needs_root) {
            // e.g. "14.2 W (whole processor)"
            (Some(w), _) => format!("{w:.1} W (whole processor)"),
            (None, true) => String::from(
                "Needs administrator rights: turn on Administrator Access in Preferences",
            ),
            (None, false) if !cpu.power_counters => String::from(if cpu.info.virtual_machine {
                "Not reported inside a virtual machine"
            } else {
                "Not reported: this processor has no energy counters Linux reads"
            }),
            // There is no power until two reads; after a while without one
            // the last value is old.
            (None, false) if self.power_misses.get() < POWER_MISSES => return,
            (None, false) => String::from("Not available right now"),
        };
        set_subtitle(&self.power, &text);
        self.power.set_visible(true);
    }
}

/// The processor, and on ARM the board it sits on.
fn model_text(cpu: &CpuSample) -> String {
    match &cpu.info.board {
        Some(board) if *board != cpu.info.model => format!("{} · {board}", cpu.info.model),
        _ => cpu.info.model.clone(),
    }
}

/// "8 cores, 16 threads"; the kinds of cores on a hybrid processor. The
/// threads are the ones online now.
fn cores_text(online: usize, physical: Option<usize>, t: &Topology) -> String {
    let threads = format!("{online} {}", format::plural(online, "thread", "threads"));
    match physical {
        _ if t.prime_cores > 0 => format!(
            "{} prime, {} performance and {} efficient cores, {threads}",
            t.prime_cores, t.performance_cores, t.efficient_cores
        ),
        _ if t.is_hybrid() => format!(
            "{} performance and {} efficient cores, {threads}",
            t.performance_cores, t.efficient_cores
        ),
        Some(n) => format!("{n} {}, {threads}", format::plural(n, "core", "cores")),
        None => threads,
    }
}

/// "3.42".
fn ghz(mhz: u32) -> String {
    format!("{:.2}", f64::from(mhz) / 1000.0)
}

impl ResourcePage for CpuPage {
    fn id(&self) -> &'static str {
        "cpu"
    }

    fn title(&self) -> String {
        String::from("Processor")
    }

    fn icon_name(&self) -> &'static str {
        "cw-processor-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn record(&self, snapshot: &Snapshot) {
        let Some(cpu) = &snapshot.cpu else { return };
        self.total.push(cpu.usage);
        let ids: Vec<usize> = cpu.cores.iter().map(|c| c.id).collect();
        self.ensure_cores(&ids);
        for (cell, core) in self.cores.borrow().iter().zip(&cpu.cores) {
            cell.graph.push(core.usage);
        }
    }

    fn update(&self, snapshot: &Snapshot) {
        self.sensors.update(snapshot.sensors.as_ref());
        let Some(cpu) = &snapshot.cpu else { return };
        set_subtitle(&self.model, &model_text(cpu));
        let mut usage = format::percent(cpu.usage);
        if cpu.steal >= 0.01 {
            // a virtual machine whose host gives its time to other guests
            usage.push_str(&format!(
                " · {} taken by the host",
                format::percent(cpu.steal)
            ));
        }
        // e.g. "37% · 8 cores, 16 threads"
        let cores = cores_text(cpu.cores.len(), cpu.info.physical, &cpu.topology);
        set_subtitle(&self.usage, &format!("{usage} · {cores}"));
        let range = match (cpu.info.base_mhz, cpu.info.max_mhz) {
            (Some(base), Some(max)) => {
                format!(", base {} GHz, up to {} GHz", ghz(base), ghz(max))
            }
            (None, Some(max)) => format!(", up to {} GHz", ghz(max)),
            _ => String::new(),
        };
        set_subtitle(
            &self.freq,
            &match cpu.max_freq_mhz() {
                Some(mhz) => format!("{} GHz (fastest core){range}", ghz(mhz)),
                None if cpu.info.virtual_machine => {
                    String::from("Not reported inside this virtual machine")
                }
                None => String::from("Not reported by this processor's driver"),
            },
        );
        self.update_power(cpu);
        // The system-wide "full" line of the CPU is always zero: some only.
        format::set_pressure_row(&self.pressure, cpu.pressure.as_ref(), false);
        for (cell, core) in self.cores.borrow().iter().zip(&cpu.cores) {
            cell.update(core);
        }
    }

    fn has_data(&self, snapshot: &Snapshot) -> bool {
        snapshot.cpu.is_some()
    }

    fn summary(&self, snapshot: &Snapshot) -> Option<String> {
        snapshot.cpu.as_ref().map(|c| format::percent(c.usage))
    }
}

fn kind_name(kind: CoreKind) -> &'static str {
    match kind {
        CoreKind::Prime => "Prime core",
        CoreKind::Performance => "Performance core",
        CoreKind::Efficient => "Efficient core",
    }
}

/// "P" for a performance core, "E" for an efficient one, "X" for a prime one.
fn kind_letter(kind: CoreKind) -> &'static str {
    match kind {
        CoreKind::Prime => "X",
        CoreKind::Performance => "P",
        CoreKind::Efficient => "E",
    }
}

// The `CwCpuPage` template from `data/ui/stable/cpu-page.blp`.
page_template!(CpuView, "CwCpuPage", "/io/github/amirmwhdi/Corewatch/ui/cpu-page.ui", {
    sensors_group: adw::PreferencesGroup,
    total: crate::widgets::Graph,
    model: adw::ActionRow,
    usage: adw::ActionRow,
    freq: adw::ActionRow,
    power: adw::ActionRow,
    pressure: adw::ActionRow,
    core_grid: gtk::FlowBox,
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_are_the_ones_online() {
        let alike = Topology::default();
        assert_eq!(cores_text(8, Some(4), &alike), "4 cores, 8 threads");
        assert_eq!(cores_text(1, Some(1), &alike), "1 core, 1 thread");
        assert_eq!(cores_text(4, None, &alike), "4 threads");
    }
}
