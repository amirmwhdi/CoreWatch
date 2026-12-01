//! NVIDIA's management library (NVML), for the proprietary driver.
//!
//! The proprietary driver puts nothing about load, memory, clocks or
//! temperature in sysfs; `nvidia-smi` and every monitor read them through
//! `libnvidia-ml.so.1`, which comes with the driver (and with the NVIDIA GL
//! extension inside Flatpak). It is opened at run time, so Corewatch neither
//! links to it nor needs it on other machines.
//!
//! The collector talks to NVML through [`NvmlLibrary`] and [`NvmlSession`],
//! so the tests can stand in for a card that is not there.

use super::EngineClass;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};

type Device = *mut c_void;
type Ret = c_int;
const SUCCESS: Ret = 0;
const ERROR_INSUFFICIENT_SIZE: Ret = 7;
const ERROR_GPU_IS_LOST: Ret = 15;
const ERROR_RESET_REQUIRED: Ret = 16;
const ERROR_LIB_RM_VERSION_MISMATCH: Ret = 18;
const CLOCK_GRAPHICS: c_int = 0;
const CLOCK_MEM: c_int = 2;
const TEMPERATURE_GPU: c_int = 0;
/// `NVML_VALUE_NOT_AVAILABLE` in a 64-bit field.
const NOT_AVAILABLE: u64 = u64::MAX;

/// What NVML reports for one card in one tick; each value is `None` when
/// the card or driver does not support it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct NvmlReading {
    pub usage: Option<f32>,
    pub vram_used: Option<u64>,
    pub vram_total: Option<u64>,
    pub freq_mhz: Option<u32>,
    pub max_freq_mhz: Option<u32>,
    pub mem_freq_mhz: Option<u32>,
    pub mem_max_freq_mhz: Option<u32>,
    pub temp_c: Option<u32>,
    pub power_w: Option<f32>,
    pub power_cap_w: Option<f32>,
    pub fan_percent: Option<f32>,
    /// The card fell off the bus or needs a reset: nothing else is valid.
    pub lost: bool,
}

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
    /// No `libnvidia-ml.so.1`, or one too old for the calls Corewatch needs.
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
    fn read(&self, device: usize) -> NvmlReading;
    /// Every process on the card: its engine use since `since` (µs, NVML's
    /// clock; 0 for everything it still has) and its memory, and the newest
    /// sample's time for the next call.
    fn processes(&self, device: usize, since: u64) -> (Vec<NvmlProcess>, u64);
}

/// The driver's own `libnvidia-ml.so.1`.
pub struct SystemNvml;

impl NvmlLibrary for SystemNvml {
    fn open(&self) -> Result<Box<dyn NvmlSession>, NvmlUnavailable> {
        let nvml = Nvml::open()?;
        Ok(Box::new(Session {
            devices: Vec::new(),
            nvml,
        }))
    }
}

struct Session {
    devices: Vec<Device>,
    nvml: Nvml,
}

// SAFETY: NVML is thread-safe; the handles are only used from the sampler
// thread, and only while `nvml` lives.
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

    fn read(&self, device: usize) -> NvmlReading {
        match self.devices.get(device) {
            Some(d) => self.nvml.read(*d),
            None => NvmlReading::default(),
        }
    }

    fn processes(&self, device: usize, since: u64) -> (Vec<NvmlProcess>, u64) {
        let Some(&d) = self.devices.get(device) else {
            return (Vec::new(), since);
        };
        let (mut list, newest) = self.nvml.process_usage(d, since);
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

#[allow(non_snake_case)]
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
    nvmlDeviceGetComputeRunningProcesses_v3: Option<ProcessListFn>,
    nvmlDeviceGetGraphicsRunningProcesses_v3: Option<ProcessListFn>,
}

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

