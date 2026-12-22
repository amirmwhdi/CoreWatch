//! NVIDIA's management library (NVML), for the proprietary driver.
//!
//! The proprietary driver puts nothing about load, memory, clocks or
//! temperature in sysfs; `nvidia-smi` and every monitor read them through
//! `libnvidia-ml.so.1`, which comes with the driver (and with the NVIDIA GL
//! extension inside Flatpak). It is opened at run time, so TuxVitals neither
//! links to it nor needs it on other machines.
//!
//! The collector talks to NVML through [`NvmlLibrary`] and [`NvmlSession`],
//! so the tests can stand in for a card that is not there.

use super::pcie_meter::PcieMeter;
use super::reading::{Fan, PcieLink, Reading, Specs, Temp, Throttle};
use super::EngineClass;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::time::{Duration, Instant};

type Device = *mut c_void;
type Ret = c_int;
const SUCCESS: Ret = 0;
const ERROR_NOT_FOUND: Ret = 6;
const ERROR_INSUFFICIENT_SIZE: Ret = 7;
const ERROR_GPU_IS_LOST: Ret = 15;
const ERROR_RESET_REQUIRED: Ret = 16;
const ERROR_LIB_RM_VERSION_MISMATCH: Ret = 18;
const CLOCK_GRAPHICS: c_int = 0;
const CLOCK_MEM: c_int = 2;
const TEMPERATURE_GPU: c_int = 0;
/// How long the processes' last use stands when the driver has no newer
/// samples: it takes one about every second, not always between two ticks.
const HOLD_USE: Duration = Duration::from_secs(2);
/// `NVML_VALUE_NOT_AVAILABLE` in a 64-bit field.
const NOT_AVAILABLE: u64 = u64::MAX;

/// One process on one card, as NVML sees it: for every user, without root.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NvmlProcess {
    pub pid: u32,
    /// Busy share per kind of engine since the last call, 0.0..=1.0.
    pub engines: Vec<(EngineClass, f32)>,
    /// Bytes of video memory; `None` when the driver does not say.
    pub memory: Option<u64>,
}

/// Why NVML could not be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvmlUnavailable {
    /// No `libnvidia-ml.so.1`, or one too old for the calls TuxVitals needs.
    Missing,
    /// The driver was updated and the old one still runs: a restart is
    /// needed before the library and the driver match again.
    VersionMismatch,
    /// Any other failure to start.
    Failed,
}

/// Opens NVML; [`SystemNvml`] for the real library.
pub trait NvmlLibrary: Send {
    fn open(&self) -> Result<Box<dyn NvmlSession>, NvmlUnavailable>;
}

/// An open NVML. Dropping it shuts NVML down.
pub trait NvmlSession: Send {
    /// A handle for the card at PCI address `slot` (`"0000:01:00.0"`).
    fn device(&mut self, slot: &str) -> Option<usize>;
    fn name(&self, device: usize) -> Option<String>;
    /// Everything the card reports now. Unsupported values stay `None`.
    fn read(&self, device: usize) -> Reading;
    /// Every process on the card: its engine use since `since` (µs, NVML's
    /// clock; 0 for everything it still has) and its memory, and the newest
    /// sample's time for the next call.
    fn processes(&self, device: usize, since: u64) -> (Vec<NvmlProcess>, u64);
    /// What does not change: versions, limits, the MIG instances.
    fn specs(&self, _device: usize) -> Specs {
        Specs::default()
    }
}

/// The driver's own `libnvidia-ml.so.1`.
pub struct SystemNvml;

impl NvmlLibrary for SystemNvml {
    fn open(&self) -> Result<Box<dyn NvmlSession>, NvmlUnavailable> {
        let nvml = Nvml::open()?;
        Ok(Box::new(Session {
            devices: Vec::new(),
            pcie: nvml.pcie_meter(),
            used: RefCell::default(),
            nvml,
        }))
    }
}

struct Session {
    devices: Vec<Device>,
    /// What each card's processes last did, and when that was read.
    used: RefCell<HashMap<usize, (Instant, Vec<NvmlProcess>)>>,
    // Dropped in this order: the meter's thread calls NVML, and ends before
    // NVML is shut down.
    pcie: Option<PcieMeter>,
    nvml: Nvml,
}

// SAFETY: NVML is thread-safe; the handles are used from the sampler thread
// and the PCIe meter's, and only while `nvml` lives.
unsafe impl Send for Session {}

