//! Static CPU facts from `/proc/cpuinfo` and sysfs, and the per-core
//! frequency.
//!
//! x86 names its processor in `model name`. ARM64 kernels name nothing:
//! `/proc/cpuinfo` has only each core's implementer and part numbers, which
//! [`arm_core_name`] turns into a core name (Cortex-A76), and the board's
//! name is in the device tree. RISC-V gives `uarch`, POWER `cpu`.

use crate::SysRoot;
use std::collections::{BTreeMap, HashSet};

/// Facts that do not change while the app runs. Read once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuInfo {
    /// Marketing name, e.g. "AMD Ryzen 7 5800X 8-Core Processor"; on ARM
    /// the cores, e.g. "4 × Cortex-A76 + 4 × Cortex-A55".
    pub model: String,
    /// The board or system on a chip, from the device tree (ARM, RISC-V):
    /// "Raspberry Pi 5 Model B Rev 1.0".
    pub board: Option<String>,
    /// Logical CPUs (threads) listed in cpuinfo.
    pub logical: usize,
    /// Physical cores: from x86's package and core ids, else from sysfs
    /// topology (which threads share a core).
    pub physical: Option<usize>,
    /// The highest frequency a core can reach, in MHz.
    pub max_mhz: Option<u32>,
    /// The guaranteed (base) frequency, in MHz, where the driver gives it
    /// (intel_pstate, amd-pstate).
    pub base_mhz: Option<u32>,
    /// Runs under a hypervisor (cpuinfo's `hypervisor` flag).
    pub virtual_machine: bool,
}

const UNKNOWN_MODEL: &str = "Unknown processor";
const UNKNOWN_CORE: &str = "unknown core";

/// Parse `/proc/cpuinfo`. Never fails: missing fields fall back to defaults.
pub fn parse_cpuinfo(text: &str) -> CpuInfo {
    let mut model: Option<String> = None;
    let mut board: Option<String> = None;
    let mut soc: Option<String> = None;
    let mut logical = 0;
    let mut cores = HashSet::new();
    let mut package: Option<String> = None;
    // ARM: (implementer, part) of each core, in order.
    let mut implementer: Option<u32> = None;
    let mut arm_cores: Vec<(u32, u32)> = Vec::new();
    let mut virtual_machine = false;

    let hex = |v: &str| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "processor" => {
                logical += 1;
                package = None;
            }
            // x86; POWER's "cpu"; RISC-V's "uarch".
            "model name" | "cpu" | "uarch" if model.is_none() && !value.is_empty() => {
                model = Some(match key {
                    "cpu" => value.split(',').next().unwrap_or(value).trim().to_owned(),
                    _ => value.to_owned(),
                });
            }
            // 32-bit ARM and older kernels: the board, or only the chip on
            // it, which comes first in the file and says less.
            "Model" | "machine" if board.is_none() && !value.is_empty() => {
                board = Some(value.to_owned());
            }
            "Hardware" if soc.is_none() && !value.is_empty() => soc = Some(value.to_owned()),
            "CPU implementer" => implementer = hex(value),
            "CPU part" => {
                if let (Some(imp), Some(part)) = (implementer, hex(value)) {
                    arm_cores.push((imp, part));
                }
            }
            "flags" if value.split_ascii_whitespace().any(|f| f == "hypervisor") => {
                virtual_machine = true;
            }
            "physical id" => package = Some(value.to_owned()),
            "core id" => {
                if let Some(p) = &package {
                    cores.insert((p.clone(), value.to_owned()));
                }
            }
            _ => {}
        }
    }

    let model = model.or_else(|| arm_model(&arm_cores));
    let board = board.or(soc);
    CpuInfo {
        model: model
            .or_else(|| board.clone())
            .unwrap_or_else(|| UNKNOWN_MODEL.to_owned()),
        board,
        logical,
        physical: (!cores.is_empty()).then_some(cores.len()),
        max_mhz: None,
        base_mhz: None,
        virtual_machine,
    }
}

