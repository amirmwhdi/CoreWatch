//! The service's side of the protocol (see [`super`]): what it answers to
//! each request. The daemon binary only accepts connections, checks who is
//! asking and hands each one to [`serve`].
//!
//! Every answer is read from a [`SysRoot`], so the tests run it on a fake
//! tree. Nothing a client sends becomes a path, except numbers: pids and
//! descriptor numbers, parsed as integers.

use super::rapl::{self, Zone};
use crate::process::{self, net};
use crate::SysRoot;
use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The most pids (or descriptors) one request may name.
pub const MAX_ITEMS: usize = 4096;

/// The longest request line, in bytes.
const MAX_LINE: u64 = 128 * 1024;

/// How often a connected peer's right to the service is checked again: a
/// user taken out of the administrator groups loses it within this time.
pub const RECHECK: Duration = Duration::from_secs(60);

/// The energy counters are read at most this often, for all clients
/// together; in between they get the last reading and its age. The kernel
/// keeps the counters for root because reading them fast tells what other
/// programs compute; a few readings a second only give the power.
pub const RAPL_EVERY: Duration = Duration::from_millis(200);

/// What all connections share.
pub struct Service {
    root: SysRoot,
    energy: Mutex<Option<(Instant, Vec<Zone>)>>,
    namespaces: Mutex<net::Namespaces>,
}

impl Service {
    pub fn new(root: SysRoot) -> Self {
        Self {
            root,
            energy: Mutex::new(None),
            namespaces: Mutex::default(),
        }
    }

    fn namespaces(&self) -> Vec<net::Namespace> {
        self.namespaces
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .read(&self.root)
    }

    /// The energy counters and their age; see [`RAPL_EVERY`].
    fn energy(&self) -> (Duration, Vec<Zone>) {
        let mut last = self.energy.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, zones)) = last.as_ref() {
            let age = at.elapsed();
            if age < RAPL_EVERY {
                return (age, zones.clone());
            }
        }
        let zones = rapl::read_zones(&self.root).unwrap_or_default();
        *last = Some((Instant::now(), zones.clone()));
        (Duration::ZERO, zones)
    }
}

/// Greet the client and answer its requests until it hangs up. `allowed`:
/// whether the peer may use the service, asked at once and again every
/// [`RECHECK`]; when not, it is told so and the connection ends.
pub fn serve(
    service: &Service,
    allowed: &dyn Fn() -> bool,
    mut input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    if !allowed() {
        output.write_all(b"X denied\n")?;
        return output.flush();
    }
    let mut checked = Instant::now();
    writeln!(output, "V {}", super::VERSION)?;
    output.flush()?;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = io::Read::take(&mut input, MAX_LINE).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(());
        }
        if line.last() != Some(&b'\n') {
            // Longer than any request: not a client of ours.
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request too long",
            ));
        }
        if checked.elapsed() >= RECHECK {
            if !allowed() {
                output.write_all(b"X denied\n")?;
                return output.flush();
            }
            checked = Instant::now();
        }
        let request = String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
        let mut answer = Vec::with_capacity(4096);
        respond(service, &request, &mut answer);
        answer.extend_from_slice(b"E\n");
        output.write_all(&answer)?;
        output.flush()?;
    }
}