impl NvmlSession for Session {
    fn device(&mut self, slot: &str) -> Option<usize> {
        let device = self.nvml.device(slot)?;
        self.devices.push(device);
        Some(self.devices.len() - 1)
    }

    fn name(&self, device: usize) -> Option<String> {
        self.nvml.name(*self.devices.get(device)?)
    }

    fn read(&self, device: usize) -> Reading {
        match self.devices.get(device) {
            Some(d) => {
                let mut reading = self.nvml.read(*d);
                if !reading.lost {
                    reading.pcie_rx_tx = self.pcie.as_ref().and_then(|m| m.read(*d as usize));
                }
                reading
            }
            None => Reading::default(),
        }
    }

    fn specs(&self, device: usize) -> Specs {
        match self.devices.get(device) {
            Some(d) => self.nvml.specs(*d),
            None => Specs::default(),
        }
    }

    fn processes(&self, device: usize, since: u64) -> (Vec<NvmlProcess>, u64) {
        let Some(&d) = self.devices.get(device) else {
            return (Vec::new(), since);
        };
        let (mut list, newest) = match self.nvml.process_usage(d, since) {
            Some((list, newest)) => {
                self.used
                    .borrow_mut()
                    .insert(device, (Instant::now(), list.clone()));
                (list, newest)
            }
            // Nothing newer: what they did last, for a moment.
            None => {
                let used = self.used.borrow();
                let held = used.get(&device).filter(|(at, _)| at.elapsed() < HOLD_USE);
                (held.map(|(_, l)| l.clone()).unwrap_or_default(), since)
            }
        };
        for (pid, memory) in self.nvml.process_memory(d) {
            match list.iter_mut().find(|p| p.pid == pid) {
                Some(p) => p.memory = Some(p.memory.unwrap_or(0).max(memory)),
                None => list.push(NvmlProcess {
                    pid,
                    engines: Vec::new(),
                    memory: Some(memory),
                }),
            }
        }
        (list, newest)
    }
}

type ProcessListFn = unsafe extern "C" fn(Device, *mut c_uint, *mut ProcessInfo) -> Ret;

#[allow(non_snake_case, reason = "the names of the library's own functions")]
struct Api {
    nvmlShutdown: unsafe extern "C" fn() -> Ret,
    nvmlDeviceGetHandleByPciBusId_v2: unsafe extern "C" fn(*const c_char, *mut Device) -> Ret,
    nvmlDeviceGetName: unsafe extern "C" fn(Device, *mut c_char, c_uint) -> Ret,
    nvmlDeviceGetUtilizationRates: unsafe extern "C" fn(Device, *mut [c_uint; 2]) -> Ret,
    nvmlDeviceGetMemoryInfo: unsafe extern "C" fn(Device, *mut [u64; 3]) -> Ret,
    nvmlDeviceGetClockInfo: unsafe extern "C" fn(Device, c_int, *mut c_uint) -> Ret,
    nvmlDeviceGetMaxClockInfo: unsafe extern "C" fn(Device, c_int, *mut c_uint) -> Ret,
    nvmlDeviceGetTemperature: unsafe extern "C" fn(Device, c_int, *mut c_uint) -> Ret,
    nvmlDeviceGetPowerUsage: unsafe extern "C" fn(Device, *mut c_uint) -> Ret,
    nvmlDeviceGetEnforcedPowerLimit: unsafe extern "C" fn(Device, *mut c_uint) -> Ret,
    nvmlDeviceGetFanSpeed: unsafe extern "C" fn(Device, *mut c_uint) -> Ret,
    /// The optional calls below are missing from older drivers; only what
    /// they give is missing then.
    nvmlDeviceGetProcessUtilization:
        Option<unsafe extern "C" fn(Device, *mut ProcessSample, *mut c_uint, u64) -> Ret>,
    /// `nvmlDeviceGetComputeRunningProcesses_v3`, or `_v2` on older
    /// drivers: both fill the same struct.
    compute_processes: Option<ProcessListFn>,
    graphics_processes: Option<ProcessListFn>,
    nvmlSystemGetDriverVersion: Option<unsafe extern "C" fn(*mut c_char, c_uint) -> Ret>,
    nvmlDeviceGetVbiosVersion: Option<StringFn>,
    nvmlDeviceGetEncoderUtilization: Option<UtilFn>,
    nvmlDeviceGetDecoderUtilization: Option<UtilFn>,
    nvmlDeviceGetCurrPcieLinkGeneration: Option<U32Fn>,
    nvmlDeviceGetCurrPcieLinkWidth: Option<U32Fn>,
    nvmlDeviceGetMaxPcieLinkGeneration: Option<U32Fn>,
    nvmlDeviceGetMaxPcieLinkWidth: Option<U32Fn>,
    nvmlDeviceGetPcieThroughput: Option<unsafe extern "C" fn(Device, c_int, *mut c_uint) -> Ret>,
    /// `nvmlDeviceGetCurrentClocksEventReasons`, or its older name
    /// `nvmlDeviceGetCurrentClocksThrottleReasons`.
    clock_event_reasons: Option<unsafe extern "C" fn(Device, *mut u64) -> Ret>,
    nvmlDeviceGetPerformanceState: Option<U32Fn>,
    nvmlDeviceGetTemperatureThreshold:
        Option<unsafe extern "C" fn(Device, c_int, *mut c_uint) -> Ret>,
    nvmlDeviceGetNumFans: Option<U32Fn>,
    nvmlDeviceGetFanSpeed_v2: Option<unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> Ret>,
    nvmlDeviceGetPowerManagementLimitConstraints:
        Option<unsafe extern "C" fn(Device, *mut c_uint, *mut c_uint) -> Ret>,
    nvmlDeviceGetTotalEnergyConsumption: Option<unsafe extern "C" fn(Device, *mut u64) -> Ret>,
    nvmlDeviceGetMigMode: Option<unsafe extern "C" fn(Device, *mut c_uint, *mut c_uint) -> Ret>,
    nvmlDeviceGetMaxMigDeviceCount: Option<U32Fn>,
    nvmlDeviceGetMigDeviceHandleByIndex:
        Option<unsafe extern "C" fn(Device, c_uint, *mut Device) -> Ret>,
}