/// "4 × Cortex-A76 + 4 × Cortex-A55", biggest cores first as the kernel
/// lists them last; `None` when no core is known. One that is newer than
/// [`arm_core_name`] is counted as "unknown core" beside those that are.
fn arm_model(cores: &[(u32, u32)]) -> Option<String> {
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (i, (imp, part)) in cores.iter().enumerate() {
        let name = arm_core_name(*imp, *part).unwrap_or_else(|| UNKNOWN_CORE.to_owned());
        counts.entry(name).or_insert((0, i)).0 += 1;
    }
    if counts.keys().all(|name| name == UNKNOWN_CORE) {
        return None;
    }
    let mut list: Vec<(String, (usize, usize))> = counts.into_iter().collect();
    // The kernel lists little cores first: the last-listed first here.
    list.sort_by_key(|(_, (_, first))| std::cmp::Reverse(*first));
    let parts: Vec<String> = list
        .into_iter()
        .map(|(name, (n, _))| {
            if n > 1 {
                format!("{n} × {name}")
            } else {
                name
            }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" + "))
}

/// The name of an ARM core from its implementer and part numbers (the
/// Linux kernel's `arch/arm64/include/asm/cputype.h` and lscpu's table).
pub fn arm_core_name(implementer: u32, part: u32) -> Option<String> {
    let name = match (implementer, part) {
        (0x41, 0xb02) => "ARM11 MPCore",
        (0x41, 0xc05) => "Cortex-A5",
        (0x41, 0xc07) => "Cortex-A7",
        (0x41, 0xc08) => "Cortex-A8",
        (0x41, 0xc09) => "Cortex-A9",
        (0x41, 0xc0d) => "Cortex-A12",
        (0x41, 0xc0f) => "Cortex-A15",
        (0x41, 0xc0e) => "Cortex-A17",
        (0x41, 0xd01) => "Cortex-A32",
        (0x41, 0xd02) => "Cortex-A34",
        (0x41, 0xd03) => "Cortex-A53",
        (0x41, 0xd04) => "Cortex-A35",
        (0x41, 0xd05) => "Cortex-A55",
        (0x41, 0xd06) => "Cortex-A65",
        (0x41, 0xd07) => "Cortex-A57",
        (0x41, 0xd08) => "Cortex-A72",
        (0x41, 0xd09) => "Cortex-A73",
        (0x41, 0xd0a) => "Cortex-A75",
        (0x41, 0xd0b) => "Cortex-A76",
        (0x41, 0xd0c) => "Neoverse-N1",
        (0x41, 0xd0d) => "Cortex-A77",
        (0x41, 0xd0e) => "Cortex-A76AE",
        (0x41, 0xd40) => "Neoverse-V1",
        (0x41, 0xd41) => "Cortex-A78",
        (0x41, 0xd42) => "Cortex-A78AE",
        (0x41, 0xd43) => "Cortex-A65AE",
        (0x41, 0xd44) => "Cortex-X1",
        (0x41, 0xd46) => "Cortex-A510",
        (0x41, 0xd47) => "Cortex-A710",
        (0x41, 0xd48) => "Cortex-X2",
        (0x41, 0xd49) => "Neoverse-N2",
        (0x41, 0xd4a) => "Neoverse-E1",
        (0x41, 0xd4b) => "Cortex-A78C",
        (0x41, 0xd4c) => "Cortex-X1C",
        (0x41, 0xd4d) => "Cortex-A715",
        (0x41, 0xd4e) => "Cortex-X3",
        (0x41, 0xd4f) => "Neoverse-V2",
        (0x41, 0xd80) => "Cortex-A520",
        (0x41, 0xd81) => "Cortex-A720",
        (0x41, 0xd82) => "Cortex-X4",
        (0x41, 0xd83) => "Neoverse-V3AE",
        (0x41, 0xd84) => "Neoverse-V3",
        (0x41, 0xd85) => "Cortex-X925",
        (0x41, 0xd87) => "Cortex-A725",
        (0x41, 0xd88) => "Cortex-A520AE",
        (0x41, 0xd89) => "Cortex-A720AE",
        (0x41, 0xd8a) => "C1-Nano",
        (0x41, 0xd8b) => "C1-Pro",
        (0x41, 0xd8c) => "C1-Ultra",
        (0x41, 0xd8e) => "Neoverse-N3",
        (0x41, 0xd90) => "C1-Premium",
        (0x42, 0x516) => "Broadcom Vulcan",
        (0x43, 0x0af) => "ThunderX2",
        (0x46, 0x001) => "Fujitsu A64FX",
        (0x48, 0xd01) => "HiSilicon TaiShan v110",
        (0x4e, 0x004) => "NVIDIA Carmel",
        (0x51, 0x001) => "Qualcomm Oryon",
        (0x51, 0x800) => "Kryo 2xx Gold",
        (0x51, 0x801) => "Kryo 2xx Silver",
        (0x51, 0x802) => "Kryo 3xx Gold",
        (0x51, 0x803) => "Kryo 3xx Silver",
        (0x51, 0x804) => "Kryo 4xx Gold",
        (0x51, 0x805) => "Kryo 4xx Silver",
        (0x61, 0x022 | 0x024 | 0x028) => "Apple M1 Icestorm",
        (0x61, 0x023 | 0x025 | 0x029) => "Apple M1 Firestorm",
        (0x61, 0x032 | 0x034 | 0x038) => "Apple M2 Blizzard",
        (0x61, 0x033 | 0x035 | 0x039) => "Apple M2 Avalanche",
        (0xc0, 0xac3) => "AmpereOne",
        _ => return None,
    };
    Some(String::from(name))
}

