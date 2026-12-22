use crate::{
    battery::BatterySample, cpu::CpuSample, disk::DiskSample, gpu::GpuSample, memory::MemorySample,
    network::NetworkSample, process::ProcessSample, sensors::SensorSample, system::SystemSample,
};
use std::time::Instant;

/// Everything collected in one tick.
///
/// The snapshot is the only thing that crosses from the sampler thread to the
/// UI. Each module owns exactly one `Option` field; `None` means "not
/// collected, or the collector failed this tick".
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Snapshot {
    pub taken_at: Instant,
    pub cpu: Option<CpuSample>,
    pub memory: Option<MemorySample>,
    pub gpu: Option<GpuSample>,
    pub disk: Option<DiskSample>,
    pub battery: Option<BatterySample>,
    pub network: Option<NetworkSample>,
    pub processes: Option<ProcessSample>,
    pub sensors: Option<SensorSample>,
    pub system: Option<SystemSample>,
    // A new module adds one field here and one line in `new` and `merge`.
}

impl Snapshot {
    pub fn new() -> Self {
        Self {
            taken_at: Instant::now(),
            cpu: None,
            memory: None,
            disk: None,
            gpu: None,
            battery: None,
            network: None,
            processes: None,
            sensors: None,
            system: None,
        }
    }

    /// Take over the fields `other` has; the rest stay.
    pub fn merge(&mut self, other: Self) {
        fn take<T>(into: &mut Option<T>, from: Option<T>) {
            if from.is_some() {
                *into = from;
            }
        }
        take(&mut self.cpu, other.cpu);
        take(&mut self.memory, other.memory);
        take(&mut self.gpu, other.gpu);
        take(&mut self.disk, other.disk);
        take(&mut self.battery, other.battery);
        take(&mut self.network, other.network);
        take(&mut self.processes, other.processes);
        take(&mut self.sensors, other.sensors);
        take(&mut self.system, other.system);
    }
}

impl Default for Snapshot {
    fn default() -> Self {
        Self::new()
    }
}
