//! The service's side of the protocol (see [`super`]): what it answers to
//! each request. The daemon binary only accepts connections, checks who is
//! asking and hands each one to [`serve`].
//!
//! Every answer is read from a [`SysRoot`], so the tests run it on a fake
//! tree. Nothing a client sends becomes a path, except numbers: pids and
//! descriptor numbers, parsed as integers.

use super::rapl;
use crate::process::{self, net};
use crate::SysRoot;
use std::io::{self, BufRead, Write};

/// The most pids (or descriptors) one request may name.
pub const MAX_ITEMS: usize = 4096;

/// The longest request line, in bytes.
const MAX_LINE: u64 = 128 * 1024;

/// Greet the client and answer its requests until it hangs up. `allowed`:
/// whether the peer may use the service; if not, it is told so and the
/// connection ends.
pub fn serve(
    root: &SysRoot,
    allowed: bool,
    mut input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    if !allowed {
        output.write_all(b"X denied\n")?;
        return output.flush();
    }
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
        let request = String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
        let mut answer = Vec::with_capacity(4096);
        respond(root, &request, &mut answer);
        answer.extend_from_slice(b"E\n");
        output.write_all(&answer)?;
        output.flush()?;
    }
}

/// The lines that answer one request, without the closing `E`.
pub fn respond(root: &SysRoot, request: &str, out: &mut Vec<u8>) {
    let (cmd, args) = request.split_once(' ').unwrap_or((request, ""));
    let items = || args.split(' ').filter(|a| !a.is_empty()).take(MAX_ITEMS);
    match cmd {
        "g" => {
            let pids: Vec<u32> = items().filter_map(|a| a.parse().ok()).collect();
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
            let owners = process::socket_owners_direct(root);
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
            for zone in rapl::read_zones(root).unwrap_or_default() {
                if plain_word(&zone.id) {
                    push_line(out, &zone.line());
                }
            }
        }
        _ => push_line(out, "X unknown request"),
    }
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
    fn unknown_requests_and_a_denied_client() {
        let root = SysRoot::at("/nonexistent");
        let mut out = Vec::new();
        respond(&root, "rm -rf /", &mut out);
        assert_eq!(out, b"X unknown request\n");
        let mut out = Vec::new();
        serve(&root, false, &b"f\n"[..], &mut out).unwrap();
        assert_eq!(out, b"X denied\n");
        let mut out = Vec::new();
        serve(&root, true, &b"p 1\nq\n"[..], &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "V 1\nN\nE\nX unknown request\nE\n"
        );
    }

    #[test]
    fn a_request_that_never_ends_is_refused() {
        let root = SysRoot::at("/nonexistent");
        let long = vec![b'g'; MAX_LINE as usize + 10];
        let mut out = Vec::new();
        assert!(serve(&root, true, &long[..], &mut out).is_err());
    }
}