/// Read the processor facts: `/proc/cpuinfo`, then what it lacks from
/// sysfs (the device tree's board name, the cores from the topology, the
/// frequency range).
pub fn read_info(root: &SysRoot, cpu_ids: &[usize]) -> Result<CpuInfo, crate::CollectError> {
    let mut info = parse_cpuinfo(&root.read_proc("cpuinfo")?);
    // The device tree names the board on ARM and RISC-V (NUL-terminated).
    if let Ok(model) = root.read_sys("firmware/devicetree/base/model") {
        let model = model.trim_end_matches('\0').trim().to_owned();
        if !model.is_empty() {
            if info.model == UNKNOWN_MODEL || info.board.as_deref() == Some(info.model.as_str()) {
                info.model = model.clone();
            }
            info.board = Some(model);
        }
    }
    // A core is a set of threads that share it (`core_cpus_list`, older
    // kernels `thread_siblings_list`): count the sets.
    if info.physical.is_none() {
        let sets: HashSet<String> = cpu_ids
            .iter()
            .filter_map(|id| {
                let topo = format!("devices/system/cpu/cpu{id}/topology");
                root.read_sys(&format!("{topo}/core_cpus_list"))
                    .or_else(|_| root.read_sys(&format!("{topo}/thread_siblings_list")))
                    .ok()
                    .map(|s| s.trim().to_owned())
            })
            .collect();
        if !sets.is_empty() {
            info.physical = Some(sets.len());
        }
    }
    let khz = |id: usize, file: &str| {
        root.read_sys(&format!("devices/system/cpu/cpu{id}/cpufreq/{file}"))
            .ok()
            .and_then(|t| t.trim().parse::<u32>().ok())
            .filter(|k| *k > 0)
    };
    info.max_mhz = cpu_ids
        .iter()
        .filter_map(|id| khz(*id, "cpuinfo_max_freq"))
        .max()
        .map(|k| k / 1000);
    info.base_mhz = cpu_ids
        .iter()
        .filter_map(|id| khz(*id, "base_frequency"))
        .max()
        .map(|k| k / 1000);
    Ok(info)
}

/// Current frequency of logical core `id` in MHz, if the kernel exposes it.
/// Missing in most VMs and on some ARM boards: [`cpuinfo_mhz`] stands in.
///
/// The clock the core really ran at, measured by the processor over the
/// last moment it worked (`cpuinfo_avg_freq`, Linux 6.14 and newer; what
/// `/proc/cpuinfo` and turbostat show), when the kernel has it. Otherwise
/// `scaling_cur_freq`, which on Intel processors since Linux 6.13 is the
/// clock the driver last asked for, often far below the real one.
pub fn read_freq_mhz(root: &SysRoot, id: usize) -> Option<u32> {
    let dir = format!("devices/system/cpu/cpu{id}/cpufreq");
    ["cpuinfo_avg_freq", "scaling_cur_freq"]
        .iter()
        .find_map(|f| {
            // An idle core has no measurement: the file answers with an
            // error, and the requested clock stands in.
            root.read_sys(&format!("{dir}/{f}"))
                .ok()?
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|&k| k > 0)
        })
        .map(|k| k / 1000)
}

