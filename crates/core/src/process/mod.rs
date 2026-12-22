//! Processes module: every running process with its CPU share and memory.
//!
//! Scanning `/proc` costs a few hundred file reads, so the collector scans
//! every tick only while someone looks at the list (the `active` flag the
//! page sets), and every [`IDLE_EVERY`] ticks otherwise, which keeps the
//! process count in the sidebar current.

pub mod cgroup;
mod details;
pub mod gpu;
pub mod net;
mod parse;
mod source;
mod users;

pub use details::{details, Details};
pub(crate) use details::{parse_io, parse_pss};
pub use parse::{parse_passwd, parse_proc_stat, parse_statm, ProcStat};
pub use source::{current_uid, send_signal, set_priority, ProcessSignal, ProcessSource};
pub(crate) use source::{gpu_fds, socket_owners_direct};

use crate::cpu::{parse_stat, CpuTimes};
use crate::helper::Helper;
use crate::{CollectError, Collector, Snapshot, SysRoot};
use net::{NamespaceTracker, NetTracker};
use source::Reader;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Bytes per second received and sent over TCP while the list is shown;
    /// `None` when unknown (another user's process, or the list hidden).
    pub download: Option<u64>,
    pub upload: Option<u64>,
    /// Bytes per second read from and written to storage while the list
    /// is shown; `None` when unknown (another user's process without the
    /// system service, Flatpak, the list hidden, the first scan).
    pub disk_read: Option<u64>,
    pub disk_write: Option<u64>,
    /// The app (its ID, the name of its `.desktop` file) or service it
    /// belongs to; `None` outside any (kernel threads, containers without
    /// systemd). See [`cgroup::group`].
    pub group: Option<Arc<str>>,
    /// A kernel thread: kthreadd (pid 2) or one of its children.
    pub kernel_thread: bool,
    /// How busy the process keeps the graphics cards (the busiest engine of
    /// the busiest card), 0.0..=1.0, from DRM fdinfo while the list is
    /// shown; `None` when unknown (see [`ProcessSample::gpu_access`]).
    pub gpu: Option<f32>,
    /// What it does on each card it uses: engines and memory, from DRM
    /// fdinfo. NVIDIA's proprietary driver reports this through NVML
    /// instead (`GpuSample::processes`).
    pub gpu_cards: Vec<gpu::CardUsage>,
}

/// Whose GPU usage the process list knows.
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

