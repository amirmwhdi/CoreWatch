//! The system service that reads what only root may read.
//!
//! Without root, TuxVitals sees only the user's own processes' open files:
//! other users' GPU use, disk reads and writes and network speeds stay
//! unknown, and so does the processor's energy counter (RAPL), which gives
//! the power of the processor and of an Intel integrated GPU. The service
//! `tuxvitals-daemon` runs under systemd as a user of its own, with the two
//! capabilities it reads with: the user turns it on once from Preferences (one administrator password, asked by
//! polkit), and from then on TuxVitals reads these through it.
//!
//! The service only reads, and only what a fixed set of requests names:
//! no request takes a path. It answers only root and members of an
//! administrator group (`wheel`, `sudo`, `admin`), checked from the
//! socket's peer credentials ([`access`]).
//!
//! The protocol is lines of text on a unix socket ([`SOCKET`]). On connect
//! the service greets with `V <version>`, or `X denied` and closes. Each
//! request is one line; its answer is lines ending with one `E`:
//!
//! | request | answer |
//! |---|---|
//! | `g <pid>…` | `D <pid> <fd> <node>`: GPU descriptors (`/dev/dri/<node>`) |
//! | `i <pid>:<fd>…` | `I <pid> <fd>`, then the fdinfo lines, each as `L <line>`; only for GPU descriptors |
//! | `f <inode>…` | `O <inode> <pid>`: the owners of these sockets, and of others met on the way; without any, of every socket |
//! | `o <pid>…` | `B <pid> <read> <written>`: bytes each process read from and wrote to storage |
//! | `p <pid>` | `X <exe>`, `I <read> <written>`, `M <pss bytes>`, `S <inode>`… for one process; `N` if it is gone |
//! | `r` | `A <age µs>`, then `R <zone> <energy µJ> <range µJ> <name>`: RAPL zones, read that long ago (see [`server::RAPL_EVERY`]) |
//! | `n` | `N <namespace> <pid> <received> <sent>`: containers' network traffic |
//! | `d` | the installed memory modules, without serial numbers (see `memory::dmi`) |

mod access;
pub mod rapl;
pub mod server;

pub use access::allowed;

use crate::process::net::Owners;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Where the service listens.
pub const SOCKET: &str = "/run/tuxvitals/daemon.sock";

/// The systemd unit that runs it.
pub const UNIT: &str = "tuxvitals-daemon.service";

/// The protocol version in the greeting. A client refuses a service that
/// speaks another one (an old service still running after an upgrade).
pub const VERSION: u32 = 1;

/// How long one answer may take before the client gives up on the service.
/// The collectors ask from the sampler's thread: a stuck service must not
/// hold every page for long. A full answer takes a few milliseconds.
const TIMEOUT: Duration = Duration::from_secs(1);

/// How long a whole answer may take, however steadily its lines come.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the client waits before it tries to connect again.
const RETRY: Duration = Duration::from_secs(5);

/// Where systemd looks for unit files, the administrator's first.
const UNIT_DIRS: &[&str] = &[
    "/etc/systemd/system",
    "/run/systemd/system",
    "/usr/local/lib/systemd/system",
    "/usr/lib/systemd/system",
    "/lib/systemd/system",
];

/// Whether the service can be used, as the Preferences row shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// TuxVitals itself runs as root: it reads everything already.
    Root,
    /// Inside Flatpak: the sandbox cannot reach a system service.
    Sandboxed,
    /// Running, and it answers this user.
    Running,
    /// Running, but this user is not an administrator.
    Denied,
    /// Running, but an older or newer version than this TuxVitals (after
    /// an upgrade, until it is restarted).
    Outdated,
    /// Installed, not running.
    Stopped,
    /// This system does not run systemd (Void, Alpine, Devuan, Gentoo with
    /// OpenRC): the service cannot be turned on from TuxVitals.
    NoSystemd,
    /// Not installed (an AppImage, a build from source without it).
    NotInstalled,
}

/// Find out whether the service can be used, now. Quick: one connect.
pub fn availability() -> Availability {
    if crate::process::current_uid() == 0 {
        return Availability::Root;
    }
    if crate::in_flatpak() {
        return Availability::Sandboxed;
    }
    match Connection::open(Path::new(SOCKET)) {
        Ok(_) => Availability::Running,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Availability::Denied,
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Availability::Outdated,
        Err(_) if !Path::new("/run/systemd/system").exists() => Availability::NoSystemd,
        Err(_) if installed() => Availability::Stopped,
        Err(_) => Availability::NotInstalled,
    }
}

/// Whether systemd has the unit file.
pub fn installed() -> bool {
    UNIT_DIRS
        .iter()
        .any(|dir| Path::new(dir).join(UNIT).exists())
}

/// One open connection.
struct Connection {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Connection {
    /// Connect and read the greeting. [`io::ErrorKind::PermissionDenied`]
    /// when the service refuses this user.
    fn open(path: &Path) -> io::Result<Self> {
        Self::from_stream(UnixStream::connect(path)?)
    }

