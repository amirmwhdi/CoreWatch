//! `corewatch-daemon`: Corewatch's system service.
//!
//! It runs as root under systemd (`corewatch-daemon.service`), listens on
//! `/run/corewatch/daemon.sock` and answers Corewatch's read-only requests
//! for what only root may read: other users' GPU use, disk reads and
//! writes and sockets, and the processor's energy counters. The protocol
//! and the answers are in `corewatch_core::helper`; this program only
//! accepts connections and checks who is asking.
//!
//! Usage: `corewatch-daemon [--socket <path>]`

use corewatch_core::helper::{self, server};
use corewatch_core::SysRoot;
use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// The most clients served at once. Corewatch opens three or four.
const MAX_CLIENTS: usize = 32;

fn main() {
    let mut socket = PathBuf::from(helper::SOCKET);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--socket", Some(path)) => socket = PathBuf::from(path),
            ("--version", _) => {
                println!("corewatch-daemon {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            _ => {
                eprintln!("usage: corewatch-daemon [--socket <path>]");
                std::process::exit(2);
            }
        }
    }
    if let Err(e) = run(&socket) {
        eprintln!("corewatch-daemon: {}: {e}", socket.display());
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
    eprintln!("corewatch-daemon: listening on {}", socket.display());

    let clients = Arc::new(AtomicUsize::new(0));
    let root = SysRoot::host();
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(e) => {
                eprintln!("corewatch-daemon: accept: {e}");
                continue;
            }
        };
        if clients.load(Ordering::Relaxed) >= MAX_CLIENTS {
            continue; // dropped: closed at once
        }
        let peer = peer(&stream);
        // Who used it, in the journal.
        match peer {
            Some((uid, gid)) if helper::allowed(uid, gid) => {
                eprintln!("corewatch-daemon: uid {uid} connected");
            }
            Some((uid, _)) => {
                eprintln!("corewatch-daemon: uid {uid} refused: not an administrator")
            }
            None => eprintln!("corewatch-daemon: a client without credentials refused"),
        }
        clients.fetch_add(1, Ordering::Relaxed);
        let clients = Arc::clone(&clients);
        let root = root.clone();
        let spawned = std::thread::Builder::new()
            .name(String::from("client"))
            .spawn(move || {
                let allowed = move || peer.is_some_and(|(uid, gid)| helper::allowed(uid, gid));
                serve(&root, &allowed, stream);
                clients.fetch_sub(1, Ordering::Relaxed);
            });
        if let Err(e) = spawned {
            eprintln!("corewatch-daemon: {e}");
        }
    }
    Ok(())
}

fn serve(root: &SysRoot, allowed: &dyn Fn() -> bool, stream: UnixStream) {
    let Ok(reader) = stream.try_clone() else {
        return;
    };
    // A client that sends nothing for this long is gone or stuck; Corewatch
    // reconnects by itself.
    let _ = reader.set_read_timeout(Some(std::time::Duration::from_secs(3600)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(10)));
    let _ = server::serve(root, allowed, BufReader::new(reader), stream);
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