type U32Fn = unsafe extern "C" fn(Device, *mut c_uint) -> Ret;
type UtilFn = unsafe extern "C" fn(Device, *mut c_uint, *mut c_uint) -> Ret;
type StringFn = unsafe extern "C" fn(Device, *mut c_char, c_uint) -> Ret;

// `nvmlClocksEventReason*` bits.
const REASON_GPU_IDLE: u64 = 0x1;
const REASON_SW_POWER_CAP: u64 = 0x4;
const REASON_HW_SLOWDOWN: u64 = 0x8;
const REASON_SW_THERMAL: u64 = 0x20;
const REASON_HW_THERMAL: u64 = 0x40;
const REASON_HW_POWER_BRAKE: u64 = 0x80;
// `nvmlTemperatureThresholds_t`.
const THRESHOLD_SHUTDOWN: c_int = 0;
const THRESHOLD_SLOWDOWN: c_int = 1;
// `nvmlPcieUtilCounter_t`.
const PCIE_TX: c_int = 0;
const PCIE_RX: c_int = 1;
/// `NVML_PSTATE_UNKNOWN`.
const PSTATE_UNKNOWN: c_uint = 32;

/// `nvmlProcessUtilizationSample_t`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessSample {
    pid: c_uint,
    time_stamp: u64,
    sm_util: c_uint,
    mem_util: c_uint,
    enc_util: c_uint,
    dec_util: c_uint,
}

/// `nvmlProcessInfo_t` (`nvmlProcessInfo_v2_t`), for the `_v3` and `_v2`
/// calls.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessInfo {
    pid: c_uint,
    used_gpu_memory: u64,
    gpu_instance_id: c_uint,
    compute_instance_id: c_uint,
}

/// An initialized NVML. Dropping it shuts NVML down and closes the library.
struct Nvml {
    lib: *mut c_void,
    api: Api,
}