    fn from_stream(stream: UnixStream) -> io::Result<Self> {
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let mut conn = Self {
            writer: stream.try_clone()?,
            reader: BufReader::with_capacity(64 * 1024, stream),
        };
        let mut greeting = String::new();
        conn.reader.read_line(&mut greeting)?;
        match greeting.trim_end().split_once(' ') {
            Some(("V", v)) if v.parse() == Ok(VERSION) => Ok(conn),
            Some(("V", v)) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the service speaks version {v}, not {VERSION}: restart it"),
            )),
            Some(("X", "denied")) => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            _ => Err(io::Error::other("the service sent no greeting")),
        }
    }

    /// Send one request and collect its lines up to the closing `E`.
    fn request(&mut self, line: &str) -> io::Result<Vec<String>> {
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        let mut lines = Vec::new();
        let mut buf = String::new();
        let started = Instant::now();
        loop {
            buf.clear();
            if started.elapsed() > ANSWER_TIMEOUT {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            if self.reader.read_line(&mut buf)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the service closed the connection",
                ));
            }
            let text = buf.strip_suffix('\n').unwrap_or(&buf);
            if text == "E" {
                return Ok(lines);
            }
            lines.push(text.to_owned());
        }
    }
}

/// What the service tells about one process, for its details window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessExtras {
    pub executable: Option<String>,
    pub io: Option<(u64, u64)>,
    pub sockets: Vec<u32>,
    /// Proportional memory (PSS), in bytes.
    pub pss: Option<u64>,
}

/// A connection to the service, opened when first needed and opened again
/// after it breaks (the service restarted, or was turned on later). While
/// the service is away, a connect is tried at most every few seconds.
pub struct Helper {
    path: PathBuf,
    conn: Option<Connection>,
    next_try: Option<Instant>,
}

impl Default for Helper {
    fn default() -> Self {
        Self::new()
    }
}

impl Helper {
    pub fn new() -> Self {
        Self::at(SOCKET)
    }

