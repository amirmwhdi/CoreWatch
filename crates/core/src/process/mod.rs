//! Processes module: every running process with its CPU share and memory.
//!
//! Scanning `/proc` costs a few hundred file reads, so the collector scans
//! every tick only while someone looks at the list (what the pages set in
//! [`Watched`]), and every [`IDLE_EVERY`] ticks otherwise, which keeps the
//! process count in the sidebar current. Network, storage and graphics use
//! per process cost more, and are read only while a page shows them.

pub mod cgroup;
mod details;
pub mod gpu;
pub mod net;
mod parse;
mod source;
mod users;
mod watched;

pub use details::{details, Details};
pub(crate) use details::{parse_io, parse_pss};
use parse::RawProcess;
pub use parse::{parse_passwd, parse_proc_stat, parse_statm, ProcStat};
pub use source::{current_uid, send_signal, set_priority, ProcessSignal, ProcessSource};
pub(crate) use source::{gpu_fds, pids, socket_owners};
pub use watched::{Parts, Watched};

use crate::cpu::{parse_stat, CpuTimes};
use crate::helper::Helper;
use crate::{CollectError, Collector, Snapshot, SysRoot};
use net::{NamespaceTracker, Namespaces, NetTracker};
use source::Reader;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use users::UserNames;

/// Ticks between two scans while the process list is not shown.
pub const IDLE_EVERY: u32 = 10;

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessInfo {
    pub pid: u32,
    /// The program's name: the kernel's 15-byte name, completed from the
    /// command line when the kernel cut it short.
    pub name: Arc<str>,
    /// User name, or the uid as text when it has no name.
    pub user: Arc<str>,
    pub uid: Option<u32>,
    /// Share of the whole machine's CPU time since the previous scan,
    /// 0.0..=1.0; 0.0 on the first scan after the process appeared.
    pub cpu: f32,
    /// Private resident memory in bytes.
    pub memory: u64,
    pub threads: u32,
    pub state: char,
    /// Start time after boot, in clock ticks. With the pid it names one
    /// process even after the pid is reused; [`send_signal`] checks it.
    pub start_ticks: u64,
    /// Bytes per second received and sent over TCP while a page shows them;
    /// `None` when unknown (another user's process, or not shown).
    pub download: Option<u64>,
    pub upload: Option<u64>,
    /// Bytes per second read from and written to storage while a page shows
    /// them; `None` when unknown (another user's process without the
    /// system service, Flatpak, not shown, the first scan).
    pub disk_read: Option<u64>,
    pub disk_write: Option<u64>,
    /// The app (its ID, the name of its `.desktop` file) or service it
    /// belongs to; `None` outside any (kernel threads, containers without
    /// systemd). See [`cgroup::group`].
    pub group: Option<Arc<str>>,
    /// A kernel thread: kthreadd (pid 2) or one of its children.
    pub kernel_thread: bool,
    /// How busy the process keeps the graphics cards (the busiest engine of
    /// the busiest card), 0.0..=1.0, from DRM fdinfo while a page shows
    /// it; `None` when unknown (see [`ProcessSample::gpu_access`]).
    pub gpu: Option<f32>,
    /// What it does on each card it uses: engines and memory, from DRM
    /// fdinfo. NVIDIA's proprietary driver reports this through NVML
    /// instead (`GpuSample::processes`).
    pub gpu_cards: Vec<gpu::CardUsage>,
}

/// Whose GPU usage the process list knows, or would if it were shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GpuAccess {
    /// Not read: the list is not shown.
    #[default]
    Paused,
    /// Every process's: TuxVitals runs as root, or reads through the
    /// system service (`helper`).
    All,
    /// Only the user's own processes': other users' need root.
    Own,
    /// No process's: inside Flatpak the processes' files are out of reach.
    None,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcessSample {
    /// Every process, in no particular order; the page sorts.
    pub processes: Arc<[ProcessInfo]>,
    /// Counts up with every scan, so the page can skip unchanged samples.
    pub generation: u64,
    pub gpu_access: GpuAccess,
}

