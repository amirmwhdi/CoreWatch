//! What a Wi-Fi link is: the network's name, the band, the signal in dBm
//! and the bit rates, from the kernel's nl80211 interface (generic
//! netlink), the one NetworkManager and `iw` use.
//!
//! `/proc/net/wireless` (the old wireless extensions) has only a quality
//! number whose scale each driver picks, and is missing on kernels built
//! without `CFG80211_WEXT`.

use std::io;

const NETLINK_GENERIC: libc::c_int = 16;
const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;

const NL80211_CMD_GET_STATION: u8 = 17;
const NL80211_CMD_GET_INTERFACE: u8 = 5;
const NL80211_ATTR_IFINDEX: u16 = 3;
const NL80211_ATTR_IFTYPE: u16 = 5;
const NL80211_ATTR_STA_INFO: u16 = 21;
const NL80211_ATTR_WIPHY_FREQ: u16 = 38;
const NL80211_ATTR_SSID: u16 = 52;
/// Interface types that are a client of one access point: a station, and
/// the client side of Wi-Fi Direct.
const IFTYPE_STATION: u32 = 2;
const IFTYPE_P2P_CLIENT: u32 = 8;
const NL80211_STA_INFO_SIGNAL: u16 = 7;
const NL80211_STA_INFO_TX_BITRATE: u16 = 8;
const NL80211_STA_INFO_SIGNAL_AVG: u16 = 13;
const NL80211_STA_INFO_RX_BITRATE: u16 = 14;
const NL80211_RATE_INFO_BITRATE: u16 = 1;
const NL80211_RATE_INFO_BITRATE32: u16 = 5;

/// A Wi-Fi interface's link, as far as the driver tells.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WifiLink {
    /// The network's name; `None` when hidden or not valid UTF-8.
    pub ssid: Option<String>,
    /// The channel's frequency, in MHz (2412, 5180, 5955).
    pub freq_mhz: Option<u32>,
    /// The signal of the access point, in dBm (−30 strong, −90 weak).
    pub signal_dbm: Option<i32>,
    /// Bit rates the link runs at now, in Mbit/s.
    pub tx_mbps: Option<f32>,
    pub rx_mbps: Option<f32>,
}

impl WifiLink {
    /// "2.4 GHz", "5 GHz" or "6 GHz".
    pub fn band(&self) -> Option<&'static str> {
        match self.freq_mhz? {
            2400..=2500 => Some("2.4 GHz"),
            5150..=5925 => Some("5 GHz"),
            5926..=7125 => Some("6 GHz"),
            _ => None,
        }
    }
}

/// Signal strength as a share, the way NetworkManager shows it: −100 dBm
/// is 0, −50 dBm and stronger is 1.
pub fn dbm_to_share(dbm: i32) -> f32 {
    ((dbm + 100) as f32 / 50.0).clamp(0.0, 1.0)
}

/// Asks the kernel, over one socket kept open.
#[derive(Default)]
pub struct Reader {
    /// The socket, and the number nl80211 has on this system.
    open: Option<(Socket, u16)>,
}

impl Reader {
    /// What interface `ifindex` is connected to. `None` when it is not a
    /// Wi-Fi interface or nl80211 is not there.
    pub fn read(&mut self, ifindex: u32) -> Option<WifiLink> {
        if self.open.is_none() {
            let socket = Socket::open().ok()?;
            let family = family_id(&socket).ok()?;
            self.open = Some((socket, family));
        }
        let (socket, family) = self.open.as_ref()?;
        match ask(socket, *family, ifindex) {
            Ok(link) => Some(link),
            Err(_) => {
                // A late answer must not be taken for the next one's.
                self.open = None;
                None
            }
        }
    }
}

fn ask(socket: &Socket, family: u16, ifindex: u32) -> io::Result<WifiLink> {
    let mut link = WifiLink::default();
    let mut client = false;
    socket.request(family, NL80211_CMD_GET_INTERFACE, ifindex, false, |attrs| {
        client = parse_interface(attrs, &mut link);
    })?;
    // A hotspot's stations are the devices connected to it: none of their
    // signals is this computer's.
    if client {
        socket.request(family, NL80211_CMD_GET_STATION, ifindex, true, |attrs| {
            parse_station(attrs, &mut link);
        })?;
    }
    Ok(link)
}

/// The attributes of an nl80211 interface message. Returns whether the
/// interface is a client of an access point.
pub fn parse_interface(attrs: &[u8], link: &mut WifiLink) -> bool {
    let mut client = false;
    for (kind, value) in Attrs(attrs) {
        match kind {
            NL80211_ATTR_IFTYPE => {
                client = matches!(u32_of(value), Some(IFTYPE_STATION | IFTYPE_P2P_CLIENT));
            }
            NL80211_ATTR_SSID => {
                link.ssid = std::str::from_utf8(value)
                    .ok()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
            }
            NL80211_ATTR_WIPHY_FREQ => link.freq_mhz = u32_of(value),
            _ => {}
        }
    }
    client
}