pub struct ProcessCollector {
    reader: Reader,
    active: &'static AtomicBool,
    users: UserNames,
    known: HashMap<u32, Known>,
    prev_cpu: Option<CpuTimes>,
    page_bytes: u64,
    last: ProcessSample,
    idle_countdown: u32,
    net: NetTracker,
    namespaces: NamespaceTracker,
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
    /// Scans once, so the first sample already holds the list. `active` tells
    /// the collector whether the list is on screen.
    pub fn new(
        root: &SysRoot,
        source: ProcessSource,
        active: &'static AtomicBool,
    ) -> Result<Self, CollectError> {
        let mut reader = Reader::new(source);
        let users = UserNames::new(&reader.passwd(), root, source);
        let mut collector = Self {
            reader,
            active,
            users,
            known: HashMap::new(),
            prev_cpu: None,
            page_bytes: u64::try_from(rustix::param::page_size()).unwrap_or(4096),
            last: ProcessSample::default(),
            idle_countdown: 0,
            net: NetTracker::default(),
            namespaces: NamespaceTracker::default(),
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

    /// Storage speeds by pid, for the processes in `own` (whose start times
    /// it has): their `io` files, other users' through the service. `None`
    /// inside Flatpak (the host's files are not read for this).
    fn disk_rates(
        &mut self,
        root: &SysRoot,
        own: &HashMap<u32, u64>,
        direct: &dyn Fn(u32) -> bool,
    ) -> Option<HashMap<u32, (u64, u64)>> {
        if !self.reader.reads_gpu() {
            return None;
        }
        let mut now: HashMap<u32, (u64, u64)> = HashMap::new();
        let mut others = Vec::new();
        for &pid in own.keys() {
            if direct(pid) {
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
            let Some(&start) = own.get(&pid) else {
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

    /// Speeds by pid while the list is shown; `None` otherwise or when the
    /// kernel gives no socket counters.
    fn net_rates(&mut self, root: &SysRoot, served: bool) -> Option<HashMap<u32, (u64, u64)>> {
        if !self.active.load(Ordering::Relaxed) {
            self.net.pause();
            self.namespaces.pause();
            return None;
        }
        let sockets = match net::tcp_sockets() {
            Ok(sockets) => sockets,
            Err(e) => {
                tracing::debug!("socket counters: {e}");
                return None;
            }
        };
        if self.net.owners_countdown == 0 && self.net.needs_owners(&sockets) {
            let owners = match self.helper.as_mut().filter(|_| served) {
                Some(helper) => helper.socket_owners().unwrap_or_default(),
                None => self.reader.socket_owners(root),
            };
            self.net.set_owners(owners, &sockets);
            self.net.owners_countdown = net::OWNERS_EVERY;
        }
        self.net.owners_countdown = self.net.owners_countdown.saturating_sub(1);
        let mut rates = self.net.rates(sockets);
        // Containers' traffic, which the dump above does not see. Other
        // users' containers (Docker's) through the service. Not from inside
        // Flatpak, which cannot see the host's processes' namespaces.
        if self.reader.reads_gpu() {
            let namespaces = match self.helper.as_mut().filter(|_| served) {
                Some(helper) => helper.namespaces().unwrap_or_default(),
                None => net::namespaces(root),
            };
            self.namespaces.add_rates(&namespaces, &mut rates);
        }
        Some(rates)
    }

    /// What each process does on each card while the list is shown, by
    /// pid; `None` otherwise or when it cannot be read. `own`: the
    /// processes whose descriptors can be read, with their start times;
    /// those not `direct` are read through the service.
    fn gpu_usage(
        &mut self,
        root: &SysRoot,
        own: &HashMap<u32, u64>,
        direct: &dyn Fn(u32) -> bool,
    ) -> Option<HashMap<u32, Vec<gpu::CardUsage>>> {
        if !self.active.load(Ordering::Relaxed) || !self.reader.reads_gpu() {
            self.gpu.pause();
            return None;
        }
        if self.gpu.find_countdown == 0 {
            let (mine, others): (Vec<u32>, Vec<u32>) = own.keys().partition(|p| direct(**p));
            self.gpu.fds = self.reader.gpu_fds(root, &mine);
            if let (Some(helper), false) = (self.helper.as_mut(), others.is_empty()) {
                self.gpu
                    .fds
                    .extend(helper.gpu_fds(&others).unwrap_or_default());
            }
            // Which card each device node belongs to, for drivers that do
            // not name the card (off PCI).
            if !self.gpu.fds.is_empty() {
                self.gpu_nodes = crate::gpu::discover::node_ids(root);
            }
            self.gpu.find_countdown = gpu::FIND_EVERY;
        }
        self.gpu.find_countdown -= 1;
        let now = crate::stamp::Stamp::now();
        let mut usage = HashMap::new();
        let holders: Vec<(u32, Vec<(u32, String)>)> =
            self.gpu.fds.iter().map(|(p, f)| (*p, f.clone())).collect();
        // Other users' fdinfo files, all in one request.
        let wanted: Vec<(u32, u32)> = holders
            .iter()
            .filter(|(pid, _)| !direct(*pid) && own.contains_key(pid))
            .flat_map(|(pid, fds)| fds.iter().map(|(fd, _)| (*pid, *fd)))
            .collect();
        let mut fetched = match (self.helper.as_mut(), wanted.is_empty()) {
            (Some(helper), false) => helper.fdinfo(&wanted).unwrap_or_default(),
            _ => HashMap::new(),
        };
        for (pid, fds) in holders {
            let Some(&start) = own.get(&pid) else {
                continue;
            };
            let mut clients: Vec<gpu::ClientCounters> = Vec::new();
            for (fd, node) in fds {
                let text = if direct(pid) {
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
            let cards = self.gpu.usage(pid, start, clients, now);
            if !cards.is_empty() {
                usage.insert(pid, cards);
            }
        }
        self.gpu.retain(own);
        Some(usage)
    }

    fn scan(&mut self, root: &SysRoot) -> Result<(), CollectError> {
        let scan = self.reader.scan(root)?;
        // Only while the list is shown: the service is asked for nothing
        // else, and a scan in the background does not connect.
        let shown = self.active.load(Ordering::Relaxed);
        let served = shown && self.helper.as_mut().is_some_and(Helper::connected);
        if served != self.served {
            // Other users' processes came into reach, or went out of it:
            // look for their sockets and GPU descriptors again now.
            self.served = served;
            self.net.unowned.clear();
            self.net.owners_countdown = 0;
            self.gpu.find_countdown = 0;
        }
        let everyone = self.my_uid == 0 || served;
        let rates = self.net_rates(root, served);
        let my_uid = self.my_uid;
        let uids: HashMap<u32, Option<u32>> =
            scan.processes.iter().map(|p| (p.stat.pid, p.uid)).collect();
        let direct = move |pid: u32| my_uid == 0 || uids.get(&pid) == Some(&Some(my_uid));
        let own: HashMap<u32, u64> = scan
            .processes
            .iter()
            .filter(|p| everyone || p.uid == Some(self.my_uid))
            .map(|p| (p.stat.pid, p.stat.start_ticks))
            .collect();
        let gpu_usage = self.gpu_usage(root, &own, &direct);
        let disk_rates = if shown {
            self.disk_rates(root, &own, &direct)
        } else {
            // Shown again later, the speeds start fresh instead of as the
            // average over all the time the list was hidden.
            self.io_prev.clear();
            self.io_at = None;
            None
        };
        let gpu_access = match (&gpu_usage, self.reader.reads_gpu()) {
            (_, false) => GpuAccess::None,
            (None, true) => GpuAccess::Paused,
            (Some(_), true) if everyone => GpuAccess::All,
            (Some(_), true) => GpuAccess::Own,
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
        if self.active.load(Ordering::Relaxed) || self.idle_countdown == 0 {
            self.scan(root)?;
            self.idle_countdown = IDLE_EVERY;
        }
        self.idle_countdown = self.idle_countdown.saturating_sub(1);
        out.processes = Some(self.last.clone());
        Ok(())
    }
}