/// Scans between two looks at which app a process belongs to. A desktop moves
/// an app into its own unit a moment after starting it, and a process can be
/// moved later too.
const GROUP_EVERY: u32 = 30;

/// Scans a new process's group is read at every time: the time in which
/// desktops move an app into its unit.
const GROUP_SETTLES: u32 = 5;

/// What is kept per process between scans.
struct Known {
    start_ticks: u64,
    cpu_ticks: u64,
    /// The kernel's name at the last scan. `exec` (a launcher script that
    /// becomes the program) and a process that renames itself change it,
    /// while pid and start time stay the same.
    comm: String,
    /// Scans since the process was first seen.
    scans: u32,
    name: Arc<str>,
    group: Option<Arc<str>>,
}

/// A process whose private files (open files, `io`) can be read.
#[derive(Clone, Copy)]
struct Readable {
    start_ticks: u64,
    cpu_ticks: u64,
    /// By this process itself; otherwise through the service.
    direct: bool,
    /// A kernel thread, which has no files open.
    kernel: bool,
}

pub struct ProcessCollector {
    reader: Reader,
    watched: &'static Watched,
    users: UserNames,
    known: HashMap<u32, Known>,
    prev_cpu: Option<CpuTimes>,
    page_bytes: u64,
    last: ProcessSample,
    idle_countdown: u32,
    net: NetTracker,
    namespaces: Namespaces,
    namespace_rates: NamespaceTracker,
    gpu: gpu::GpuTracker,
    /// Card id by DRM node (`renderD128`), from the last search.
    gpu_nodes: HashMap<String, String>,
    my_uid: u32,
    /// The system service, for other users' processes; `None` where it
    /// cannot be used (Flatpak, root, a test tree).
    helper: Option<Helper>,
    /// Whether the last scan read through the service.
    served: bool,
    /// Each process's storage counters at the last scan, by (pid, start).
    io_prev: HashMap<(u32, u64), (u64, u64)>,
    io_at: Option<std::time::Instant>,
}

impl ProcessCollector {
    /// Scans once, so the first sample already holds the list. `watched` tells
    /// the collector what of the processes is on screen.
    pub fn new(
        root: &SysRoot,
        source: ProcessSource,
        watched: &'static Watched,
    ) -> Result<Self, CollectError> {
        let mut reader = Reader::new(source);
        let users = UserNames::new(&reader.passwd(), root, source);
        let mut collector = Self {
            reader,
            watched,
            users,
            known: HashMap::new(),
            prev_cpu: None,
            page_bytes: u64::try_from(rustix::param::page_size()).unwrap_or(4096),
            last: ProcessSample::default(),
            idle_countdown: 0,
            net: NetTracker::default(),
            namespaces: Namespaces::default(),
            namespace_rates: NamespaceTracker::default(),
            gpu: gpu::GpuTracker::default(),
            gpu_nodes: HashMap::new(),
            my_uid: current_uid(),
            helper: None,
            served: false,
            io_prev: HashMap::new(),
            io_at: None,
        };
        if source == ProcessSource::Direct && root.is_host() && collector.my_uid != 0 {
            collector.helper = Some(Helper::new());
        }
        collector.scan(root)?;
        Ok(collector)
    }

    /// Read other users' processes through `helper`, connected to a
    /// service; for tests. Scans again, so the next sample uses it.
    pub fn with_helper(mut self, root: &SysRoot, helper: Helper) -> Result<Self, CollectError> {
        self.helper = Some(helper);
        self.scan(root)?;
        Ok(self)
    }