impl Nvml {
    #[allow(
        clippy::missing_transmute_annotations,
        reason = "each symbol's type comes from the `Api` field it is stored in"
    )]
    fn open() -> Result<Self, NvmlUnavailable> {
        // SAFETY: dlopen with a constant, NUL-terminated name.
        let lib = unsafe { libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_NOW) };
        if lib.is_null() {
            return Err(NvmlUnavailable::Missing);
        }
        // SAFETY: each symbol is cast to the signature NVML documents for it.
        let api = unsafe {
            macro_rules! sym {
                ($name:literal) => {{
                    let ptr = libc::dlsym(lib, concat!($name, "\0").as_ptr().cast());
                    if ptr.is_null() {
                        libc::dlclose(lib);
                        return Err(NvmlUnavailable::Missing);
                    }
                    std::mem::transmute::<*mut c_void, _>(ptr)
                }};
            }
            macro_rules! optional {
                ($name:literal) => {{
                    let ptr = libc::dlsym(lib, concat!($name, "\0").as_ptr().cast());
                    (!ptr.is_null()).then(|| std::mem::transmute::<*mut c_void, _>(ptr))
                }};
            }
            // Every symbol is looked up before NVML is initialized: a symbol
            // missing after a successful init would close the library
            // without the matching nvmlShutdown.
            let init: unsafe extern "C" fn() -> Ret = sym!("nvmlInit_v2");
            let api = Api {
                nvmlShutdown: sym!("nvmlShutdown"),
                nvmlDeviceGetHandleByPciBusId_v2: sym!("nvmlDeviceGetHandleByPciBusId_v2"),
                nvmlDeviceGetName: sym!("nvmlDeviceGetName"),
                nvmlDeviceGetUtilizationRates: sym!("nvmlDeviceGetUtilizationRates"),
                nvmlDeviceGetMemoryInfo: sym!("nvmlDeviceGetMemoryInfo"),
                nvmlDeviceGetClockInfo: sym!("nvmlDeviceGetClockInfo"),
                nvmlDeviceGetMaxClockInfo: sym!("nvmlDeviceGetMaxClockInfo"),
                nvmlDeviceGetTemperature: sym!("nvmlDeviceGetTemperature"),
                nvmlDeviceGetPowerUsage: sym!("nvmlDeviceGetPowerUsage"),
                nvmlDeviceGetEnforcedPowerLimit: sym!("nvmlDeviceGetEnforcedPowerLimit"),
                nvmlDeviceGetFanSpeed: sym!("nvmlDeviceGetFanSpeed"),
                nvmlDeviceGetProcessUtilization: optional!("nvmlDeviceGetProcessUtilization"),
                compute_processes: optional!("nvmlDeviceGetComputeRunningProcesses_v3")
                    .or(optional!("nvmlDeviceGetComputeRunningProcesses_v2")),
                graphics_processes: optional!("nvmlDeviceGetGraphicsRunningProcesses_v3")
                    .or(optional!("nvmlDeviceGetGraphicsRunningProcesses_v2")),
                nvmlSystemGetDriverVersion: optional!("nvmlSystemGetDriverVersion"),
                nvmlDeviceGetVbiosVersion: optional!("nvmlDeviceGetVbiosVersion"),
                nvmlDeviceGetEncoderUtilization: optional!("nvmlDeviceGetEncoderUtilization"),
                nvmlDeviceGetDecoderUtilization: optional!("nvmlDeviceGetDecoderUtilization"),
                nvmlDeviceGetCurrPcieLinkGeneration: optional!(
                    "nvmlDeviceGetCurrPcieLinkGeneration"
                ),
                nvmlDeviceGetCurrPcieLinkWidth: optional!("nvmlDeviceGetCurrPcieLinkWidth"),
                nvmlDeviceGetMaxPcieLinkGeneration: optional!("nvmlDeviceGetMaxPcieLinkGeneration"),
                nvmlDeviceGetMaxPcieLinkWidth: optional!("nvmlDeviceGetMaxPcieLinkWidth"),
                nvmlDeviceGetPcieThroughput: optional!("nvmlDeviceGetPcieThroughput"),
                clock_event_reasons: optional!("nvmlDeviceGetCurrentClocksEventReasons")
                    .or(optional!("nvmlDeviceGetCurrentClocksThrottleReasons")),
                nvmlDeviceGetPerformanceState: optional!("nvmlDeviceGetPerformanceState"),
                nvmlDeviceGetTemperatureThreshold: optional!("nvmlDeviceGetTemperatureThreshold"),
                nvmlDeviceGetNumFans: optional!("nvmlDeviceGetNumFans"),
                nvmlDeviceGetFanSpeed_v2: optional!("nvmlDeviceGetFanSpeed_v2"),
                nvmlDeviceGetPowerManagementLimitConstraints: optional!(
                    "nvmlDeviceGetPowerManagementLimitConstraints"
                ),
                nvmlDeviceGetTotalEnergyConsumption: optional!(
                    "nvmlDeviceGetTotalEnergyConsumption"
                ),
                nvmlDeviceGetMigMode: optional!("nvmlDeviceGetMigMode"),
                nvmlDeviceGetMaxMigDeviceCount: optional!("nvmlDeviceGetMaxMigDeviceCount"),
                nvmlDeviceGetMigDeviceHandleByIndex: optional!(
                    "nvmlDeviceGetMigDeviceHandleByIndex"
                ),
            };
            match init() {
                SUCCESS => {}
                code => {
                    libc::dlclose(lib);
                    return Err(if code == ERROR_LIB_RM_VERSION_MISMATCH {
                        NvmlUnavailable::VersionMismatch
                    } else {
                        NvmlUnavailable::Failed
                    });
                }
            }
            api
        };
        Ok(Self { lib, api })
    }

    fn device(&self, slot: &str) -> Option<Device> {
        let slot = CString::new(slot).ok()?;
        let mut device: Device = std::ptr::null_mut();
        // SAFETY: valid C string and out pointer.
        let ret =
            unsafe { (self.api.nvmlDeviceGetHandleByPciBusId_v2)(slot.as_ptr(), &mut device) };
        (ret == SUCCESS && !device.is_null()).then_some(device)
    }

    fn name(&self, device: Device) -> Option<String> {
        let mut buf = [0 as c_char; 96];
        // SAFETY: the buffer length is passed along.
        let ret =
            unsafe { (self.api.nvmlDeviceGetName)(device, buf.as_mut_ptr(), buf.len() as c_uint) };
        if ret != SUCCESS {
            return None;
        }
        // SAFETY: NVML NUL-terminates within the given length.
        let name = unsafe { CStr::from_ptr(buf.as_ptr()) };
        Some(name.to_string_lossy().trim().to_owned())
    }

    #[allow(
        clippy::undocumented_unsafe_blocks,
        reason = "one comment below covers every call"
    )]
    fn read(&self, d: Device) -> Reading {
        let api = &self.api;
        let u32_of = |f: &dyn Fn(*mut c_uint) -> Ret| {
            let mut value: c_uint = 0;
            (f(&mut value) == SUCCESS).then_some(value)
        };
        // SAFETY (all calls below): a valid device handle and out pointers.
        let optional = |f: Option<U32Fn>| f.and_then(|f| u32_of(&|v| unsafe { f(d, v) }));
        let mut util = [0 as c_uint; 2];
        let util_ret = unsafe { (api.nvmlDeviceGetUtilizationRates)(d, &mut util) };
        if util_ret == ERROR_GPU_IS_LOST || util_ret == ERROR_RESET_REQUIRED {
            return Reading {
                lost: true,
                ..Reading::default()
            };
        }
        let share = |pct: c_uint| (pct as f32 / 100.0).clamp(0.0, 1.0);
        let usage = (util_ret == SUCCESS).then(|| share(util[0]));
        let utilization = |f: Option<UtilFn>| {
            let f = f?;
            let (mut value, mut period) = (0, 0);
            (unsafe { f(d, &mut value, &mut period) } == SUCCESS).then(|| share(value))
        };
        let mut engines = Vec::new();
        if let Some(u) = usage {
            engines.push((EngineClass::Render3d, u));
        }
        if let Some(u) = utilization(api.nvmlDeviceGetEncoderUtilization) {
            engines.push((EngineClass::VideoEncode, u));
        }
        if let Some(u) = utilization(api.nvmlDeviceGetDecoderUtilization) {
            engines.push((EngineClass::VideoDecode, u));
        }
        let mut mem = [0u64; 3]; // total, free, used
        let mem_ok = unsafe { (api.nvmlDeviceGetMemoryInfo)(d, &mut mem) } == SUCCESS;
        let clock = |kind| u32_of(&|v| unsafe { (api.nvmlDeviceGetClockInfo)(d, kind, v) });
        let max_clock = |kind| u32_of(&|v| unsafe { (api.nvmlDeviceGetMaxClockInfo)(d, kind, v) });
        let threshold = |kind| {
            let f = api.nvmlDeviceGetTemperatureThreshold?;
            u32_of(&|v| unsafe { f(d, kind, v) }).map(|c| c as f32)
        };
        let temps = u32_of(&|v| unsafe { (api.nvmlDeviceGetTemperature)(d, TEMPERATURE_GPU, v) })
            .map(|c| Temp {
                label: String::new(),
                celsius: c as f32,
                crit: threshold(THRESHOLD_SLOWDOWN),
                emergency: threshold(THRESHOLD_SHUTDOWN),
            })
            .into_iter()
            .collect();
        let fans = match (api.nvmlDeviceGetNumFans, api.nvmlDeviceGetFanSpeed_v2) {
            (Some(count), Some(speed)) => {
                let n = u32_of(&|v| unsafe { count(d, v) }).unwrap_or(0);
                (0..n)
                    .map(|fan| Fan {
                        rpm: None,
                        percent: u32_of(&|v| unsafe { speed(d, fan, v) }).map(share),
                    })
                    .collect()
            }
            _ => u32_of(&|v| unsafe { (api.nvmlDeviceGetFanSpeed)(d, v) })
                .map(|p| Fan {
                    rpm: None,
                    percent: Some(share(p)),
                })
                .into_iter()
                .collect(),
        };
        let throttle = api.clock_event_reasons.and_then(|f| {
            let mut bits = 0u64;
            (unsafe { f(d, &mut bits) } == SUCCESS).then(|| throttle_reasons(bits))
        });
        let pcie = match (
            optional(api.nvmlDeviceGetCurrPcieLinkGeneration),
            optional(api.nvmlDeviceGetCurrPcieLinkWidth),
        ) {
            (Some(g), Some(w)) if g > 0 && w > 0 => Some(PcieLink {
                generation: g.min(u8::MAX as u32) as u8,
                width: w.min(u8::MAX as u32) as u8,
            }),
            _ => None,
        };
        let energy_j = api.nvmlDeviceGetTotalEnergyConsumption.and_then(|f| {
            let mut mj = 0u64;
            (unsafe { f(d, &mut mj) } == SUCCESS).then(|| mj as f64 / 1000.0)
        });
        Reading {
            usage,
            engines,
            vram_used: mem_ok.then_some(mem[2]),
            vram_total: mem_ok.then_some(mem[0]).filter(|t| *t > 0),
            gtt_used: None,
            memory_busy: (util_ret == SUCCESS).then(|| share(util[1])),
            freq_mhz: clock(CLOCK_GRAPHICS),
            max_freq_mhz: max_clock(CLOCK_GRAPHICS).filter(|m| *m > 0),
            mem_freq_mhz: clock(CLOCK_MEM),
            mem_max_freq_mhz: max_clock(CLOCK_MEM).filter(|m| *m > 0),
            temps,
            power_w: u32_of(&|v| unsafe { (api.nvmlDeviceGetPowerUsage)(d, v) })
                .map(|mw| mw as f32 / 1000.0),
            power_cap_w: u32_of(&|v| unsafe { (api.nvmlDeviceGetEnforcedPowerLimit)(d, v) })
                .map(|mw| mw as f32 / 1000.0)
                .filter(|w| *w > 0.0),
            energy_j,
            fans,
            voltage_mv: None,
            throttle,
            perf_state: optional(api.nvmlDeviceGetPerformanceState)
                .filter(|p| *p != PSTATE_UNKNOWN),
            pcie,
            // Measured apart: it takes a while ([`PcieMeter`]).
            pcie_rx_tx: None,
            lost: false,
        }
    }

    /// Measures PCIe traffic; `None` when the driver is too old for it.
    fn pcie_meter(&self) -> Option<PcieMeter> {
        let get = self.api.nvmlDeviceGetPcieThroughput?;
        Some(PcieMeter::new(move |device| {
            let counter = |kind| {
                let mut kb: c_uint = 0;
                // SAFETY: a device handle from this NVML, which outlives the
                // meter (see `Session`), and a valid out pointer. NVML may
                // be called from any thread.
                let ret = unsafe { get(device as Device, kind, &mut kb) };
                (ret == SUCCESS).then_some(u64::from(kb) * 1024)
            };
            Some((counter(PCIE_RX)?, counter(PCIE_TX)?))
        }))
    }

    #[allow(
        clippy::undocumented_unsafe_blocks,
        reason = "one comment below covers every call"
    )]
    fn specs(&self, d: Device) -> Specs {
        let api = &self.api;
        let u32_of = |f: Option<U32Fn>| {
            let f = f?;
            let mut value: c_uint = 0;
            // SAFETY: a valid device handle and out pointer.
            (unsafe { f(d, &mut value) } == SUCCESS).then_some(value)
        };
        let text = |f: &dyn Fn(*mut c_char, c_uint) -> Ret| {
            let mut buf = [0 as c_char; 96];
            if f(buf.as_mut_ptr(), buf.len() as c_uint) != SUCCESS {
                return None;
            }
            // SAFETY: NVML NUL-terminates within the given length.
            let s = unsafe { CStr::from_ptr(buf.as_ptr()) };
            Some(s.to_string_lossy().trim().to_owned()).filter(|s| !s.is_empty())
        };
        // SAFETY (below): valid buffers with their lengths, a valid handle.
        let driver_version = api
            .nvmlSystemGetDriverVersion
            .and_then(|f| text(&|b, n| unsafe { f(b, n) }));
        let firmware = api
            .nvmlDeviceGetVbiosVersion
            .and_then(|f| text(&|b, n| unsafe { f(d, b, n) }));
        let pcie_max = match (
            u32_of(api.nvmlDeviceGetMaxPcieLinkGeneration),
            u32_of(api.nvmlDeviceGetMaxPcieLinkWidth),
        ) {
            (Some(g), Some(w)) if g > 0 && w > 0 => Some(PcieLink {
                generation: g.min(u8::MAX as u32) as u8,
                width: w.min(u8::MAX as u32) as u8,
            }),
            _ => None,
        };
        let power_limit_range = api
            .nvmlDeviceGetPowerManagementLimitConstraints
            .and_then(|f| {
                let (mut min, mut max) = (0, 0);
                (unsafe { f(d, &mut min, &mut max) } == SUCCESS && max > 0)
                    .then(|| (min as f32 / 1000.0, max as f32 / 1000.0))
            });
        Specs {
            driver_version,
            firmware,
            gtt_total: None,
            pcie_max,
            power_limit_range,
            fan_count: u32_of(api.nvmlDeviceGetNumFans),
            mig_instances: self.mig_instances(d),
        }
    }

    /// The names of the MIG instances, when the card is split.
    fn mig_instances(&self, d: Device) -> Vec<String> {
        let api = &self.api;
        let (Some(mode), Some(count), Some(handle)) = (
            api.nvmlDeviceGetMigMode,
            api.nvmlDeviceGetMaxMigDeviceCount,
            api.nvmlDeviceGetMigDeviceHandleByIndex,
        ) else {
            return Vec::new();
        };
        let (mut current, mut pending) = (0, 0);
        // SAFETY: a valid device handle and out pointers.
        if unsafe { mode(d, &mut current, &mut pending) } != SUCCESS || current != 1 {
            return Vec::new();
        }
        let mut max: c_uint = 0;
        // SAFETY: as above.
        if unsafe { count(d, &mut max) } != SUCCESS {
            return Vec::new();
        }
        (0..max)
            .filter_map(|i| {
                let mut mig: Device = std::ptr::null_mut();
                // SAFETY: as above.
                let ok = unsafe { handle(d, i, &mut mig) } == SUCCESS && !mig.is_null();
                ok.then(|| self.name(mig)).flatten()
            })
            .collect()
    }

    /// How busy each process kept the card's engines since `since`, and the
    /// newest sample's time. Empty when the driver cannot say, `None` when
    /// it has no newer samples.
    fn process_usage(&self, device: Device, since: u64) -> Option<(Vec<NvmlProcess>, u64)> {
        let Some(get) = self.api.nvmlDeviceGetProcessUtilization else {
            return Some((Vec::new(), since));
        };
        let mut count: c_uint = 0;
        // SAFETY: a null buffer with a zero count asks for the count.
        let ret = unsafe { get(device, std::ptr::null_mut(), &mut count, since) };
        if ret == ERROR_NOT_FOUND {
            return None;
        }
        if ret != ERROR_INSUFFICIENT_SIZE || count == 0 {
            return Some((Vec::new(), since));
        }
        // Room for samples taken since the count.
        count += 16;
        let mut samples = vec![ProcessSample::default(); count as usize];
        // SAFETY: the buffer holds `count` samples, as NVML is told.
        let ret = unsafe { get(device, samples.as_mut_ptr(), &mut count, since) };
        if ret != SUCCESS {
            return None;
        }
        samples.truncate(count as usize);
        let newest = samples.iter().map(|s| s.time_stamp).max().unwrap_or(since);
        // Several samples of one process: the latest wins.
        samples.sort_by_key(|s| s.time_stamp);
        let mut list: Vec<NvmlProcess> = Vec::new();
        for s in samples {
            let share = |pct: c_uint| (pct as f32 / 100.0).clamp(0.0, 1.0);
            let engines = vec![
                // The SMs run both 3D and compute work.
                (EngineClass::Render3d, share(s.sm_util)),
                (EngineClass::VideoEncode, share(s.enc_util)),
                (EngineClass::VideoDecode, share(s.dec_util)),
            ];
            match list.iter_mut().find(|p| p.pid == s.pid) {
                Some(p) => p.engines = engines,
                None => list.push(NvmlProcess {
                    pid: s.pid,
                    engines,
                    memory: None,
                }),
            }
        }
        Some((list, newest))
    }

    /// Video memory of every process on the card, compute and graphics.
    fn process_memory(&self, device: Device) -> Vec<(u32, u64)> {
        let mut out: Vec<(u32, u64)> = Vec::new();
        let calls = [self.api.compute_processes, self.api.graphics_processes];
        for get in calls.into_iter().flatten() {
            // Room for a few more than asked for, as processes come and go.
            let mut count: c_uint = 0;
            // SAFETY: a null buffer with a zero count asks for the count.
            let ret = unsafe { get(device, &mut count, std::ptr::null_mut()) };
            if ret == SUCCESS || count == 0 {
                continue; // none
            }
            if ret != ERROR_INSUFFICIENT_SIZE {
                continue;
            }
            count += 8;
            let mut infos = vec![ProcessInfo::default(); count as usize];
            // SAFETY: the buffer holds `count` entries, as NVML is told.
            let ret = unsafe { get(device, &mut count, infos.as_mut_ptr()) };
            if ret != SUCCESS {
                continue;
            }
            infos.truncate(count as usize);
            for info in infos {
                if info.used_gpu_memory == NOT_AVAILABLE {
                    continue;
                }
                // One process can be both a compute and a graphics client;
                // NVML reports its whole memory in each list.
                match out.iter_mut().find(|(pid, _)| *pid == info.pid) {
                    Some((_, m)) => *m = (*m).max(info.used_gpu_memory),
                    None => out.push((info.pid, info.used_gpu_memory)),
                }
            }
        }
        out
    }
}

