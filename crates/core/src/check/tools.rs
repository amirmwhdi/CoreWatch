//! Running the system's own tools and reading what they print.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long a tool may take. `vmstat` measures for three seconds; one that
/// asks a dead device or driver would never end.
const PATIENCE: Duration = Duration::from_secs(15);

/// What a tool printed, or why it could not run.
pub fn run(program: &str, args: &[&str]) -> Result<String, String> {
    run_for(program, args, PATIENCE)
}

fn run_for(program: &str, args: &[&str], patience: Duration) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("{program} is not installed"),
            _ => format!("{program}: {e}"),
        })?;
    // Read as it comes: a full pipe would stop the tool.
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let Some(status) = wait(&mut child, patience) else {
        // One that hangs in the kernel does not even end when killed: its
        // output, and it, are left behind.
        let _ = child.kill();
        return Err(format!("{program} did not answer"));
    };
    let (out, err) = (
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    );
    if !status.success() {
        let err = String::from_utf8_lossy(&err);
        let first = err.lines().next().unwrap_or("").trim();
        return Err(if first.is_empty() {
            format!("{program} failed")
        } else {
            format!("{program}: {first}")
        });
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Everything a pipe holds, read on a thread of its own.
fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// How the program ended; `None` when it did not in time.
fn wait(child: &mut Child, patience: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + patience;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => return None,
        }
    }
}

/// `Key: value` lines (lscpu, upower, iw), first one of each key.
pub fn fields(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            map.entry(k.trim().to_owned())
                .or_insert_with(|| v.trim().to_owned());
        }
    }
    map
}

/// The leading number of `"85%"`, `"40.1 Wh"`, `"-52 dBm"`, `"5180.0"`.
pub fn number(text: &str) -> Option<f64> {
    let text = text.trim();
    let end = text
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (i == 0 && c == '-')))
        .map_or(text.len(), |(i, _)| i);
    text[..end].parse().ok()
}

/// `free -b`, in bytes. What it calls used is left out: it counts otherwise
/// than total minus available.
#[derive(Debug, Default, PartialEq)]
pub struct Free {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

pub fn parse_free(text: &str) -> Option<Free> {
    let mut free = Free::default();
    let mut seen = false;
    for line in text.lines() {
        let f: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .filter_map(|v| v.parse().ok())
            .collect();
        if line.starts_with("Mem:") && f.len() >= 6 {
            free.total = f[0];
            free.available = f[5];
            seen = true;
        } else if line.starts_with("Swap:") && f.len() >= 2 {
            free.swap_total = f[0];
            free.swap_used = f[1];
        }
    }
    seen.then_some(free)
}

/// `df -B1 --output=target,size,used,avail`: mount point → (size, used, avail).
pub fn parse_df(text: &str) -> HashMap<String, (u64, u64, u64)> {
    let mut map = HashMap::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 {
            continue;
        }
        // The mount point may hold spaces: the numbers are the last three.
        let n = f.len();
        let (Ok(size), Ok(used), Ok(avail)) =
            (f[n - 3].parse(), f[n - 2].parse(), f[n - 1].parse())
        else {
            continue;
        };
        map.insert(f[..n - 3].join(" "), (size, used, avail));
    }
    map
}

/// `sensors -u`: chip (`coretemp-isa-0000`) → input (`temp1_input`) →
/// (feature label, value).
pub type SensorsChip = (String, Vec<(String, String, f64)>);
pub type SensorsDump = Vec<SensorsChip>;

pub fn parse_sensors(text: &str) -> SensorsDump {
    let mut chips: SensorsDump = Vec::new();
    let mut feature = String::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(' ') && !line.contains(':') {
            chips.push((line.trim().to_owned(), Vec::new()));
            feature.clear();
        } else if line.starts_with("Adapter:") {
            continue;
        } else if !line.starts_with(' ') {
            feature = line.trim_end_matches(':').trim().to_owned();
        } else if let (Some((key, value)), Some((_, readings))) =
            (line.trim().split_once(':'), chips.last_mut())
        {
            if let Ok(value) = value.trim().parse() {
                readings.push((feature.clone(), key.trim().to_owned(), value));
            }
        }
    }
    chips
}

/// The hwmon driver of a `sensors` chip name: `coretemp-isa-0000` →
/// `coretemp`.
pub fn sensors_driver(chip: &str) -> &str {
    chip.split('-').next().unwrap_or(chip)
}