    /// Storage speeds by pid, for the processes in `own`: their `io` files,
    /// other users' through the service. `None` while nobody looks at them,
    /// and inside Flatpak (the host's files are not read for this).
    fn disk_rates(
        &mut self,
        root: &SysRoot,
        own: &HashMap<u32, Readable>,
        wanted: bool,
    ) -> Option<HashMap<u32, (u64, u64)>> {
        if !wanted || !self.reader.reads_gpu() {
            // Shown again later, the speeds start fresh instead of as the
            // average over all the time they were hidden.
            self.io_prev.clear();
            self.io_at = None;
            return None;
        }
        let mut now: HashMap<u32, (u64, u64)> = HashMap::new();
        let mut others = Vec::new();
        for (&pid, process) in own {
            if process.direct {
                if let Some(io) = root
                    .read_proc(&format!("{pid}/io"))
                    .ok()
                    .and_then(|t| parse_io(&t))
                {
                    now.insert(pid, io);
                }
            } else {
                others.push(pid);
            }
        }
        if let (Some(helper), false) = (self.helper.as_mut(), others.is_empty()) {
            now.extend(helper.disk_io(&others).unwrap_or_default());
        }
        let at = std::time::Instant::now();
        let secs = self
            .io_at
            .replace(at)
            .map(|then| at.duration_since(then).as_secs_f64())
            .filter(|s| *s > 0.0);
        let mut rates = HashMap::new();
        let mut prev = HashMap::with_capacity(now.len());
        for (pid, io) in now {
            let Some(start) = own.get(&pid).map(|p| p.start_ticks) else {
                continue;
            };
            if let (Some(secs), Some(before)) = (secs, self.io_prev.get(&(pid, start))) {
                let rate = |a: u64, b: u64| (a.saturating_sub(b) as f64 / secs) as u64;
                rates.insert(pid, (rate(io.0, before.0), rate(io.1, before.1)));
            }
            prev.insert((pid, start), io);
        }
        self.io_prev = prev;
        Some(rates)
    }

    /// The app or service `stat` belongs to; see [`ProcessInfo::group`].
    fn group_of(
        &self,
        root: &SysRoot,
        stat: &ProcStat,
        cgroup: Option<String>,
        name: &Arc<str>,
    ) -> Option<Arc<str>> {
        let group = cgroup
            .or_else(|| self.reader.cgroup(root, stat.pid))
            .and_then(|text| cgroup::group(&text));
        match group {
            // Desktops that start apps without a scope of their own (XFCE,
            // i3, many Wayland compositors) leave them in the login
            // session's scope, and a terminal has a scope per tab: group
            // those by program name instead of as one "session".
            Some(g) if cgroup::is_shared(&g) && !is_kernel(stat) => Some(Arc::clone(name)),
            g => g.map(Arc::from),
        }
    }

    /// TCP speeds by pid; `None` while nobody looks at them, or when the
    /// kernel gives no socket counters.
    fn net_rates(
        &mut self,
        root: &SysRoot,
        own: &HashMap<u32, Readable>,
        wanted: bool,
    ) -> Option<HashMap<u32, (u64, u64)>> {
        if !wanted {
            self.net.pause();
            self.namespace_rates.pause();
            return None;
        }
        let sockets = match net::tcp_sockets() {
            Ok(sockets) => sockets,
            Err(e) => {
                tracing::debug!("socket counters: {e}");
                return None;
            }
        };
        // `known` still has the last scan's processes: one that ended since
        // keeps its sockets for one scan more.
        let known = &self.known;
        self.net.retain(&sockets, |pid| known.contains_key(&pid));
        if self.net.owners_countdown == 0 {
            let wanted = self.net.ownerless(&sockets);
            if !wanted.is_empty() {
                self.find_owners(root, own, wanted);
                self.net.owners_countdown = net::OWNERS_EVERY;
            }
        }
        self.net.owners_countdown = self.net.owners_countdown.saturating_sub(1);
        let mut rates = self.net.rates(sockets);
        // Containers' traffic, which the dump above does not see. Other
        // users' containers (Docker's) through the service. Not from inside
        // Flatpak, which cannot see the host's processes' namespaces.
        if self.reader.reads_gpu() {
            let namespaces = match self.helper.as_mut().filter(|_| self.served) {
                Some(helper) => helper.namespaces().unwrap_or_default(),
                None => self.namespaces.read(root),
            };
            self.namespace_rates.add_rates(&namespaces, &mut rates);
        }
        Some(rates)
    }