/// The attributes of an nl80211 station message (the access point).
pub fn parse_station(attrs: &[u8], link: &mut WifiLink) {
    for (kind, value) in Attrs(attrs) {
        if kind != NL80211_ATTR_STA_INFO {
            continue;
        }
        let mut signal = None;
        let mut average = None;
        for (info, v) in Attrs(value) {
            match info {
                NL80211_STA_INFO_SIGNAL => signal = v.first().map(|b| i32::from(*b as i8)),
                NL80211_STA_INFO_SIGNAL_AVG => average = v.first().map(|b| i32::from(*b as i8)),
                NL80211_STA_INFO_TX_BITRATE => link.tx_mbps = bitrate(v),
                NL80211_STA_INFO_RX_BITRATE => link.rx_mbps = bitrate(v),
                _ => {}
            }
        }
        link.signal_dbm = average.or(signal).filter(|d| *d < 0);
    }
}

/// A rate info's bit rate, given in units of 100 kbit/s.
fn bitrate(attrs: &[u8]) -> Option<f32> {
    let mut rate = None;
    for (kind, v) in Attrs(attrs) {
        match kind {
            NL80211_RATE_INFO_BITRATE32 => rate = u32_of(v).or(rate),
            NL80211_RATE_INFO_BITRATE if rate.is_none() => {
                rate = v
                    .get(..2)
                    .map(|b| u32::from(u16::from_ne_bytes([b[0], b[1]])));
            }
            _ => {}
        }
    }
    rate.filter(|r| *r > 0).map(|r| r as f32 / 10.0)
}

fn u32_of(v: &[u8]) -> Option<u32> {
    Some(u32::from_ne_bytes(v.get(..4)?.try_into().ok()?))
}

/// Netlink attributes: (type, value) pairs, each padded to 4 bytes.
struct Attrs<'a>(&'a [u8]);

impl<'a> Iterator for Attrs<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let buf = self.0;
        if buf.len() < 4 {
            return None;
        }
        let len = usize::from(u16::from_ne_bytes([buf[0], buf[1]]));
        // The top two bits are flags (nested, byte order).
        let kind = u16::from_ne_bytes([buf[2], buf[3]]) & 0x3fff;
        if len < 4 || len > buf.len() {
            return None;
        }
        let value = &buf[4..len];
        self.0 = &buf[align(len).min(buf.len())..];
        Some((kind, value))
    }
}

fn align(len: usize) -> usize {
    (len + 3) & !3
}

fn attr(out: &mut Vec<u8>, kind: u16, value: &[u8]) {
    let len = 4 + value.len();
    out.extend_from_slice(&(len as u16).to_ne_bytes());
    out.extend_from_slice(&kind.to_ne_bytes());
    out.extend_from_slice(value);
    out.resize(align(out.len()), 0);
}

fn family_id(socket: &Socket) -> io::Result<u16> {
    let mut id = None;
    let mut attrs = Vec::new();
    attr(&mut attrs, CTRL_ATTR_FAMILY_NAME, b"nl80211\0");
    socket.send(GENL_ID_CTRL, CTRL_CMD_GETFAMILY, false, &attrs)?;
    socket.receive(|a| {
        for (kind, value) in Attrs(a) {
            if kind == CTRL_ATTR_FAMILY_ID {
                id = value.get(..2).map(|b| u16::from_ne_bytes([b[0], b[1]]));
            }
        }
    })?;
    id.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
}

struct Socket(libc::c_int);