    /// A service listening somewhere else; for tests.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            conn: None,
            next_try: None,
        }
    }

    /// Already connected to `stream` (one end of a socket pair); for tests.
    pub fn with_stream(stream: UnixStream) -> io::Result<Self> {
        Ok(Self {
            path: PathBuf::new(),
            conn: Some(Connection::from_stream(stream)?),
            next_try: None,
        })
    }

    /// Whether the service answers; connects if it is time to try.
    pub fn connected(&mut self) -> bool {
        self.connect();
        self.conn.is_some()
    }

    fn connect(&mut self) {
        if self.conn.is_some() || self.next_try.is_some_and(|t| Instant::now() < t) {
            return;
        }
        match Connection::open(&self.path) {
            Ok(conn) => {
                tracing::info!("connected to the system service");
                self.conn = Some(conn);
                self.next_try = None;
            }
            Err(e) => {
                if self.next_try.is_none() && e.kind() != io::ErrorKind::NotFound {
                    tracing::debug!("system service: {e}");
                }
                self.next_try = Some(Instant::now() + RETRY);
            }
        }
    }

    /// One request; `None` when the service is away or the request failed
    /// (the connection is then dropped, and opened again later).
    fn request(&mut self, line: &str) -> Option<Vec<String>> {
        // An old connection may have been closed by the service (it
        // restarted, or the connection sat unused for long): one more try
        // on a fresh one.
        let had_connection = self.conn.is_some();
        for attempt in 0..2 {
            self.connect();
            let conn = self.conn.as_mut()?;
            match conn.request(line) {
                Ok(lines) => return Some(lines),
                Err(e) => {
                    tracing::debug!("system service: {e}");
                    self.conn = None;
                    if attempt == 1 || !had_connection {
                        self.next_try = Some(Instant::now() + RETRY);
                        return None;
                    }
                }
            }
        }
        None
    }

    /// GPU descriptors of `pids`, with the device node each points to.
    pub fn gpu_fds(&mut self, pids: &[u32]) -> Option<HashMap<u32, Vec<(u32, String)>>> {
        let mut found: HashMap<u32, Vec<(u32, String)>> = HashMap::new();
        for chunk in pids.chunks(server::MAX_ITEMS) {
            let line = request_line('g', chunk.iter().map(u32::to_string));
            for answer in self.request(&line)? {
                let mut words = answer.split(' ');
                if let (Some("D"), Some(pid), Some(fd), Some(node)) =
                    (words.next(), words.next(), words.next(), words.next())
                {
                    if let (Ok(pid), Ok(fd)) = (pid.parse(), fd.parse()) {
                        found.entry(pid).or_default().push((fd, node.to_owned()));
                    }
                }
            }
        }
        Some(found)
    }

    /// The fdinfo text of each GPU descriptor in `wanted`.
    pub fn fdinfo(&mut self, wanted: &[(u32, u32)]) -> Option<HashMap<(u32, u32), String>> {
        let mut texts: HashMap<(u32, u32), String> = HashMap::new();
        for chunk in wanted.chunks(server::MAX_ITEMS) {
            let line = request_line('i', chunk.iter().map(|(p, f)| format!("{p}:{f}")));
            let mut current = None;
            for answer in self.request(&line)? {
                if let Some(rest) = answer.strip_prefix("I ") {
                    current = rest.split_once(' ').and_then(|(p, f)| {
                        let key = (p.parse().ok()?, f.parse().ok()?);
                        texts.insert(key, String::new());
                        Some(key)
                    });
                } else if let (Some(text), Some(key)) = (answer.strip_prefix("L "), current) {
                    if let Some(all) = texts.get_mut(&key) {
                        all.push_str(text);
                        all.push('\n');
                    }
                }
            }
        }
        Some(texts)
    }

    /// Bytes each of `pids` read from and wrote to storage.
    pub fn disk_io(&mut self, pids: &[u32]) -> Option<HashMap<u32, (u64, u64)>> {
        let mut found = HashMap::new();
        for chunk in pids.chunks(server::MAX_ITEMS) {
            let line = request_line('o', chunk.iter().map(u32::to_string));
            for answer in self.request(&line)? {
                let mut words = answer.split(' ');
                if let (Some("B"), Some(pid), Some(r), Some(w)) =
                    (words.next(), words.next(), words.next(), words.next())
                {
                    if let (Ok(pid), Ok(r), Ok(w)) = (pid.parse(), r.parse(), w.parse()) {
                        found.insert(pid, (r, w));
                    }
                }
            }
        }
        Some(found)
    }

    /// The owners of the sockets in `wanted` (by inode), and of others met
    /// on the way; of every socket of every process when `wanted` is empty,
    /// or longer than one request.
    pub fn socket_owners(&mut self, wanted: &[u32]) -> Option<Owners> {
        let mut owners = Owners::default();
        let line = if wanted.is_empty() || wanted.len() > server::MAX_ITEMS {
            String::from("f")
        } else {
            request_line('f', wanted.iter().map(u32::to_string))
        };
        for answer in self.request(&line)? {
            let mut words = answer.split(' ');
            if let (Some("O"), Some(inode), Some(pid)) = (words.next(), words.next(), words.next())
            {
                if let (Ok(inode), Ok(pid)) = (inode.parse(), pid.parse()) {
                    owners.sockets.entry(inode).or_insert(pid);
                }
            }
        }
        Some(owners)
    }

    /// What only root can read about one process; `Some(None)` when it is
    /// gone.
    pub fn process(&mut self, pid: u32) -> Option<Option<ProcessExtras>> {
        let mut extras = ProcessExtras::default();
        for answer in self.request(&format!("p {pid}"))? {
            if answer == "N" {
                return Some(None);
            } else if let Some(exe) = answer.strip_prefix("X ") {
                extras.executable = Some(exe.to_owned());
            } else if let Some(io) = answer.strip_prefix("I ") {
                extras.io = io
                    .split_once(' ')
                    .and_then(|(r, w)| Some((r.parse().ok()?, w.parse().ok()?)));
            } else if let Some(pss) = answer.strip_prefix("M ") {
                extras.pss = pss.parse().ok();
            } else if let Some(inode) = answer.strip_prefix("S ") {
                extras.sockets.extend(inode.parse::<u32>().ok());
            }
        }
        Some(Some(extras))
    }

    /// The network namespaces other than the machine's (containers), with
    /// their traffic.
    pub fn namespaces(&mut self) -> Option<Vec<crate::process::net::Namespace>> {
        let mut out = Vec::new();
        for answer in self.request("n")? {
            let w: Vec<&str> = answer.split(' ').collect();
            if let ["N", id, pid, rx, tx] = w.as_slice() {
                if let (Ok(id), Ok(pid), Ok(received), Ok(sent)) =
                    (id.parse(), pid.parse(), rx.parse(), tx.parse())
                {
                    out.push(crate::process::net::Namespace {
                        id,
                        pid,
                        bytes: crate::process::net::SocketBytes { sent, received },
                    });
                }
            }
        }
        Some(out)
    }

    /// The memory modules, from the firmware's tables.
    pub fn memory_modules(&mut self) -> Option<crate::memory::MemoryHardware> {
        let lines = self.request("d")?;
        crate::memory::MemoryHardware::from_lines(lines.iter().map(String::as_str))
    }

    /// The RAPL energy counters, and how long ago the service read them.
    pub fn rapl(&mut self) -> Option<rapl::Reading> {
        let lines = self.request("r")?;
        let age = lines
            .iter()
            .find_map(|l| l.strip_prefix("A ")?.parse().ok())
            .map_or(Duration::ZERO, Duration::from_micros);
        Some(rapl::Reading {
            zones: lines
                .iter()
                .filter_map(|l| rapl::Zone::parse_line(l))
                .collect(),
            age,
        })
    }
}

/// `<cmd> <item> <item>…`
fn request_line(cmd: char, items: impl Iterator<Item = String>) -> String {
    let mut line = String::from(cmd);
    for item in items {
        line.push(' ');
        line.push_str(&item);
    }
    line
}
