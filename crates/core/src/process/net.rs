//! Network traffic per process.
//!
//! The kernel counts the bytes of every TCP connection (`tcp_info`). One
//! `NETLINK_SOCK_DIAG` dump returns all of them with each socket's inode, and
//! `/proc/<pid>/fd` links (`socket:[inode]`) tell which process owns which
//! socket. The difference between two dumps, summed per process, is its
//! speed. UDP (and so QUIC) has no such counters and is not included, and
//! without root only the user's own processes can be matched to sockets. A
//! connection opened and closed between two dumps is never seen.
//!
//! The dump sees only this network namespace's sockets. A container has a
//! namespace of its own: all its traffic (its interfaces' counters, from
//! `/proc/<pid>/net/dev`) is given to its first process.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

/// Bytes sent (acknowledged by the peer) and received on one socket.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SocketBytes {
    pub sent: u64,
    pub received: u64,
}

/// At least this many scans between two searches for the owners of sockets.
/// A search happens only when a socket moves data and its owner is not
/// known yet, so on a quiet machine it hardly ever runs.
pub const OWNERS_EVERY: u32 = 3;

/// How long the network namespaces found are taken as all there are: finding
/// them takes a look at every process.
const NAMESPACES_EVERY: Duration = Duration::from_secs(5);

/// The TCP states (`tcp_states.h`) in which a socket can move data or has
/// moved its last: ESTABLISHED, FIN_WAIT1, FIN_WAIT2, CLOSE_WAIT, LAST_ACK
/// and CLOSING. Asked for the others too, the kernel also goes through its
/// tables of listening and of bound sockets.
const MOVING: u32 = 1 << 1 | 1 << 4 | 1 << 5 | 1 << 8 | 1 << 9 | 1 << 11;

const SOCK_DIAG_BY_FAMILY: u16 = 20;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const INET_DIAG_INFO: u16 = 2;
const NLMSG_HDR: usize = 16;
/// `struct inet_diag_msg`; the inode is its last field.
const DIAG_MSG: usize = 72;
/// `bytes_acked` and `bytes_received` in `struct tcp_info`.
const BYTES_ACKED: usize = 120;
const BYTES_RECEIVED: usize = 128;

/// The byte counters by inode of every TCP socket that is connected, IPv4
/// and IPv6.
pub fn tcp_sockets() -> io::Result<HashMap<u32, SocketBytes>> {
    let mut out = HashMap::new();
    dump_tcp(MOVING, |buf| parse_dump(buf, &mut out))?;
    Ok(out)
}

/// One TCP connection, for a process's details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub local: SocketAddr,
    pub remote: SocketAddr,
    pub state: TcpState,
}

/// The states of `tcp_states.h` a user cares about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TcpState {
    Established,
    Connecting,
    Listening,
    Closing,
}

/// Every TCP socket's addresses and state by inode, IPv4 and IPv6.
pub fn tcp_connections() -> io::Result<HashMap<u32, Connection>> {
    let mut out = HashMap::new();
    dump_tcp(u32::MAX, |buf| parse_connections(buf, &mut out))?;
    Ok(out)
}