/// `nvmlProcessInfo_t` (`nvmlProcessInfo_v2_t`), for the `_v3` calls.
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
    // Each symbol's type comes from the `Api` field it is stored in.
    #[allow(clippy::missing_transmute_annotations)]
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
                nvmlDeviceGetComputeRunningProcesses_v3: optional!(
                    "nvmlDeviceGetComputeRunningProcesses_v3"
                ),
                nvmlDeviceGetGraphicsRunningProcesses_v3: optional!(
                    "nvmlDeviceGetGraphicsRunningProcesses_v3"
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

    fn read(&self, d: Device) -> NvmlReading {
        let api = &self.api;
        let u32_of = |f: &dyn Fn(*mut c_uint) -> Ret| {
            let mut value: c_uint = 0;
            (f(&mut value) == SUCCESS).then_some(value)
        };
        // SAFETY (all calls below): a valid device handle and out pointers.
        let mut util = [0 as c_uint; 2];
        let util_ret = unsafe { (api.nvmlDeviceGetUtilizationRates)(d, &mut util) };
        if util_ret == ERROR_GPU_IS_LOST || util_ret == ERROR_RESET_REQUIRED {
            return NvmlReading {
                lost: true,
                ..NvmlReading::default()
            };
        }
        let usage = (util_ret == SUCCESS).then(|| (util[0] as f32 / 100.0).clamp(0.0, 1.0));
        let mut mem = [0u64; 3]; // total, free, used
        let mem_ok = unsafe { (api.nvmlDeviceGetMemoryInfo)(d, &mut mem) } == SUCCESS;
        let clock = |kind| u32_of(&|v| unsafe { (api.nvmlDeviceGetClockInfo)(d, kind, v) });
        let max_clock = |kind| u32_of(&|v| unsafe { (api.nvmlDeviceGetMaxClockInfo)(d, kind, v) });
        NvmlReading {
            usage,
            vram_used: mem_ok.then_some(mem[2]),
            vram_total: mem_ok.then_some(mem[0]).filter(|t| *t > 0),
            freq_mhz: clock(CLOCK_GRAPHICS),
            max_freq_mhz: max_clock(CLOCK_GRAPHICS).filter(|m| *m > 0),
            mem_freq_mhz: clock(CLOCK_MEM),
            mem_max_freq_mhz: max_clock(CLOCK_MEM).filter(|m| *m > 0),
            temp_c: u32_of(&|v| unsafe { (api.nvmlDeviceGetTemperature)(d, TEMPERATURE_GPU, v) }),
            power_w: u32_of(&|v| unsafe { (api.nvmlDeviceGetPowerUsage)(d, v) })
                .map(|mw| mw as f32 / 1000.0),
            power_cap_w: u32_of(&|v| unsafe { (api.nvmlDeviceGetEnforcedPowerLimit)(d, v) })
                .map(|mw| mw as f32 / 1000.0)
                .filter(|w| *w > 0.0),
            fan_percent: u32_of(&|v| unsafe { (api.nvmlDeviceGetFanSpeed)(d, v) })
                .map(|p| (p as f32 / 100.0).clamp(0.0, 1.0)),
            lost: false,
        }
    }

    /// How busy each process kept the card's engines since `since`, and the
    /// newest sample's time. Empty when the driver cannot say.
    fn process_usage(&self, device: Device, since: u64) -> (Vec<NvmlProcess>, u64) {
        let Some(get) = self.api.nvmlDeviceGetProcessUtilization else {
            return (Vec::new(), since);
        };
        let mut count: c_uint = 0;
        // SAFETY: a null buffer with a zero count asks for the count.
        let ret = unsafe { get(device, std::ptr::null_mut(), &mut count, since) };
        if ret != ERROR_INSUFFICIENT_SIZE || count == 0 {
            return (Vec::new(), since);
        }
        let mut samples = vec![ProcessSample::default(); count as usize];
        // SAFETY: the buffer holds `count` samples, as NVML is told.
        let ret = unsafe { get(device, samples.as_mut_ptr(), &mut count, since) };
        if ret != SUCCESS {
            return (Vec::new(), since);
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
        (list, newest)
    }

    /// Video memory of every process on the card, compute and graphics.
    fn process_memory(&self, device: Device) -> Vec<(u32, u64)> {
        let mut out: Vec<(u32, u64)> = Vec::new();
        let calls = [
            self.api.nvmlDeviceGetComputeRunningProcesses_v3,
            self.api.nvmlDeviceGetGraphicsRunningProcesses_v3,
        ];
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