/// The reasons in an `nvmlClocksEventReason*` bit set; the card being
/// idle is not a slowdown.
fn throttle_reasons(bits: u64) -> Vec<Throttle> {
    let mut reasons = Vec::new();
    let mut add = |mask: u64, reason: Throttle| {
        if bits & mask != 0 && !reasons.contains(&reason) {
            reasons.push(reason);
        }
    };
    add(REASON_SW_THERMAL | REASON_HW_THERMAL, Throttle::Thermal);
    add(REASON_SW_POWER_CAP, Throttle::PowerLimit);
    // The board's own signals, a power brake from the power supply included.
    add(
        REASON_HW_SLOWDOWN | REASON_HW_POWER_BRAKE,
        Throttle::Hardware,
    );
    let known = REASON_GPU_IDLE
        | REASON_SW_THERMAL
        | REASON_HW_THERMAL
        | REASON_SW_POWER_CAP
        | REASON_HW_POWER_BRAKE
        | REASON_HW_SLOWDOWN;
    add(!known, Throttle::Other);
    reasons
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: NVML was initialized in `open`; the library stays open
        // until after the shutdown call.
        unsafe {
            (self.api.nvmlShutdown)();
            libc::dlclose(self.lib);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slowdown_reasons() {
        assert_eq!(throttle_reasons(REASON_GPU_IDLE), []);
        assert_eq!(
            throttle_reasons(REASON_HW_THERMAL | REASON_SW_POWER_CAP),
            [Throttle::Thermal, Throttle::PowerLimit]
        );
        assert_eq!(
            throttle_reasons(REASON_HW_POWER_BRAKE),
            [Throttle::Hardware]
        );
        // Application clocks, sync boost, the display: some other policy.
        assert_eq!(throttle_reasons(0x2 | 0x100), [Throttle::Other]);
    }
}
