//! `tuxvitals-daemon`: TuxVitals's system service.
//!
//! It runs under systemd (`tuxvitals-daemon.service`) as its own user with
//! two capabilities, listens on
//! `/run/tuxvitals/daemon.sock` and answers TuxVitals's read-only requests
//! for what only root may read: other users' GPU use, disk reads and
//! writes and sockets, and the processor's energy counters. The protocol
//! and the answers are in `tuxvitals_core::helper`; this program only
//! accepts connections and checks who is asking.
//!
//! Usage: `tuxvitals-daemon [--socket <path>]`

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::collections::HashMap;
use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tuxvitals_core::helper::{self, server};
use tuxvitals_core::SysRoot;

/// The most clients served at once, and of one user. TuxVitals opens three
/// or four; no user can keep the others out.
const MAX_CLIENTS: usize = 64;
const MAX_PER_USER: usize = 12;

/// The same thing about the same user is logged at most this often: anyone
/// may connect, and must not be able to fill the journal.
const LOG_EVERY: Duration = Duration::from_secs(60);

fn main() {
    let mut socket = PathBuf::from(helper::SOCKET);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--socket", Some(path)) => socket = PathBuf::from(path),
            ("--version", _) => {
                println!("tuxvitals-daemon {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            _ => {
                eprintln!("usage: tuxvitals-daemon [--socket <path>]");
                std::process::exit(2);
            }
        }
    }
    if let Err(e) = run(&socket) {
        eprintln!("tuxvitals-daemon: {}: {e}", socket.display());
        std::process::exit(1);
    }
}

fn run(socket: &std::path::Path) -> std::io::Result<()> {
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // A socket left by a service that did not stop cleanly.
    match std::fs::remove_file(socket) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = UnixListener::bind(socket)?;
    // Anyone may connect; who is answered is decided per connection, from
    // the peer's credentials.
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o666))?;
    eprintln!("tuxvitals-daemon: listening on {}", socket.display());

    let service = Arc::new(server::Service::new(SysRoot::host()));
    let clients = Clients::default();
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(e) => {
                eprintln!("tuxvitals-daemon: accept: {e}");
                // Out of descriptors or memory: it fails again at once.
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        let Some((uid, gid)) = peer(&stream) else {
            continue; // no credentials, no answer: closed at once
        };
        let Some(slot) = clients.enter(uid) else {
            continue;
        };
        let service = Arc::clone(&service);
        // Who may ask is found out on the client's own thread: a user
        // database on the network can take its time.
        let spawned = std::thread::Builder::new()
            .name(String::from("client"))
            .spawn(move || {
                let allowed = || helper::allowed(uid, gid);
                serve(&service, &slot, &allowed, stream);
            });
        if let Err(e) = spawned {
            eprintln!("tuxvitals-daemon: {e}");
        }
    }
    Ok(())
}

/// Who is connected, and what was logged about them.
#[derive(Clone, Default)]
struct Clients(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    connected: HashMap<u32, usize>,
    logged: HashMap<(u32, bool), Instant>,
}

/// One client's place, given back when it is dropped, however its thread
/// ends.
struct Slot {
    clients: Clients,
    uid: u32,
}

impl Clients {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for one more client of `uid`; `None` when there is none.
    fn enter(&self, uid: u32) -> Option<Slot> {
        let mut state = self.state();
        let all: usize = state.connected.values().sum();
        let own = state.connected.entry(uid).or_default();
        if all >= MAX_CLIENTS || *own >= MAX_PER_USER {
            return None;
        }
        *own += 1;
        Some(Slot {
            clients: self.clone(),
            uid,
        })
    }
}

impl Slot {
    /// Whether to log now that this user was let in or refused.
    fn logs(&self, allowed: bool) -> bool {
        let mut state = self.clients.state();
        state.logged.retain(|_, at| at.elapsed() < LOG_EVERY);
        let new = !state.logged.contains_key(&(self.uid, allowed));
        if new {
            state.logged.insert((self.uid, allowed), Instant::now());
        }
        new
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut state = self.clients.state();
        if let Some(n) = state.connected.get_mut(&self.uid) {
            *n -= 1;
            if *n == 0 {
                state.connected.remove(&self.uid);
            }
        }
    }
}

fn serve(service: &server::Service, slot: &Slot, allowed: &dyn Fn() -> bool, stream: UnixStream) {
    // The last answer: only a change of it is news.
    let last_answer = std::cell::Cell::new(None);
    let allowed = || {
        let now = allowed();
        if last_answer.replace(Some(now)) != Some(now) && slot.logs(now) {
            if now {
                eprintln!("tuxvitals-daemon: uid {} connected", slot.uid);
            } else {
                eprintln!(
                    "tuxvitals-daemon: uid {} refused: not an administrator",
                    slot.uid
                );
            }
        }
        now
    };
    let Ok(reader) = stream.try_clone() else {
        return;
    };
    // A client that sends nothing for this long is gone or stuck; TuxVitals
    // reconnects by itself.
    let _ = reader.set_read_timeout(Some(std::time::Duration::from_secs(3600)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(10)));
    let _ = server::serve(service, &allowed, BufReader::new(reader), stream);
}

/// The uid and primary gid of the process at the other end, from the
/// kernel (`SO_PEERCRED`): they cannot be forged by the client.
fn peer(stream: &UnixStream) -> Option<(u32, u32)> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` is a ucred and `len` its size, as SO_PEERCRED expects.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::addr_of_mut!(cred).cast(),
            &mut len,
        )
    };
    (rc == 0).then_some((cred.uid, cred.gid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_user_cannot_take_every_place() {
        let clients = Clients::default();
        let mut slots: Vec<Slot> = (0..MAX_PER_USER)
            .map(|_| clients.enter(1000).unwrap())
            .collect();
        assert!(clients.enter(1000).is_none());
        assert!(clients.enter(0).is_some());
        // A place comes back when its client is gone, also after a panic.
        let slot = slots.pop().unwrap();
        let ended = std::thread::spawn(move || {
            let _slot = slot;
            panic!("a bug while serving");
        })
        .join();
        assert!(ended.is_err());
        assert!(clients.enter(1000).is_some());
    }

    #[test]
    fn the_journal_is_not_filled() {
        let clients = Clients::default();
        let slot = clients.enter(1000).unwrap();
        assert!(slot.logs(false));
        assert!(!slot.logs(false));
        assert!(slot.logs(true), "something else about the same user");
        assert!(!clients.enter(1000).unwrap().logs(false));
        assert!(clients.enter(1001).unwrap().logs(false));
    }
}
