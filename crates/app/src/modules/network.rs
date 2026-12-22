//! Network page: one block per interface with a download and upload graph,
//! speeds, addresses and link details.

use super::{Module, ResourcePage};
use crate::format;
use crate::widgets::{set_label, set_subtitle, text_row, Graph, Scale, SensorGroup};
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use corewatch_core::network::{InterfaceKind, NetInterface, NetworkCollector};
use corewatch_core::sensors::Home;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use std::cell::RefCell;
use std::collections::BTreeMap;

fn collector(root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(NetworkCollector::new(root)?))
}

fn page() -> Box<dyn ResourcePage> {
    Box::new(NetworkPage::new())
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
    pages: None,
    sync: None,
};

/// How network graphs scale: to a round speed, but no further in than
/// 16 KiB/s, so an idle link does not look busy.
pub const SCALE: Scale = Scale {
    floor: 16.0 * 1024.0,
    round: format::net_scale,
    text: |top| format::net_speed(top as u64),
};

struct NetworkPage {
    sensors: SensorGroup,
    root: gtk::Widget,
    interfaces_box: gtk::Box,
    no_interfaces: adw::StatusPage,
    /// Widgets per interface, keyed by kernel name; kept while the interface
    /// exists so its graph keeps its history.
    blocks: RefCell<BTreeMap<String, InterfaceBlock>>,
    /// Interface names in display order, to notice when the set changes;
    /// `None` before the first sample.
    order: RefCell<Option<Vec<String>>>,
}

impl NetworkPage {
    /// The layout comes from `network-page.blp`; interface blocks are added
    /// at run time.
    fn new() -> Self {
        let view = view::NetworkView::new();
        let ui = view.imp();
        Self {
            interfaces_box: ui.interfaces_box.get(),
            no_interfaces: ui.no_interfaces.get(),
            blocks: RefCell::default(),
            order: RefCell::default(),
            sensors: SensorGroup::new(ui.sensors_group.get(), Home::Network),
            root: view.upcast(),
        }
    }

    /// Add blocks for new interfaces and drop blocks for removed ones;
    /// blocks of interfaces that stay keep their widgets.
    fn sync(&self, interfaces: &[NetInterface]) {
        let mut blocks = self.blocks.borrow_mut();
        let mut order = self.order.borrow_mut();
        let same = order
            .as_ref()
            .is_some_and(|names| names.iter().eq(interfaces.iter().map(|i| &i.name)));
        if !same {
            blocks.retain(|name, block| {
                let keep = interfaces.iter().any(|i| &i.name == name);
                if !keep {
                    self.interfaces_box.remove(&block.container);
                }
                keep
            });
            // Re-append in the collector's order: physical first, then VPNs.
            for interface in interfaces {
                let block = blocks
                    .entry(interface.name.clone())
                    .or_insert_with(|| InterfaceBlock::new(interface));
                if block.container.parent().is_some() {
                    self.interfaces_box.remove(&block.container);
                }
                self.interfaces_box.append(&block.container);
            }
            *order = Some(interfaces.iter().map(|i| i.name.clone()).collect());
            self.no_interfaces.set_visible(interfaces.is_empty());
        }
    }
}

impl ResourcePage for NetworkPage {
    fn id(&self) -> &'static str {
        "network"
    }

    fn title(&self) -> String {
        String::from("Network")
    }

    fn icon_name(&self) -> &'static str {
        "network-wireless-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn record(&self, snapshot: &Snapshot) {
        let Some(network) = &snapshot.network else {
            return;
        };
        self.sync(&network.interfaces);
        let blocks = self.blocks.borrow();
        for i in &network.interfaces {
            if let (Some(block), Some(rx), Some(tx)) = (blocks.get(&i.name), i.rx_bps, i.tx_bps) {
                block.graph.push_pair(rx as f32, tx as f32);
            }
        }
    }

    fn update(&self, snapshot: &Snapshot) {
        self.sensors.update(snapshot.sensors.as_ref());
        let Some(network) = &snapshot.network else {
            return;
        };
        let blocks = self.blocks.borrow();
        for interface in &network.interfaces {
            if let Some(block) = blocks.get(&interface.name) {
                block.update(interface);
            }
        }
    }

    fn has_data(&self, snapshot: &Snapshot) -> bool {
        snapshot.network.is_some()
    }

    fn summary(&self, snapshot: &Snapshot) -> Option<String> {
        // Download and upload together, like the Disks row: short enough
        // for the sidebar.
        snapshot
            .network
            .as_ref()
            .map(|n| format::net_speed(n.rx_bps().saturating_add(n.tx_bps())))
    }
}

/// Heading, traffic graph and detail rows of one interface.
struct InterfaceBlock {
    container: gtk::Box,
    description: gtk::Label,
    graph: Graph,
    download: adw::ActionRow,
    upload: adw::ActionRow,
    ipv4: adw::ActionRow,
    ipv6: adw::ActionRow,
    wifi: adw::ActionRow,
    /// The hardware address, which Wi-Fi may change with each connection.
    mac: adw::ActionRow,
}