/// Each logical CPU's `cpu MHz` from `/proc/cpuinfo`, by its number: what
/// x86 virtual machines report without cpufreq.
pub fn cpuinfo_mhz(text: &str) -> BTreeMap<usize, u32> {
    let mut out = BTreeMap::new();
    let mut current = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "processor" => current = value.trim().parse().ok(),
            "cpu MHz" => {
                if let (Some(id), Ok(mhz)) = (current, value.trim().parse::<f32>()) {
                    if mhz > 0.0 {
                        out.insert(id, mhz.round() as u32);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const X86_SMT: &str = "\
processor\t: 0
model name\t: Test CPU 9000
physical id\t: 0
core id\t\t: 0

processor\t: 1
model name\t: Test CPU 9000
physical id\t: 0
core id\t\t: 1

processor\t: 2
model name\t: Test CPU 9000
physical id\t: 0
core id\t\t: 0

processor\t: 3
model name\t: Test CPU 9000
physical id\t: 0
core id\t\t: 1
";

    const ARM: &str = "\
processor\t: 0
BogoMIPS\t: 108.00
CPU implementer\t: 0x41

processor\t: 1
BogoMIPS\t: 108.00
CPU implementer\t: 0x41

Hardware\t: BCM2835
Model\t\t: Raspberry Pi 4 Model B Rev 1.4
";

    #[test]
    fn x86_with_hyperthreading() {
        let info = parse_cpuinfo(X86_SMT);
        assert_eq!(info.model, "Test CPU 9000");
        assert_eq!(info.logical, 4);
        assert_eq!(info.physical, Some(2));
    }

    #[test]
    fn arm_without_model_name() {
        let info = parse_cpuinfo(ARM);
        // A Raspberry Pi 4 without part numbers: the board, not the family
        // of its chip.
        assert_eq!(info.model, "Raspberry Pi 4 Model B Rev 1.4");
        assert_eq!(
            info.board.as_deref(),
            Some("Raspberry Pi 4 Model B Rev 1.4")
        );
        assert_eq!(info.logical, 2);
        assert_eq!(info.physical, None);
    }

    #[test]
    fn arm64_cores_from_their_part_numbers() {
        let mut text = String::new();
        for (i, part) in ["0xd05", "0xd05", "0xd0b", "0xd0b"].iter().enumerate() {
            text.push_str(&format!(
                "processor\t: {i}\nCPU implementer\t: 0x41\nCPU part\t: {part}\n\n"
            ));
        }
        let info = parse_cpuinfo(&text);
        assert_eq!(info.model, "2 × Cortex-A76 + 2 × Cortex-A55");
        assert_eq!(
            arm_core_name(0x51, 0x001).as_deref(),
            Some("Qualcomm Oryon")
        );
    }

    #[test]
    fn a_core_newer_than_the_table_does_not_hide_the_others() {
        let core =
            |part: &str| format!("processor\t: 0\nCPU implementer\t: 0x41\nCPU part\t: {part}\n\n");
        let info = parse_cpuinfo(&(core("0xd05") + &core("0xfff") + &core("0xfff")));
        assert_eq!(info.model, "2 × unknown core + Cortex-A55");
        assert_eq!(parse_cpuinfo(&core("0xfff")).model, UNKNOWN_MODEL);
    }

    #[test]
    fn power_and_risc_v_name_their_cores() {
        let power = parse_cpuinfo("processor\t: 0\ncpu\t\t: POWER9, altivec supported\n");
        assert_eq!(power.model, "POWER9");
        let riscv = parse_cpuinfo("processor\t: 0\nisa\t: rv64imafdc\nuarch\t: sifive,u74-mc\n");
        assert_eq!(riscv.model, "sifive,u74-mc");
    }

    #[test]
    fn virtual_machines_give_cpu_mhz() {
        let mhz = cpuinfo_mhz(
            "processor\t: 0\ncpu MHz\t\t: 2994.374\n\nprocessor\t: 1\ncpu MHz\t\t: 3000.0\n",
        );
        assert_eq!(mhz.get(&0), Some(&2994));
        assert_eq!(mhz.get(&1), Some(&3000));
    }

    #[test]
    fn empty_input_falls_back() {
        let info = parse_cpuinfo("");
        assert_eq!(info.model, UNKNOWN_MODEL);
        assert_eq!(info.logical, 0);
    }
}