/// Dump every TCP socket in one of `states` (a bit each) and hand each received buffer to `parse`, which
/// returns `true` at the end of the dump. Fails when the kernel gives no
/// dump (no `tcp_diag`), so that is not taken for "no connections"; without
/// IPv6, IPv4's sockets are all there are.
fn dump_tcp(states: u32, mut parse: impl FnMut(&[u8]) -> io::Result<bool>) -> io::Result<()> {
    let socket = NetlinkSocket::open()?;
    let mut buf = vec![0u8; 32 * 1024];
    for (seq, family) in [(1, libc::AF_INET), (2, libc::AF_INET6)] {
        socket.send(&dump_request(family as u8, states, seq))?;
        loop {
            let n = socket.recv(&mut buf)?;
            if n == 0 {
                break;
            }
            match parse(&buf[..n]) {
                Ok(false) => {}
                Ok(true) => break,
                Err(e) if family == libc::AF_INET6 => {
                    tracing::trace!("IPv6 socket counters: {e}");
                    break;
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// Each `struct inet_diag_msg` in one received buffer; `true` at the end of
/// the dump, and the kernel's error when it refused.
fn messages<'a>(mut buf: &'a [u8], mut each: impl FnMut(&'a [u8])) -> io::Result<bool> {
    while buf.len() >= NLMSG_HDR {
        let len = u32_at(buf, 0) as usize;
        let kind = u16::from_ne_bytes([buf[4], buf[5]]);
        if len < NLMSG_HDR || len > buf.len() {
            return Ok(true);
        }
        if kind == NLMSG_DONE {
            return Ok(true);
        }
        if kind == NLMSG_ERROR {
            // `struct nlmsgerr` starts with the negated errno; 0 is an
            // acknowledgement.
            let code = match buf.get(NLMSG_HDR..NLMSG_HDR + 4) {
                Some(b) => i32::from_ne_bytes([b[0], b[1], b[2], b[3]]),
                None => 0,
            };
            return if code == 0 {
                Ok(true)
            } else {
                Err(io::Error::from_raw_os_error(code.saturating_neg()))
            };
        }
        each(&buf[NLMSG_HDR..len]);
        buf = &buf[align(len).min(buf.len())..];
    }
    Ok(false)
}

/// Add the connections of one received buffer to `out`.
pub fn parse_connections(buf: &[u8], out: &mut HashMap<u32, Connection>) -> io::Result<bool> {
    messages(buf, |body| {
        if let Some((inode, connection)) = connection(body) {
            out.insert(inode, connection);
        }
    })
}

/// `struct inet_diag_msg`: family, state, timer, retrans, then the socket
/// id (ports and addresses in network order), and the inode last.
fn connection(body: &[u8]) -> Option<(u32, Connection)> {
    if body.len() < DIAG_MSG {
        return None;
    }
    let port = |at: usize| u16::from_be_bytes([body[at], body[at + 1]]);
    let addr = |at: usize| -> Option<IpAddr> {
        match i32::from(body[0]) {
            libc::AF_INET => Some(IpAddr::from(<[u8; 4]>::try_from(&body[at..at + 4]).ok()?)),
            libc::AF_INET6 => {
                let v6 = Ipv6Addr::from(<[u8; 16]>::try_from(&body[at..at + 16]).ok()?);
                // An IPv4 peer of an IPv6 socket.
                Some(v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4))
            }
            _ => None,
        }
    };
    let state = match body[1] {
        1 => TcpState::Established,
        2 | 3 => TcpState::Connecting,
        10 => TcpState::Listening,
        _ => TcpState::Closing,
    };
    let inode = u32_at(body, DIAG_MSG - 4);
    let local = SocketAddr::new(addr(8)?, port(4));
    let remote = SocketAddr::new(addr(24)?, port(6));
    (inode != 0).then_some((
        inode,
        Connection {
            local,
            remote,
            state,
        },
    ))
}

/// A `SOCK_DIAG_BY_FAMILY` dump of every TCP socket in one of `states`,
/// asking for `tcp_info`.
fn dump_request(family: u8, states: u32, seq: u32) -> Vec<u8> {
    let len = NLMSG_HDR + 56;
    let mut msg = Vec::with_capacity(len);
    msg.extend_from_slice(&(len as u32).to_ne_bytes());
    msg.extend_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    let flags = (libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16;
    msg.extend_from_slice(&flags.to_ne_bytes());
    msg.extend_from_slice(&seq.to_ne_bytes());
    msg.extend_from_slice(&0u32.to_ne_bytes());
    // struct inet_diag_req_v2
    msg.push(family);
    msg.push(libc::IPPROTO_TCP as u8);
    msg.push(1 << (INET_DIAG_INFO - 1));
    msg.push(0);
    msg.extend_from_slice(&states.to_ne_bytes());
    msg.resize(len, 0); // struct inet_diag_sockid: match any
    msg
}

/// Add the sockets of one received buffer to `out`. Returns `true` at the
/// end of the dump.
pub fn parse_dump(buf: &[u8], out: &mut HashMap<u32, SocketBytes>) -> io::Result<bool> {
    messages(buf, |body| {
        if body.len() >= DIAG_MSG {
            let inode = u32_at(body, DIAG_MSG - 4);
            if let Some(bytes) = tcp_info(&body[DIAG_MSG..]) {
                if inode != 0 {
                    out.insert(inode, bytes);
                }
            }
        }
    })
}

/// The counters in the `INET_DIAG_INFO` attribute.
fn tcp_info(mut attrs: &[u8]) -> Option<SocketBytes> {
    while attrs.len() >= 4 {
        let len = usize::from(u16::from_ne_bytes([attrs[0], attrs[1]]));
        let kind = u16::from_ne_bytes([attrs[2], attrs[3]]);
        if len < 4 || len > attrs.len() {
            return None;
        }
        let data = &attrs[4..len];
        if kind == INET_DIAG_INFO && data.len() >= BYTES_RECEIVED + 8 {
            return Some(SocketBytes {
                sent: u64_at(data, BYTES_ACKED),
                received: u64_at(data, BYTES_RECEIVED),
            });
        }
        attrs = &attrs[align(len).min(attrs.len())..];
    }
    None
}

fn align(len: usize) -> usize {
    (len + 3) & !3
}

fn u32_at(buf: &[u8], at: usize) -> u32 {
    let mut b = [0; 4];
    b.copy_from_slice(&buf[at..at + 4]);
    u32::from_ne_bytes(b)
}

fn u64_at(buf: &[u8], at: usize) -> u64 {
    let mut b = [0; 8];
    b.copy_from_slice(&buf[at..at + 8]);
    u64::from_ne_bytes(b)
}

struct NetlinkSocket(libc::c_int);

impl NetlinkSocket {
    fn open() -> io::Result<Self> {
        // SAFETY: plain socket(2); the descriptor is owned by the returned value.
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
                libc::NETLINK_SOCK_DIAG,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(fd))
    }

    fn send(&self, msg: &[u8]) -> io::Result<()> {
        // SAFETY: an all-zero sockaddr_nl addresses the kernel.
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        // SAFETY: msg and addr outlive the call; lengths match.
        let n = unsafe {
            libc::sendto(
                self.0,
                msg.as_ptr().cast(),
                msg.len(),
                0,
                std::ptr::addr_of!(addr).cast(),
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: buf is valid for writes of its length.
        let n = unsafe { libc::recv(self.0, buf.as_mut_ptr().cast(), buf.len(), 0) };
        usize::try_from(n).map_err(|_| io::Error::last_os_error())
    }
}

impl Drop for NetlinkSocket {
    fn drop(&mut self) {
        // SAFETY: the descriptor is ours and closed once.
        unsafe { libc::close(self.0) };
    }
}

/// The inode of a descriptor link to a socket (`socket:[4567]`).
pub fn socket_inode(link: &str) -> Option<u32> {
    link.strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

/// Which process owns which socket.
#[derive(Debug, Default)]
pub struct Owners {
    /// Socket inode to pid.
    pub sockets: HashMap<u32, u32>,
}

/// [`Owners`] from `ls -l /proc/[0-9]*/fd`, as filtered by the Flatpak host
/// script: `D /proc/123/fd:` starts a process and `F 4567]` is one
/// of its sockets.
pub fn parse_fd_listing<'a>(lines: impl IntoIterator<Item = &'a str>) -> Owners {
    let mut owners = Owners::default();
    let mut pid = None;
    for line in lines {
        if let Some(dir) = line.strip_prefix("D ") {
            pid = dir
                .strip_prefix("/proc/")
                .and_then(|d| d.split('/').next())
                .and_then(|p| p.parse().ok());
        } else if let (Some(inode), Some(pid)) = (line.strip_prefix("F "), pid) {
            if let Ok(inode) = inode.trim_end_matches(']').parse() {
                owners.sockets.entry(inode).or_insert(pid);
            }
        }
    }
    owners
}

/// Turns socket counters into speeds per process.
#[derive(Default)]
pub struct NetTracker {
    prev: HashMap<u32, SocketBytes>,
    prev_time: Option<Instant>,
    pub owners: Owners,
    pub owners_countdown: u32,
    /// Sockets no readable process owned when they were looked for (other
    /// users' processes): their traffic does not ask for another search.
    pub unowned: HashSet<u32>,
}

impl NetTracker {
    /// Forget the last counters, so the next speeds start fresh.
    pub fn pause(&mut self) {
        self.prev.clear();
        self.prev_time = None;
        self.owners_countdown = 0;
    }

    /// What a socket had moved at the last call: nothing when it opened
    /// since. `None` when there was no last call to compare with.
    fn before(&self, inode: u32) -> Option<SocketBytes> {
        self.prev_time?;
        // `bytes_acked` counts the opening SYN as one byte.
        let opened = SocketBytes {
            sent: 1,
            received: 0,
        };
        Some(self.prev.get(&inode).copied().unwrap_or(opened))
    }

    /// The sockets in `now` that moved data since the last call and whose
    /// owner is not known yet.
    pub fn ownerless(&self, now: &HashMap<u32, SocketBytes>) -> HashSet<u32> {
        now.iter()
            .filter(|(inode, bytes)| {
                self.before(**inode)
                    .is_some_and(|b| bytes.sent > b.sent || bytes.received > b.received)
                    && !self.owners.sockets.contains_key(inode)
                    && !self.unowned.contains(inode)
            })
            .map(|(inode, _)| *inode)
            .collect()
    }

    /// Take the `owners` a search for the sockets in `wanted` found.
    pub fn found(&mut self, owners: Owners, wanted: HashSet<u32>) {
        self.owners.sockets.extend(owners.sockets);
        let known = &self.owners.sockets;
        self.unowned
            .extend(wanted.into_iter().filter(|i| !known.contains_key(i)));
    }

    /// Forget the sockets that are closed (not in `now`), and owners that
    /// ended: a child may have their sockets.
    pub fn retain(&mut self, now: &HashMap<u32, SocketBytes>, alive: impl Fn(u32) -> bool) {
        self.owners
            .sockets
            .retain(|inode, pid| now.contains_key(inode) && alive(*pid));
        self.unowned.retain(|inode| now.contains_key(inode));
    }

    /// Bytes per second received and sent, by pid, since the last call.
    pub fn rates(&mut self, now: HashMap<u32, SocketBytes>) -> HashMap<u32, (u64, u64)> {
        let time = Instant::now();
        let secs = self
            .prev_time
            .map(|t| time.duration_since(t).as_secs_f64())
            .filter(|s| *s > 0.0);
        let mut rates: HashMap<u32, (u64, u64)> = HashMap::new();
        if let Some(secs) = secs {
            for (inode, bytes) in &now {
                let (Some(before), Some(pid)) =
                    (self.before(*inode), self.owners.sockets.get(inode))
                else {
                    continue;
                };
                let rate = rates.entry(*pid).or_default();
                rate.0 += (bytes.received.saturating_sub(before.received) as f64 / secs) as u64;
                rate.1 += (bytes.sent.saturating_sub(before.sent) as f64 / secs) as u64;
            }
        }
        self.prev = now;
        self.prev_time = Some(time);
        rates
    }
}

/// The traffic of a network namespace other than the machine's (a
/// container's): all its interfaces but loopback, together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Namespace {
    /// The namespace's inode (`net:[4026532401]`).
    pub id: u64,
    /// Its first process, which its traffic is given to.
    pub pid: u32,
    pub bytes: SocketBytes,
}

/// `net:[4026531840]` → 4026531840.
fn namespace_id(link: &std::path::Path) -> Option<u64> {
    link.to_str()?
        .strip_prefix("net:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

/// The machine's own network namespace: PID 1's, or this process's when
/// PID 1's cannot be read.
fn host_namespace(root: &crate::SysRoot) -> Option<u64> {
    ["1/ns/net", "self/ns/net"]
        .iter()
        .find_map(|p| namespace_id(&std::fs::read_link(root.proc_path(p)).ok()?))
}

/// Every other network namespace that a readable process is in, with its
/// traffic.
pub fn namespaces(root: &crate::SysRoot) -> Vec<Namespace> {
    Namespaces::default().read(root)
}

/// The network namespaces besides the machine's own. Which ones there are is
/// looked up every [`NAMESPACES_EVERY`], their traffic at every read.
#[derive(Debug, Default)]
pub struct Namespaces {
    /// Each with its first process.
    found: Vec<(u64, u32)>,
    found_at: Option<Instant>,
}

impl Namespaces {
    pub fn read(&mut self, root: &crate::SysRoot) -> Vec<Namespace> {
        let fresh = self
            .found_at
            .is_some_and(|at| at.elapsed() < NAMESPACES_EVERY);
        // A process that ended, or its reused pid, stands for no namespace:
        // another one may be left in it.
        if !fresh || !self.found.iter().all(|(id, pid)| is_in(root, *pid, *id)) {
            self.found = find_namespaces(root);
            self.found_at = Some(Instant::now());
        }
        self.found
            .iter()
            .filter_map(|&(id, pid)| {
                let text = std::fs::read_to_string(root.proc_path(&format!("{pid}/net/dev")));
                Some(Namespace {
                    id,
                    pid,
                    bytes: parse_net_dev(&text.ok()?),
                })
            })
            .collect()
    }
}

/// Whether process `pid` is in the network namespace `id`.
fn is_in(root: &crate::SysRoot, pid: u32, id: u64) -> bool {
    std::fs::read_link(root.proc_path(&format!("{pid}/ns/net")))
        .is_ok_and(|link| namespace_id(&link) == Some(id))
}

/// Every network namespace but the machine's that a readable process is in,
/// with the lowest pid in it.
fn find_namespaces(root: &crate::SysRoot) -> Vec<(u64, u32)> {
    let Some(host) = host_namespace(root) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(root.proc_path("")) else {
        return Vec::new();
    };
    let mut first: HashMap<u64, u32> = HashMap::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Some(id) = std::fs::read_link(entry.path().join("ns/net"))
            .ok()
            .and_then(|l| namespace_id(&l))
        else {
            continue;
        };
        if id != host {
            let p = first.entry(id).or_insert(pid);
            *p = (*p).min(pid);
        }
    }
    let mut found: Vec<(u64, u32)> = first.into_iter().collect();
    found.sort_unstable();
    found
}

/// Interfaces that carry what another one carries again: tunnels, and the
/// bridges and cable ends of containers inside the container.
const CARRIED: [&str; 7] = ["wg", "tun", "tap", "br-", "docker", "veth", "virbr"];

/// All interfaces but loopback in `/proc/<pid>/net/dev`, together. A tunnel's
/// bytes also go through the interface below it: such interfaces count only
/// when there is no other (rootless Podman's `tap0`).
pub fn parse_net_dev(text: &str) -> SocketBytes {
    let mut own: Option<SocketBytes> = None;
    let mut carried = SocketBytes::default();
    for line in text.lines().skip(2) {
        let Some((name, fields)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name == "lo" {
            continue;
        }
        let f: Vec<u64> = fields
            .split_ascii_whitespace()
            .filter_map(|v| v.parse().ok())
            .collect();
        if let (Some(rx), Some(tx)) = (f.first(), f.get(8)) {
            let total = if CARRIED.iter().any(|c| name.starts_with(c)) {
                &mut carried
            } else {
                own.get_or_insert_default()
            };
            total.received = total.received.saturating_add(*rx);
            total.sent = total.sent.saturating_add(*tx);
        }
    }
    own.unwrap_or(carried)
}

/// Speeds of the containers' namespaces, given to their first processes.
#[derive(Debug, Default)]
pub struct NamespaceTracker {
    prev: HashMap<u64, SocketBytes>,
    prev_time: Option<Instant>,
}

impl NamespaceTracker {
    pub fn pause(&mut self) {
        self.prev.clear();
        self.prev_time = None;
    }

    /// Add each namespace's speed since the last call to its first
    /// process's in `rates`.
    pub fn add_rates(&mut self, now: &[Namespace], rates: &mut HashMap<u32, (u64, u64)>) {
        let time = Instant::now();
        let secs = self
            .prev_time
            .map(|t| time.duration_since(t).as_secs_f64())
            .filter(|s| *s > 0.0);
        if let Some(secs) = secs {
            for ns in now {
                let Some(before) = self.prev.get(&ns.id) else {
                    continue;
                };
                let rate = rates.entry(ns.pid).or_default();
                rate.0 += (ns.bytes.received.saturating_sub(before.received) as f64 / secs) as u64;
                rate.1 += (ns.bytes.sent.saturating_sub(before.sent) as f64 / secs) as u64;
            }
        }
        self.prev = now.iter().map(|ns| (ns.id, ns.bytes)).collect();
        self.prev_time = Some(time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_containers_traffic_leaves_out_loopback() {
        let text = "Inter-|   Receive  |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets\n    lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n  eth0: 1000 10 0 0 0 0 0 0 300 3 0 0 0 0 0 0\n";
        assert_eq!(
            parse_net_dev(text),
            SocketBytes {
                sent: 300,
                received: 1000
            }
        );
        // A VPN inside the container: its bytes go through eth0 as well.
        let vpn = format!("{text}   wg0: 900 9 0 0 0 0 0 0 200 2 0 0 0 0 0 0\n");
        assert_eq!(parse_net_dev(&vpn), parse_net_dev(text));
        // Rootless Podman: the tap is all there is.
        let tap = text.replace("eth0", "tap0");
        assert_eq!(parse_net_dev(&tap), parse_net_dev(text));
        assert_eq!(
            namespace_id(std::path::Path::new("net:[4026532401]")),
            Some(4026532401)
        );
    }

    fn diag_message(inode: u32, sent: u64, received: u64) -> Vec<u8> {
        let mut info = vec![0u8; 232];
        info[BYTES_ACKED..BYTES_ACKED + 8].copy_from_slice(&sent.to_ne_bytes());
        info[BYTES_RECEIVED..BYTES_RECEIVED + 8].copy_from_slice(&received.to_ne_bytes());
        let mut body = vec![0u8; DIAG_MSG];
        body[DIAG_MSG - 4..].copy_from_slice(&inode.to_ne_bytes());
        // A different attribute first, to check the walk.
        body.extend_from_slice(&8u16.to_ne_bytes());
        body.extend_from_slice(&1u16.to_ne_bytes());
        body.extend_from_slice(&[0; 4]);
        body.extend_from_slice(&((4 + info.len()) as u16).to_ne_bytes());
        body.extend_from_slice(&INET_DIAG_INFO.to_ne_bytes());
        body.extend_from_slice(&info);
        let mut msg = Vec::new();
        msg.extend_from_slice(&((NLMSG_HDR + body.len()) as u32).to_ne_bytes());
        msg.extend_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
        msg.extend_from_slice(&[0; 10]);
        msg.extend_from_slice(&body);
        msg
    }

    #[test]
    fn dump_messages_give_socket_counters() {
        let mut buf = diag_message(42, 1000, 5000);
        buf.extend(diag_message(43, 1, 2));
        let mut out = HashMap::new();
        assert!(!parse_dump(&buf, &mut out).unwrap());
        assert_eq!(
            out[&42],
            SocketBytes {
                sent: 1000,
                received: 5000
            }
        );
        assert_eq!(out[&43].received, 2);

        let mut done = vec![0u8; NLMSG_HDR];
        done[..4].copy_from_slice(&(NLMSG_HDR as u32).to_ne_bytes());
        done[4..6].copy_from_slice(&NLMSG_DONE.to_ne_bytes());
        assert!(parse_dump(&done, &mut out).unwrap());
    }

    #[test]
    fn a_refused_dump_is_an_error_not_an_empty_list() {
        // NLMSG_ERROR with -ENOENT: a kernel without tcp_diag.
        let mut msg = vec![0u8; NLMSG_HDR + 20];
        let len = msg.len() as u32;
        msg[..4].copy_from_slice(&len.to_ne_bytes());
        msg[4..6].copy_from_slice(&NLMSG_ERROR.to_ne_bytes());
        msg[NLMSG_HDR..NLMSG_HDR + 4].copy_from_slice(&(-libc::ENOENT).to_ne_bytes());
        let err = parse_dump(&msg, &mut HashMap::new()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        // Code 0 only acknowledges.
        msg[NLMSG_HDR..NLMSG_HDR + 4].copy_from_slice(&0i32.to_ne_bytes());
        assert!(parse_dump(&msg, &mut HashMap::new()).unwrap());
    }

    #[test]
    fn a_connection_opened_since_the_last_dump_counts() {
        let bytes = |sent, received| SocketBytes { sent, received };
        let mut tracker = NetTracker::default();
        // The very first dump has nothing to compare with.
        assert!(tracker
            .ownerless(&HashMap::from([(7, bytes(500, 500))]))
            .is_empty());
        tracker.rates(HashMap::new());
        // Opened, nothing sent but the SYN: no need to look for its owner.
        assert!(tracker
            .ownerless(&HashMap::from([(9, bytes(1, 0))]))
            .is_empty());
        assert_eq!(
            tracker.ownerless(&HashMap::from([(9, bytes(1, 700))])),
            HashSet::from([9])
        );
        tracker.owners.sockets.insert(9, 3);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let rates = tracker.rates(HashMap::from([(9, bytes(1, 700))]));
        assert!(rates[&3].0 > 0);
    }

    #[test]
    fn fd_listing_maps_sockets_to_processes() {
        let owners = parse_fd_listing([
            "D /proc/12/fd:",
            "F 100]",
            "F 101]",
            "D /proc/34/fd:",
            "F 200]",
        ]);
        assert_eq!(owners.sockets[&100], 12);
        assert_eq!(owners.sockets[&101], 12);
        assert_eq!(owners.sockets[&200], 34);
    }

    #[test]
    fn owners_are_searched_only_for_new_traffic() {
        let bytes = |sent, received| SocketBytes { sent, received };
        let mut tracker = NetTracker::default();
        tracker.rates(HashMap::from([(7, bytes(0, 0)), (8, bytes(0, 0))]));
        // Nothing moved: no search.
        let quiet = HashMap::from([(7, bytes(0, 0)), (8, bytes(0, 0))]);
        assert!(tracker.ownerless(&quiet).is_empty());
        // Both moved data and their owners are unknown.
        let busy = HashMap::from([(7, bytes(10, 0)), (8, bytes(0, 5))]);
        let wanted = tracker.ownerless(&busy);
        assert_eq!(wanted, HashSet::from([7, 8]));
        // The search found 7's owner; 8 belongs to another user: no more
        // searches.
        let mut owners = Owners::default();
        owners.sockets.insert(7, 1);
        tracker.found(owners, wanted);
        tracker.retain(&busy, |_| true);
        assert!(tracker.ownerless(&busy).is_empty());
        // The owner ended, and left its socket to a child.
        tracker.retain(&busy, |pid| pid != 1);
        assert_eq!(tracker.ownerless(&busy), HashSet::from([7]));
        // Closed sockets are forgotten.
        tracker.retain(&HashMap::new(), |_| true);
        assert!(tracker.unowned.is_empty());
    }

    #[test]
    fn rates_follow_the_counters() {
        let mut tracker = NetTracker::default();
        tracker.owners.sockets.insert(7, 1);
        let bytes = |sent, received| SocketBytes { sent, received };
        assert!(tracker.rates(HashMap::from([(7, bytes(0, 0))])).is_empty());
        std::thread::sleep(std::time::Duration::from_millis(50));
        let rates = tracker.rates(HashMap::from([(7, bytes(1000, 2000))]));
        let (rx, tx) = rates[&1];
        assert!(rx > tx && tx > 0);
    }

    #[test]
    fn the_kernel_counts_a_local_connection() {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        client.write_all(&[7; 5000]).unwrap();
        let mut buf = [0; 5000];
        server.read_exact(&mut buf).unwrap();
        let link = std::fs::read_link(format!("/proc/self/fd/{}", client.as_raw_fd())).unwrap();
        let inode: u32 = link
            .to_str()
            .and_then(|t| t.strip_prefix("socket:["))
            .and_then(|t| t.strip_suffix(']'))
            .and_then(|t| t.parse().ok())
            .unwrap();
        let sockets = match tcp_sockets() {
            Ok(s) => s,
            // Some build sandboxes have no sock_diag.
            Err(e) => {
                assert!(
                    std::env::var_os("TUXVITALS_NO_SKIPS").is_none(),
                    "no sock_diag: {e}"
                );
                return eprintln!("no sock_diag: {e}");
            }
        };
        // bytes_acked counts the SYN as one byte; speeds use differences.
        assert!((5000..=5001).contains(&sockets[&inode].sent));

        let connections = tcp_connections().unwrap();
        let c = &connections[&inode];
        assert_eq!(c.remote, listener.local_addr().unwrap());
        assert_eq!(c.local, client.local_addr().unwrap());
        assert_eq!(c.state, TcpState::Established);
    }
}