impl Socket {
    fn open() -> io::Result<Self> {
        // SAFETY: plain socket(2) call.
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                NETLINK_GENERIC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let socket = Self(fd);
        // Never wait long: this runs on the sampler's thread.
        let timeout = libc::timeval {
            tv_sec: 0,
            tv_usec: 200_000,
        };
        // SAFETY: `timeout` is a timeval, as SO_RCVTIMEO expects.
        unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                std::ptr::addr_of!(timeout).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
        }
        Ok(socket)
    }

    fn send(&self, family: u16, cmd: u8, dump: bool, attrs: &[u8]) -> io::Result<()> {
        let mut msg = Vec::with_capacity(20 + attrs.len());
        let len = (16 + 4 + attrs.len()) as u32;
        let mut flags = libc::NLM_F_REQUEST as u16;
        if dump {
            flags |= libc::NLM_F_DUMP as u16;
        }
        msg.extend_from_slice(&len.to_ne_bytes());
        msg.extend_from_slice(&family.to_ne_bytes());
        msg.extend_from_slice(&flags.to_ne_bytes());
        msg.extend_from_slice(&1u32.to_ne_bytes()); // sequence
        msg.extend_from_slice(&0u32.to_ne_bytes()); // port: the kernel's
        msg.extend_from_slice(&[cmd, 1, 0, 0]); // genlmsghdr
        msg.extend_from_slice(attrs);
        // SAFETY: an all-zero sockaddr_nl is the kernel's address.
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        // SAFETY: `msg` and `addr` are live for the call.
        let sent = unsafe {
            libc::sendto(
                self.0,
                msg.as_ptr().cast(),
                msg.len(),
                0,
                std::ptr::addr_of!(addr).cast(),
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if sent < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn request(
        &self,
        family: u16,
        cmd: u8,
        ifindex: u32,
        dump: bool,
        each: impl FnMut(&[u8]),
    ) -> io::Result<()> {
        let mut attrs = Vec::new();
        attr(&mut attrs, NL80211_ATTR_IFINDEX, &ifindex.to_ne_bytes());
        self.send(family, cmd, dump, &attrs)?;
        self.receive(each)
    }

    /// Hand each message's attributes to `each`, up to the end of the
    /// answer (one message, or a dump's last).
    fn receive(&self, mut each: impl FnMut(&[u8])) -> io::Result<()> {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            // SAFETY: `buf` is live and writable for its length.
            let n = unsafe { libc::recv(self.0, buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut rest = &buf[..n as usize];
            let mut multi = false;
            while rest.len() >= 16 {
                let len = u32::from_ne_bytes(rest[0..4].try_into().unwrap_or([0; 4])) as usize;
                let kind = u16::from_ne_bytes([rest[4], rest[5]]);
                let flags = u16::from_ne_bytes([rest[6], rest[7]]);
                if len < 16 || len > rest.len() {
                    break;
                }
                multi |= flags & libc::NLM_F_MULTI as u16 != 0;
                match kind {
                    NLMSG_DONE => return Ok(()),
                    NLMSG_ERROR => {
                        let code = rest
                            .get(16..20)
                            .and_then(|b| b.try_into().ok())
                            .map_or(0, i32::from_ne_bytes);
                        return if code == 0 {
                            Ok(())
                        } else {
                            Err(io::Error::from_raw_os_error(-code))
                        };
                    }
                    _ if len >= 20 => each(&rest[20..len]),
                    _ => {}
                }
                rest = &rest[align(len).min(rest.len())..];
            }
            if !multi {
                return Ok(());
            }
        }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: the descriptor is ours and closed once.
        unsafe { libc::close(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_station_message_gives_signal_and_rates() {
        let mut tx = Vec::new();
        attr(&mut tx, NL80211_RATE_INFO_BITRATE32, &8667u32.to_ne_bytes());
        let mut rx = Vec::new();
        attr(&mut rx, NL80211_RATE_INFO_BITRATE, &5765u16.to_ne_bytes());
        let mut info = Vec::new();
        attr(&mut info, NL80211_STA_INFO_SIGNAL, &[(-58i8) as u8]);
        attr(&mut info, NL80211_STA_INFO_SIGNAL_AVG, &[(-60i8) as u8]);
        attr(&mut info, NL80211_STA_INFO_TX_BITRATE, &tx);
        attr(&mut info, NL80211_STA_INFO_RX_BITRATE, &rx);
        let mut msg = Vec::new();
        attr(&mut msg, NL80211_ATTR_STA_INFO, &info);
        let mut link = WifiLink::default();
        parse_station(&msg, &mut link);
        assert_eq!(link.signal_dbm, Some(-60));
        assert_eq!(link.tx_mbps, Some(866.7));
        assert_eq!(link.rx_mbps, Some(576.5));

        let mut iface = Vec::new();
        attr(&mut iface, NL80211_ATTR_SSID, b"Home");
        attr(&mut iface, NL80211_ATTR_WIPHY_FREQ, &5180u32.to_ne_bytes());
        assert!(!parse_interface(&iface, &mut link));
        for (kind, client) in [(IFTYPE_STATION, true), (3, false)] {
            let mut iface = iface.clone();
            attr(&mut iface, NL80211_ATTR_IFTYPE, &kind.to_ne_bytes());
            assert_eq!(parse_interface(&iface, &mut link), client);
        }
        assert_eq!(link.ssid.as_deref(), Some("Home"));
        assert_eq!(link.band(), Some("5 GHz"));
        assert_eq!(dbm_to_share(-60), 0.8);
        assert_eq!(dbm_to_share(-30), 1.0);
    }
}