impl InterfaceBlock {
    fn new(interface: &NetInterface) -> Self {
        let title = gtk::Label::builder()
            .label(kind_label(interface.kind))
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        let description = gtk::Label::builder()
            .label(interface.name.as_str())
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();

        let graph = Graph::new_autoscale(100, SCALE);
        graph.show_captions();
        graph.update_property(&[gtk::accessible::Property::Label(&format::fmt(
            "Traffic of {name}",
            &[("name", &interface.name)],
        ))]);

        let row = |title: &str| {
            let row = text_row(title);
            row.set_subtitle("…");
            row.set_subtitle_selectable(true);
            row
        };
        let (download, upload) = (row("Download"), row("Upload"));
        download.add_prefix(&legend_dot("primary"));
        upload.add_prefix(&legend_dot("secondary"));
        let (ipv4, ipv6) = (row("IPv4 address"), row("IPv6 address"));
        let wifi = row("Wi-Fi network");
        wifi.set_visible(false);
        let rows = adw::PreferencesGroup::new();
        rows.add(&download);
        rows.add(&upload);
        rows.add(&wifi);
        rows.add(&ipv4);
        rows.add(&ipv6);
        let mac = row("Hardware address");
        rows.add(&mac);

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
            graph,
            download,
            upload,
            ipv4,
            ipv6,
            wifi,
            mac,
        }
    }

    fn update(&self, interface: &NetInterface) {
        if let (Some(rx), Some(tx)) = (interface.rx_bps, interface.tx_bps) {
            self.graph.describe(&format!(
                "Download {}, upload {}",
                format::net_speed(rx),
                format::net_speed(tx)
            ));
        }
        set_label(&self.description, &details(interface));
        let received = format!("{} received", format::size(interface.rx_total));
        set_subtitle(&self.download, &transfer(interface.rx_bps, &received));
        let sent = format!("{} sent", format::size(interface.tx_total));
        set_subtitle(&self.upload, &transfer(interface.tx_bps, &sent));

        let join = |ips: Vec<String>| ips.join("\n");
        let v4 = join(
            interface
                .addresses
                .ipv4
                .iter()
                .map(ToString::to_string)
                .collect(),
        );
        let v6 = join(
            interface
                .addresses
                .ipv6
                .iter()
                .map(ToString::to_string)
                .collect(),
        );
        set_optional(&self.ipv4, &v4);
        set_optional(&self.ipv6, &v6);
        set_optional(&self.wifi, &wifi_text(interface));
        set_optional(&self.mac, interface.mac.as_deref().unwrap_or_default());
    }
}

/// "Home · 5 GHz · −60 dBm · 866.7 Mb/s"; empty when not on Wi-Fi.
fn wifi_text(interface: &NetInterface) -> String {
    let Some(w) = interface.wifi.as_ref().filter(|_| interface.connected) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    parts.push(
        w.ssid
            .clone()
            .unwrap_or_else(|| String::from("Hidden network")),
    );
    parts.extend(w.band().map(String::from));
    // signal strength in decibel-milliwatts, e.g. "−60 dBm"
    parts.extend(
        w.signal_dbm
            .map(|d| format::fmt("{dbm} dBm", &[("dbm", &d.to_string().replace('-', "−"))])),
    );
    parts.extend(
        w.tx_mbps
            .map(|m| format::fmt("{mbps} Mb/s", &[("mbps", &format!("{m:.0}"))])),
    );
    parts.join(" · ")
}

/// Set a row's text only when it changed, and hide the row when empty.
fn set_optional(row: &adw::ActionRow, text: &str) {
    row.set_visible(!text.is_empty());
    set_subtitle(row, text);
}

/// "wlp2s0 · Signal 80%", "enp3s0 · 1 Gb/s", "eth0 · Disconnected".
fn details(interface: &NetInterface) -> String {
    let state = if !interface.connected {
        String::from("Disconnected")
    } else if let Some(signal) = interface.signal {
        format::fmt("Signal {percent}", &[("percent", &format::percent(signal))])
    } else if let Some(mbps) = interface.link_mbps {
        link_speed(mbps)
    } else {
        String::from("Connected")
    };
    format::fmt(
        // interface name and state, e.g. "wlp2s0 · Signal 80%"
        "{name} · {state}",
        &[("name", &interface.name), ("state", &state)],
    )
}

/// Link speeds in the units on the box: "100 Mb/s", "2.5 Gb/s".
fn link_speed(mbps: u32) -> String {
    if mbps >= 1000 {
        let gbps = format!("{}", f64::from(mbps) / 1000.0);
        // a network link speed in gigabits, e.g. "2.5 Gb/s"
        format::fmt("{value} Gb/s", &[("value", &gbps)])
    } else {
        // a network link speed in megabits, e.g. "100 Mb/s"
        format::fmt("{value} Mb/s", &[("value", &mbps)])
    }
}

/// "1.2 MiB/s · 3.4 GiB received"; "…" while the speed is not known yet.
fn transfer(bps: Option<u64>, total: &str) -> String {
    match bps {
        Some(bps) => format::fmt(
            "{speed} · {total}",
            &[("speed", &format::net_speed(bps)), ("total", &total)],
        ),
        None => "…".to_owned(),
    }
}

fn kind_label(kind: InterfaceKind) -> String {
    match kind {
        InterfaceKind::Ethernet => String::from("Ethernet"),
        InterfaceKind::WiFi => String::from("Wi-Fi"),
        InterfaceKind::Stacked => String::from("Bridge, bond or VLAN"),
        InterfaceKind::Vpn => String::from("VPN"),
        InterfaceKind::Other => String::from("Network"),
    }
}

/// The small colored dot that ties a row to its line in the graph.
pub fn legend_dot(series: &str) -> gtk::Widget {
    gtk::Box::builder()
        .valign(gtk::Align::Center)
        .css_classes(["cw-dot", series])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
        .upcast()
}

// The `CwNetworkPage` template from `data/ui/stable/network-page.blp`.
page_template!(NetworkView, "CwNetworkPage", "/io/github/amirmwhdi/Corewatch/ui/network-page.ui", {
    sensors_group: adw::PreferencesGroup,
    interfaces_box: gtk::Box,
    no_interfaces: adw::StatusPage,
});