/// `ip -s link show dev X`: (mac, rx bytes, tx bytes).
pub fn parse_ip_link(text: &str) -> (Option<String>, Option<u64>, Option<u64>) {
    let mut mac = None;
    let (mut rx, mut tx) = (None, None);
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    for (i, line) in lines.iter().enumerate() {
        if let Some(rest) = line.strip_prefix("link/ether ") {
            mac = rest.split_whitespace().next().map(str::to_owned);
        }
        let next = || {
            lines
                .get(i + 1)
                .and_then(|l| l.split_whitespace().next())
                .and_then(|v| v.parse().ok())
        };
        if line.starts_with("RX:") && rx.is_none() {
            rx = next();
        } else if line.starts_with("TX:") && tx.is_none() {
            tx = next();
        }
    }
    (mac, rx, tx)
}

/// `vmstat 1 N`: the last line's busy share (user + system), 0..=100, and
/// steal.
pub fn parse_vmstat(text: &str) -> Option<(f64, f64)> {
    let header = text.lines().find(|l| l.contains(" us "))?;
    let names: Vec<&str> = header.split_whitespace().collect();
    let last = text.lines().last()?;
    let values: Vec<f64> = last
        .split_whitespace()
        .filter_map(|v| v.parse().ok())
        .collect();
    if values.len() != names.len() {
        return None;
    }
    let get = |name: &str| names.iter().position(|n| *n == name).map(|i| values[i]);
    Some((get("us")? + get("sy")?, get("st").unwrap_or(0.0)))
}

/// `nvidia-smi --query-gpu=... --format=csv,noheader,nounits`: one map per
/// card, by query field.
pub fn parse_nvidia(text: &str, fields: &[&str]) -> Vec<HashMap<String, String>> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            fields
                .iter()
                .zip(line.split(','))
                .map(|(k, v)| ((*k).to_owned(), v.trim().to_owned()))
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_that_hangs_is_given_up_on() {
        let started = Instant::now();
        let hung = run_for("sleep", &["30"], Duration::from_millis(100));
        assert_eq!(hung, Err(String::from("sleep did not answer")));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(run("echo", &["hi"]), Ok(String::from("hi\n")));
        assert!(run("false", &[]).is_err());
        assert_eq!(
            run("no-such-tool-here", &[]),
            Err(String::from("no-such-tool-here is not installed"))
        );
    }

    #[test]
    fn numbers_in_tool_output() {
        assert_eq!(number("85%"), Some(85.0));
        assert_eq!(number("40.1 Wh"), Some(40.1));
        assert_eq!(number("-52 dBm"), Some(-52.0));
        assert_eq!(number("N/A"), None);
    }

    #[test]
    fn free_df_and_vmstat() {
        let free = "               total        used        free      shared  buff/cache   available\nMem:     16000000000  6000000000  2000000000   100000000  8000000000 10000000000\nSwap:     4000000000   100000000  3900000000\n";
        assert_eq!(
            parse_free(free),
            Some(Free {
                total: 16_000_000_000,
                available: 10_000_000_000,
                swap_total: 4_000_000_000,
                swap_used: 100_000_000
            })
        );
        let df = "Mounted on        1B-blocks         Used        Avail\n/              100000  60000  40000\n/media/My Disk  50  10  40\n";
        let df = parse_df(df);
        assert_eq!(df["/"], (100000, 60000, 40000));
        assert_eq!(df["/media/My Disk"], (50, 10, 40));
        let vm = "procs -----------memory---------- ---swap-- -----io---- -system-- -------cpu-------\n r  b   swpd   free   buff  cache   si   so    bi    bo   in   cs us sy id wa st gu\n 1  0      0 100 10 10    0    0     1     2    3    4  5  2 92  1  0  0\n 1  0      0 100 10 10    0    0     1     2    3    4 20  5 74  1  0  0\n";
        assert_eq!(parse_vmstat(vm), Some((25.0, 0.0)));
    }

    #[test]
    fn sensors_and_ip() {
        let s = "coretemp-isa-0000\nAdapter: ISA adapter\nPackage id 0:\n  temp1_input: 45.000\n  temp1_max: 100.000\nCore 0:\n  temp2_input: 43.000\n\nnvme-pci-0100\nAdapter: PCI adapter\nComposite:\n  temp1_input: 38.850\n";
        let chips = parse_sensors(s);
        assert_eq!(chips.len(), 2);
        assert_eq!(sensors_driver(&chips[0].0), "coretemp");
        assert_eq!(
            chips[0].1[0],
            ("Package id 0".into(), "temp1_input".into(), 45.0)
        );
        assert_eq!(chips[1].1[0].2, 38.85);
        let ip = "3: wlp0s20f3: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500\n    link/ether aa:bb:cc:dd:ee:ff brd ff:ff:ff:ff:ff:ff\n    RX:  bytes packets errors dropped  missed   mcast\n      123456     100      0       0       0       0\n    TX:  bytes packets errors dropped carrier collsns\n       7890      50      0       0       0       0\n";
        assert_eq!(
            parse_ip_link(ip),
            (Some("aa:bb:cc:dd:ee:ff".into()), Some(123456), Some(7890))
        );
    }
}