/// The lines that answer one request, without the closing `E`.
pub fn respond(service: &Service, request: &str, out: &mut Vec<u8>) {
    let root = &service.root;
    let (cmd, args) = request.split_once(' ').unwrap_or((request, ""));
    let items = || args.split(' ').filter(|a| !a.is_empty()).take(MAX_ITEMS);
    match cmd {
        "g" => {
            let mut pids: Vec<u32> = items().filter_map(|a| a.parse().ok()).collect();
            // The DRM clients' list, where debugfs has it, names the few
            // processes with a GPU open: only theirs are read.
            if let Some(clients) = drm_clients(root) {
                pids.retain(|p| clients.contains(p));
            }
            let mut found: Vec<(u32, Vec<(u32, String)>)> =
                process::gpu_fds(root, &pids).into_iter().collect();
            found.sort_unstable_by_key(|(pid, _)| *pid);
            for (pid, fds) in found {
                for (fd, node) in fds {
                    if plain_word(&node) {
                        push_line(out, &format!("D {pid} {fd} {node}"));
                    }
                }
            }
        }
        "i" => {
            for item in items() {
                let Some((pid, fd)) = item
                    .split_once(':')
                    .and_then(|(p, f)| Some((p.parse::<u32>().ok()?, f.parse::<u32>().ok()?)))
                else {
                    continue;
                };
                // Only GPU descriptors: their fdinfo says nothing private.
                let link = std::fs::read_link(root.proc_path(&format!("{pid}/fd/{fd}")));
                if !link.is_ok_and(|l| l.starts_with("/dev/dri/")) {
                    continue;
                }
                let Ok(text) = root.read_proc(&format!("{pid}/fdinfo/{fd}")) else {
                    continue;
                };
                // The descriptor may have been closed and its number reused
                // for another file since the link was read: only a DRM
                // file's fdinfo has these.
                if !text.contains("drm-driver:") && !text.contains("drm-client-id:") {
                    continue;
                }
                push_line(out, &format!("I {pid} {fd}"));
                for l in text.lines() {
                    push_line(out, &format!("L {l}"));
                }
            }
        }
        "o" => {
            for pid in items().filter_map(|a| a.parse::<u32>().ok()) {
                if let Some((read, written)) = root
                    .read_proc(&format!("{pid}/io"))
                    .ok()
                    .and_then(|t| process::parse_io(&t))
                {
                    push_line(out, &format!("B {pid} {read} {written}"));
                }
            }
        }
        "f" => {
            let wanted: HashSet<u32> = items().filter_map(|a| a.parse().ok()).collect();
            let mut pids = process::pids(root);
            let owners = if wanted.is_empty() {
                process::socket_owners(root, &pids, None)
            } else {
                // A new connection is a new process's more often than not.
                pids.reverse();
                process::socket_owners(root, &pids, Some(&wanted))
            };
            let mut list: Vec<(u32, u32)> = owners.sockets.into_iter().collect();
            list.sort_unstable();
            for (inode, pid) in list {
                push_line(out, &format!("O {inode} {pid}"));
            }
        }
        "p" => {
            let Ok(pid) = args.trim().parse::<u32>() else {
                return;
            };
            process_extras(root, pid, out);
        }
        "r" => {
            let (age, zones) = service.energy();
            push_line(out, &format!("A {}", age.as_micros()));
            for zone in zones {
                if plain_word(&zone.id) {
                    push_line(out, &zone.line());
                }
            }
        }
        "n" => {
            for ns in service.namespaces() {
                push_line(
                    out,
                    &format!(
                        "N {} {} {} {}",
                        ns.id, ns.pid, ns.bytes.received, ns.bytes.sent
                    ),
                );
            }
        }
        "d" => {
            // Only the modules: never the tables' serial numbers.
            if let Some(hw) = crate::memory::dmi::read_tables(root) {
                for line in hw.lines() {
                    push_line(out, &line);
                }
            }
        }
        _ => push_line(out, "X unknown request"),
    }
}

/// The processes with a DRM device open, from debugfs
/// (`/sys/kernel/debug/dri/<n>/clients`: command, tgid, …); `None` when
/// debugfs is not there or not readable.
fn drm_clients(root: &SysRoot) -> Option<HashSet<u32>> {
    let dir = std::fs::read_dir(root.sys_path("kernel/debug/dri")).ok()?;
    let mut pids = HashSet::new();
    let mut any = false;
    for entry in dir.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path().join("clients")) else {
            continue;
        };
        any = true;
        pids.extend(text.lines().skip(1).filter_map(drm_client));
    }
    any.then_some(pids)
}

/// The pid in one line of a DRM client list:
/// `   command   tgid dev master a   uid      magic`, with a `name` after it
/// since Linux 6.14. The command may hold spaces ("RDD Process"), so the pid
/// is the number followed by a device number and the two y/n columns.
fn drm_client(line: &str) -> Option<u32> {
    let words: Vec<&str> = line.split_ascii_whitespace().collect();
    let flag = |w: &str| w == "y" || w == "n";
    words.windows(4).find_map(|w| {
        let pid = w[0].parse().ok()?;
        (w[1].parse::<u32>().is_ok() && flag(w[2]) && flag(w[3])).then_some(pid)
    })
}