    /// Look for the owners of the sockets in `wanted`: first in the
    /// processes that have others already (a browser opens connections all
    /// the time), then in the newest ones, and in other users' last.
    fn find_owners(&mut self, root: &SysRoot, own: &HashMap<u32, Readable>, wanted: HashSet<u32>) {
        let before: HashSet<u32> = self.net.owners.sockets.values().copied().collect();
        let mut mine: Vec<(u32, u64)> = own
            .iter()
            .filter(|(_, p)| p.direct && !p.kernel)
            .map(|(pid, p)| (*pid, p.start_ticks))
            .collect();
        mine.sort_unstable_by_key(|&(pid, start)| (!before.contains(&pid), Reverse((start, pid))));
        let mine: Vec<u32> = mine.into_iter().map(|(pid, _)| pid).collect();
        let mut owners = self.reader.socket_owners(root, &mine, &wanted);
        if let Some(helper) = self.helper.as_mut().filter(|_| self.served) {
            let left: Vec<u32> = wanted
                .iter()
                .filter(|inode| !owners.sockets.contains_key(inode))
                .copied()
                .collect();
            if !left.is_empty() {
                for (inode, pid) in helper.socket_owners(&left).unwrap_or_default().sockets {
                    owners.sockets.entry(inode).or_insert(pid);
                }
            }
        }
        self.net.found(owners, wanted);
    }

    /// Look for the processes that have a graphics card open, among those
    /// that ran since they were last searched.
    fn find_gpu_files(&mut self, root: &SysRoot, own: &HashMap<u32, Readable>) {
        let (mut mine, mut others) = (Vec::new(), Vec::new());
        for (&pid, p) in own.iter().filter(|(_, p)| !p.kernel) {
            if self.gpu.is_due(pid, p.start_ticks, p.cpu_ticks) {
                self.gpu.fds.remove(&pid);
                if p.direct {
                    mine.push(pid);
                } else {
                    others.push(pid);
                }
            }
        }
        let mut found = self.reader.gpu_fds(root, &mine);
        if let (Some(helper), false) = (self.helper.as_mut(), others.is_empty()) {
            match helper.gpu_fds(&others) {
                Some(theirs) => found.extend(theirs),
                // No answer: search them all again when there is one.
                None => self.gpu.search_all(),
            }
        }
        // Which card each device node belongs to, for drivers that do not
        // name the card (off PCI).
        if !found.is_empty() {
            self.gpu_nodes = crate::gpu::discover::node_ids(root);
        }
        self.gpu.fds.extend(found);
        self.gpu.find_countdown = gpu::FIND_EVERY;
    }

    /// What each process does on each card, by pid; `None` while nobody
    /// looks at it, or when it cannot be read.
    fn gpu_usage(
        &mut self,
        root: &SysRoot,
        own: &HashMap<u32, Readable>,
        wanted: bool,
    ) -> Option<HashMap<u32, Vec<gpu::CardUsage>>> {
        if !wanted || !self.reader.reads_gpu() {
            self.gpu.pause();
            return None;
        }
        if self.gpu.find_countdown == 0 {
            self.find_gpu_files(root, own);
        }
        self.gpu.find_countdown -= 1;
        let now = crate::stamp::Stamp::now();
        let mut usage = HashMap::new();
        let holders: Vec<(u32, Vec<(u32, String)>)> =
            self.gpu.fds.iter().map(|(p, f)| (*p, f.clone())).collect();
        // Other users' fdinfo files, all in one request.
        let wanted: Vec<(u32, u32)> = holders
            .iter()
            .filter(|(pid, _)| own.get(pid).is_some_and(|p| !p.direct))
            .flat_map(|(pid, fds)| fds.iter().map(|(fd, _)| (*pid, *fd)))
            .collect();
        let mut fetched = match (self.helper.as_mut(), wanted.is_empty()) {
            (Some(helper), false) => helper.fdinfo(&wanted).unwrap_or_default(),
            _ => HashMap::new(),
        };
        for (pid, fds) in holders {
            let Some(process) = own.get(&pid) else {
                continue;
            };
            let mut clients: Vec<gpu::ClientCounters> = Vec::new();
            for (fd, node) in fds {
                let text = if process.direct {
                    self.reader.fdinfo(root, pid, fd)
                } else {
                    fetched.remove(&(pid, fd))
                };
                let Some(mut client) = text.and_then(|text| gpu::parse_fdinfo(&text)) else {
                    continue;
                };
                if client.card.is_none() {
                    client.card = self.gpu_nodes.get(&node).cloned();
                }
                // One client open through several descriptors counts once.
                let seen = clients.iter().any(|c| {
                    c.client.is_some() && c.client == client.client && c.card == client.card
                });
                if !seen {
                    clients.push(client);
                }
            }
            let cards = self.gpu.usage(pid, process.start_ticks, clients, now);
            if !cards.is_empty() {
                usage.insert(pid, cards);
            }
        }
        self.gpu
            .retain(|pid, start| own.get(&pid).is_some_and(|p| p.start_ticks == start));
        Some(usage)
    }

