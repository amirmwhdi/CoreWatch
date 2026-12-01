//! `/proc/net/dev` and `/proc/net/wireless` parsing.
//!
//! `net/dev` has two header lines, then one line per interface:
//! `name: rx_bytes rx_packets … (8 receive counters) tx_bytes …`.

use crate::CollectError;
use std::collections::HashMap;

/// Byte counters of one interface, counting up since it came up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetCounters {
    pub rx: u64,
    pub tx: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetDevStat {
    pub name: String,
    pub counters: NetCounters,
}

/// Parse every usable line of `/proc/net/dev`.
///
/// Header lines (no `:`) are skipped. A file with interface lines of which
/// none can be read is an error.
pub fn parse_net_dev(text: &str) -> Result<Vec<NetDevStat>, CollectError> {
    let mut stats = Vec::new();
    let mut lines = 0usize;
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        lines += 1;
        let mut fields = rest.split_ascii_whitespace().map(str::parse::<u64>);
        let rx = fields.next().and_then(Result::ok);
        // Receive has 8 counters; transmit bytes is the 9th number.
        let tx = fields.nth(7).and_then(Result::ok);
        if let (Some(rx), Some(tx)) = (rx, tx) {
            stats.push(NetDevStat {
                name: name.trim().to_owned(),
                counters: NetCounters { rx, tx },
            });
        }
    }
    if lines > 0 && stats.is_empty() {
        return Err(CollectError::parse(
            "/proc/net/dev",
            format!("none of {lines} interface lines could be read"),
        ));
    }
    Ok(stats)
}

/// Signal per Wi-Fi interface, 0.0..=1.0.
///
/// Lines look like `wlan0: 0000   54.  -56.  -256 …`: status, the link
/// quality, the signal level, the noise. The quality's scale is each
/// driver's own (70 for Intel, 100 or 94 for others); the level is in dBm
/// for every cfg80211 driver, so it is used when it is one (negative), the
/// way NetworkManager reads it.
pub fn parse_wireless(text: &str) -> HashMap<String, f32> {
    text.lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            let mut fields = rest.split_ascii_whitespace().skip(1);
            let number = |f: Option<&str>| -> Option<f32> { f?.trim_end_matches('.').parse().ok() };
            let quality = number(fields.next());
            let level = number(fields.next());
            let share = match (level, quality) {
                (Some(dbm), _) if (-110.0..0.0).contains(&dbm) => {
                    super::wifi::dbm_to_share(dbm as i32)
                }
                (_, Some(q)) => (q / 70.0).clamp(0.0, 1.0),
                _ => return None,
            };
            Some((name.trim().to_owned(), share))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET_DEV: &str = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo:  123456     100    0    0    0     0          0         0   123456     100    0    0    0     0       0          0
wlp2s0: 9876543210 6000000 0 12 0 0 0 0 1234567890 3000000 0 0 0 0 0 0
";

    #[test]
    fn reads_receive_and_transmit_bytes() {
        let stats = parse_net_dev(NET_DEV).unwrap();
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].name, "lo");
        assert_eq!(
            stats[1],
            NetDevStat {
                name: "wlp2s0".into(),
                counters: NetCounters {
                    rx: 9_876_543_210,
                    tx: 1_234_567_890
                }
            }
        );
    }

    #[test]
    fn empty_file_is_fine_but_garbage_is_not() {
        assert!(parse_net_dev("header only\n").unwrap().is_empty());
        assert!(parse_net_dev("eth0: x y z\n").is_err());
    }

    #[test]
    fn wireless_signal_comes_from_the_level_in_dbm() {
        let text = "\
Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE
 face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22
wlp2s0: 0000   56.  -54.  -256        0      0      0      0     12        0
wlan1: 0000   56.  0.  0        0      0      0      0     12        0
";
        let q = parse_wireless(text);
        assert_eq!(q.len(), 2);
        // -54 dBm, whatever scale the quality uses.
        assert!((q["wlp2s0"] - 0.92).abs() < 1e-6);
        // No level in dBm: the quality, out of 70.
        assert!((q["wlan1"] - 0.8).abs() < 1e-6);
    }
}
