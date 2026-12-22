//! Network: ip, ethtool and iw.

use super::report::{margin, moving, Report, EXACT, MIB};
use super::tools::{self, fields, number};
use crate::Snapshot;

pub(super) fn compare(r: &mut Report, snap: &Snapshot) {
    let Some(n) = &snap.network else { return };
    const S: &str = "Network";
    for iface in &n.interfaces {
        let ip = r.tool("ip", &["-s", "link", "show", "dev", &iface.name]);
        let (mac, rx, tx) = match &ip {
            Ok(t) => tools::parse_ip_link(t),
            Err(_) => (None, None, None),
        };
        let has = |v: Option<u64>| {
            ip.as_ref()
                .map(|_| v.map(|v| v as f64))
                .map_err(Clone::clone)
        };
        if let Some(shown) = &iface.mac {
            r.word(
                S,
                format!("{} hardware address", iface.name),
                Some(shown),
                ip.as_ref().map(|_| mac.clone()).map_err(Clone::clone),
                "ip link",
            );
        }
        // Read a moment later: a little more traffic.
        let slack = |rate: Option<u64>| moving(MIB.max(rate.unwrap_or(0) as f64 * 5.0), 0.0);
        r.number(
            S,
            format!("{} received", iface.name),
            "B",
            Some(iface.rx_total as f64),
            has(rx),
            "ip -s link",
            slack(iface.rx_bps),
        );
        r.number(
            S,
            format!("{} sent", iface.name),
            "B",
            Some(iface.tx_total as f64),
            has(tx),
            "ip -s link",
            slack(iface.tx_bps),
        );
        if let Some(mbps) = iface.link_mbps {
            let ethtool = r
                .tool("ethtool", &[&iface.name])
                .map(|t| fields(&t).get("Speed").and_then(|v| number(v)));
            r.number(
                S,
                format!("{} link speed", iface.name),
                "Mb/s",
                Some(f64::from(mbps)),
                ethtool,
                "ethtool",
                EXACT,
            );
        }
        if let Some(wifi) = &iface.wifi {
            let iw = r
                .tool("iw", &["dev", &iface.name, "link"])
                .map(|t| fields(&t));
            let get = |k: &str| iw.as_ref().map(|f| f.get(k).cloned()).map_err(Clone::clone);
            r.text(
                S,
                format!("{} network", iface.name),
                wifi.ssid.as_deref(),
                get("SSID"),
                "iw link",
            );
            // Corewatch shows the signal averaged over the last frames, as
            // `iw station dump` does under "signal avg"; `iw link`'s is the
            // last frame's alone.
            let avg = r
                .tool("iw", &["dev", &iface.name, "station", "dump"])
                .map(|t| {
                    let f = fields(&t);
                    f.get("signal avg")
                        .or_else(|| f.get("signal"))
                        .and_then(|v| number(v))
                });
            r.number(
                S,
                format!("{} signal (average)", iface.name),
                "dBm",
                wifi.signal_dbm.map(f64::from),
                avg,
                "iw station dump",
                moving(4.0, 0.0),
            );
            r.number(
                S,
                format!("{} frequency", iface.name),
                "MHz",
                wifi.freq_mhz.map(f64::from),
                get("freq").map(|v| v.and_then(|v| number(&v))),
                "iw link",
                margin(1.0, 0.0),
            );
            r.number(
                S,
                format!("{} send rate", iface.name),
                "Mb/s",
                wifi.tx_mbps.map(f64::from),
                get("tx bitrate").map(|v| v.and_then(|v| number(&v))),
                "iw link",
                moving(1.0, 0.3),
            );
        }
    }
}