    fn scan(&mut self, root: &SysRoot) -> Result<(), CollectError> {
        let scan = self.reader.scan(root)?;
        // Only while the list is shown: the service is asked for nothing
        // else, and a scan in the background does not connect.
        let parts = self.watched.get();
        let shown = parts.has(Parts::LIST);
        let served = shown && self.helper.as_mut().is_some_and(Helper::connected);
        if served != self.served {
            // Other users' processes came into reach, or went out of it:
            // look for their sockets and GPU descriptors again now.
            self.served = served;
            self.net.unowned.clear();
            self.net.owners_countdown = 0;
            self.gpu.search_all();
        }
        let everyone = self.my_uid == 0 || served;
        let mine = |p: &RawProcess| self.my_uid == 0 || p.uid == Some(self.my_uid);
        let own: HashMap<u32, Readable> = scan
            .processes
            .iter()
            .filter(|p| shown && (everyone || mine(p)))
            .map(|p| {
                let readable = Readable {
                    start_ticks: p.stat.start_ticks,
                    cpu_ticks: p.stat.cpu_ticks,
                    direct: mine(p),
                    kernel: is_kernel(&p.stat),
                };
                (p.stat.pid, readable)
            })
            .collect();
        let rates = self.net_rates(root, &own, parts.has(Parts::NETWORK));
        let gpu_usage = self.gpu_usage(root, &own, parts.has(Parts::GPU));
        let disk_rates = self.disk_rates(root, &own, parts.has(Parts::DISK));
        let gpu_access = match (shown, self.reader.reads_gpu()) {
            (_, false) => GpuAccess::None,
            (false, true) => GpuAccess::Paused,
            (true, true) if everyone => GpuAccess::All,
            (true, true) => GpuAccess::Own,
        };
        let cpu_now = scan
            .cpu_line
            .as_deref()
            .and_then(|line| parse_stat(line).ok())
            .map(|s| s.total);
        let machine_ticks = match (cpu_now, self.prev_cpu) {
            (Some(now), Some(prev)) => now.total().saturating_sub(prev.total()),
            _ => 0,
        };

        let mut known = HashMap::with_capacity(scan.processes.len());
        let processes: Vec<ProcessInfo> = scan
            .processes
            .into_iter()
            .map(|raw| {
                let stat = raw.stat;
                // Same pid and start time: the same process as last scan.
                let before = self
                    .known
                    .remove(&stat.pid)
                    .filter(|k| k.start_ticks == stat.start_ticks);
                let cpu = match &before {
                    Some(k) if machine_ticks > 0 => {
                        (stat.cpu_ticks.saturating_sub(k.cpu_ticks) as f64 / machine_ticks as f64)
                            .clamp(0.0, 1.0) as f32
                    }
                    _ => 0.0,
                };
                let scans = before.as_ref().map_or(0, |k| k.scans.saturating_add(1));
                let (name, group) = match before {
                    Some(k) if k.comm == stat.comm => {
                        let look = scans <= GROUP_SETTLES
                            || (scans.wrapping_add(stat.pid)).is_multiple_of(GROUP_EVERY);
                        let group = if look {
                            self.group_of(root, &stat, raw.cgroup, &k.name)
                        } else {
                            k.group
                        };
                        (k.name, group)
                    }
                    // New, or another program in the same process.
                    _ => {
                        let name = full_name(root, &self.reader, &stat);
                        let group = self.group_of(root, &stat, raw.cgroup, &name);
                        (name, group)
                    }
                };
                let kernel_thread = is_kernel(&stat);
                known.insert(
                    stat.pid,
                    Known {
                        start_ticks: stat.start_ticks,
                        cpu_ticks: stat.cpu_ticks,
                        comm: stat.comm,
                        scans,
                        name: Arc::clone(&name),
                        group: group.clone(),
                    },
                );
                let user = match raw.uid {
                    Some(uid) => self.users.get(uid),
                    None => Arc::from("?"),
                };
                let (download, upload) = match &rates {
                    // Own processes (all of them for root) can be matched to
                    // sockets; others show no speed rather than a wrong zero.
                    Some(rates) if everyone || raw.uid == Some(self.my_uid) => {
                        let (rx, tx) = rates.get(&stat.pid).copied().unwrap_or_default();
                        (Some(rx), Some(tx))
                    }
                    _ => (None, None),
                };
                let readable = everyone || raw.uid == Some(self.my_uid);
                let (disk_read, disk_write) = disk_rates
                    .as_ref()
                    .and_then(|r| r.get(&stat.pid).copied())
                    .unzip();
                let gpu_cards: Vec<gpu::CardUsage> = gpu_usage
                    .as_ref()
                    .filter(|_| readable)
                    .and_then(|usage| usage.get(&stat.pid).cloned())
                    .unwrap_or_default();
                let gpu = (readable && gpu_usage.is_some()).then(|| {
                    gpu_cards
                        .iter()
                        .map(gpu::CardUsage::busy)
                        .fold(0.0, f32::max)
                });
                ProcessInfo {
                    pid: stat.pid,
                    name,
                    user,
                    uid: raw.uid,
                    cpu,
                    memory: raw.private_pages.saturating_mul(self.page_bytes),
                    threads: stat.threads,
                    state: stat.state,
                    start_ticks: stat.start_ticks,
                    download,
                    upload,
                    disk_read,
                    disk_write,
                    gpu,
                    gpu_cards,
                    group,
                    kernel_thread,
                }
            })
            .collect();

        self.known = known;
        self.prev_cpu = cpu_now;
        self.last = ProcessSample {
            processes: processes.into(),
            generation: self.last.generation + 1,
            gpu_access,
        };
        Ok(())
    }
}