fn process_extras(root: &SysRoot, pid: u32, out: &mut Vec<u8>) {
    let dir = root.proc_path(&pid.to_string());
    if !dir.join("stat").exists() {
        push_line(out, "N");
        return;
    }
    if let Ok(exe) = std::fs::read_link(dir.join("exe")) {
        push_line(out, &format!("X {}", exe.to_string_lossy()));
    }
    if let Some((read, written)) = std::fs::read_to_string(dir.join("io"))
        .ok()
        .and_then(|t| process::parse_io(&t))
    {
        push_line(out, &format!("I {read} {written}"));
    }
    if let Some(pss) = std::fs::read_to_string(dir.join("smaps_rollup"))
        .ok()
        .and_then(|t| process::parse_pss(&t))
    {
        push_line(out, &format!("M {pss}"));
    }
    if let Ok(fds) = std::fs::read_dir(dir.join("fd")) {
        for fd in fds.flatten() {
            if let Some(inode) = std::fs::read_link(fd.path())
                .ok()
                .and_then(|l| net::socket_inode(&l.to_string_lossy()))
            {
                push_line(out, &format!("S {inode}"));
            }
        }
    }
}

/// A word with no space or line break, safe inside an answer line.
fn plain_word(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
}

/// One answer line. A line break inside (a program file named with one)
/// would end the line early and could fake an answer: it becomes `?`.
fn push_line(out: &mut Vec<u8>, line: &str) {
    out.extend(
        line.bytes()
            .map(|b| if b == b'\n' || b == b'\r' { b'?' } else { b }),
    );
    out.push(b'\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_breaks_cannot_fake_an_answer() {
        let mut out = Vec::new();
        push_line(&mut out, "X /tmp/evil\nE\nD 1 2 card0");
        assert_eq!(out, b"X /tmp/evil?E?D 1 2 card0\n");
        assert!(plain_word("renderD128"));
        assert!(!plain_word("render D128"));
        assert!(!plain_word(""));
    }

    #[test]
    fn drm_clients_by_pid_whatever_their_name() {
        assert_eq!(
            drm_client("  Xwayland  2310   0   n    n  1000   0"),
            Some(2310)
        );
        assert_eq!(
            drm_client(" RDD Process  77 128   n    n  1000   0  <unset>"),
            Some(77)
        );
        assert_eq!(
            drm_client(" worker 3 4  88   1   y    y     0   5"),
            Some(88)
        );
        assert_eq!(drm_client("command tgid dev master a uid magic"), None);
    }

    #[test]
    fn the_energy_counters_are_not_read_on_every_request() {
        let base = std::env::temp_dir().join(format!("tuxvitals-energy-{}", std::process::id()));
        let zone = base.join("sys/class/powercap/intel-rapl:0");
        std::fs::create_dir_all(&zone).unwrap();
        std::fs::write(zone.join("name"), "package-0\n").unwrap();
        std::fs::write(zone.join("energy_uj"), "100\n").unwrap();
        let service = Service::new(SysRoot::at(&base));
        assert_eq!(service.energy().1[0].energy_uj, 100);
        std::fs::write(zone.join("energy_uj"), "200\n").unwrap();
        // Asked again at once: the reading of before, and its age.
        let (age, zones) = service.energy();
        assert_eq!(zones[0].energy_uj, 100);
        assert!(age < RAPL_EVERY);
        std::thread::sleep(RAPL_EVERY);
        let (age, zones) = service.energy();
        assert_eq!((age, zones[0].energy_uj), (Duration::ZERO, 200));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn unknown_requests_and_a_denied_client() {
        let service = Service::new(SysRoot::at("/nonexistent"));
        let mut out = Vec::new();
        respond(&service, "rm -rf /", &mut out);
        assert_eq!(out, b"X unknown request\n");
        let mut out = Vec::new();
        serve(&service, &|| false, &b"f\n"[..], &mut out).unwrap();
        assert_eq!(out, b"X denied\n");
        let mut out = Vec::new();
        serve(&service, &|| true, &b"p 1\nq\n"[..], &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "V 1\nN\nE\nX unknown request\nE\n"
        );
    }

    #[test]
    fn a_request_that_never_ends_is_refused() {
        let service = Service::new(SysRoot::at("/nonexistent"));
        let long = vec![b'g'; MAX_LINE as usize + 10];
        let mut out = Vec::new();
        assert!(serve(&service, &|| true, &long[..], &mut out).is_err());
    }
}