/// kthreadd (pid 2) or one of its children.
fn is_kernel(stat: &ProcStat) -> bool {
    stat.pid == 2 || stat.ppid == 2
}

/// The kernel cuts names at 15 bytes. For such names, outside Flatpak, the
/// first word of the command line gives the whole name when it starts the
/// same way (`gnome-shell-calendar-server`, not `gnome-shell-cal`).
fn full_name(root: &SysRoot, reader: &Reader, stat: &ProcStat) -> Arc<str> {
    if stat.comm.len() >= 15 && matches!(reader, Reader::Direct { .. }) {
        if let Ok(cmdline) = root.read_proc(&format!("{}/cmdline", stat.pid)) {
            let argv0 = cmdline.split('\0').next().unwrap_or_default();
            let base = argv0.rsplit('/').next().unwrap_or_default();
            if base.starts_with(&stat.comm) {
                return Arc::from(base);
            }
        }
    }
    Arc::from(stat.comm.as_str())
}

impl Collector for ProcessCollector {
    fn name(&self) -> &'static str {
        "processes"
    }

    fn collect(&mut self, root: &SysRoot, out: &mut Snapshot) -> Result<(), CollectError> {
        if self.watched.get().has(Parts::LIST) || self.idle_countdown == 0 {
            self.scan(root)?;
            self.idle_countdown = IDLE_EVERY;
        }
        self.idle_countdown = self.idle_countdown.saturating_sub(1);
        out.processes = Some(self.last.clone());
        Ok(())
    }
}
