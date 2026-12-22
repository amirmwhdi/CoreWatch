//! What the processes do on a card.

use corewatch_core::gpu::{EngineClass, GpuDevice, Missing};
use corewatch_core::process::gpu::CardUsage;
use corewatch_core::Snapshot;

/// One process on this card.
pub(super) struct OnCard {
    pub(super) pid: u32,
    pub(super) name: String,
    pub(super) usage: CardUsage,
}

/// The processes on card `id`: from their DRM files (the user's own) and
/// NVML (everyone's, NVIDIA's driver). A process both report keeps the
/// busier reading.
pub(super) fn processes_on(snapshot: &Snapshot, id: &str) -> Vec<OnCard> {
    let mut list: Vec<OnCard> = Vec::new();
    let mut add = |pid: u32, name: Option<&str>, usage: &CardUsage| {
        if usage.card.as_deref() != Some(id) {
            return;
        }
        match list.iter_mut().find(|p| p.pid == pid) {
            Some(p) if p.usage.busy() >= usage.busy() => {
                p.usage.memory = p.usage.memory.or(usage.memory);
            }
            Some(p) => p.usage = usage.clone(),
            None => list.push(OnCard {
                pid,
                name: name.unwrap_or_default().to_owned(),
                usage: usage.clone(),
            }),
        }
    };
    let known = snapshot.processes.iter().flat_map(|p| p.processes.iter());
    for info in known.clone() {
        for usage in &info.gpu_cards {
            add(info.pid, Some(&info.name), usage);
        }
    }
    for (pid, usage) in snapshot.gpu.iter().flat_map(|g| &g.processes) {
        add(*pid, None, usage);
    }
    list.retain(|p| p.usage.busy() > 0.0 || p.usage.memory.is_some_and(|m| m > 0));
    // NVML gives pids only: look the names up, by the pid when it is not in
    // the list.
    for p in list.iter_mut().filter(|p| p.name.is_empty()) {
        p.name = known
            .clone()
            .find(|info| info.pid == p.pid)
            .map_or_else(|| p.pid.to_string(), |info| info.name.to_string());
    }
    list.sort_by(|a, b| {
        b.usage
            .busy()
            .total_cmp(&a.usage.busy())
            .then(b.usage.memory.cmp(&a.usage.memory))
    });
    list
}

/// Busy share per kind of engine, summed over the processes.
pub(super) fn engines_of(processes: &[OnCard]) -> Vec<(EngineClass, f32)> {
    let mut sum: Vec<(EngineClass, f32)> = Vec::new();
    for p in processes {
        for (class, share) in &p.usage.engines {
            match sum.iter_mut().find(|(c, _)| c == class) {
                Some((_, s)) => *s = (*s + share).min(1.0),
                None => sum.push((class.clone(), *share)),
            }
        }
    }
    sum.sort_by(|a, b| a.0.cmp(&b.0));
    sum
}

/// The card's load from what the processes did, for drivers without a
/// load of their own (ARM): their busiest kind of engine.
pub(super) fn own_load(processes: &[OnCard]) -> Option<f32> {
    let engines = engines_of(processes);
    (!engines.is_empty()).then(|| engines.iter().map(|(_, s)| *s).fold(0.0, f32::max))
}

/// The load to show for a card: its own, or what the processes did where the
/// driver has none.
pub(super) fn load_of(snapshot: &Snapshot, d: &GpuDevice) -> Option<f32> {
    match d.load {
        Ok(load) => Some(load),
        Err(Missing::NotSupported) => own_load(&processes_on(snapshot, &d.info.id)),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use corewatch_core::gpu::GpuSample;

    fn on(card: &str, busy: f32, memory: u64) -> CardUsage {
        CardUsage {
            card: Some(card.to_owned()),
            engines: vec![(EngineClass::Render3d, busy)],
            memory: Some(memory),
        }
    }

    #[test]
    fn processes_are_listed_on_their_own_card() {
        let mut snapshot = Snapshot::new();
        snapshot.gpu = Some(GpuSample {
            devices: vec![],
            processes: vec![
                (10, on("a", 0.2, 5)),
                (11, on("b", 0.9, 5)),
                (12, on("a", 0.6, 1)),
                (13, on("a", 0.0, 0)),
            ],
        });
        let list = processes_on(&snapshot, "a");
        let pids: Vec<u32> = list.iter().map(|p| p.pid).collect();
        // The busiest first; one that does nothing is left out.
        assert_eq!(pids, [12, 10]);
        // Not in the process list: its pid stands for its name.
        assert_eq!(list[0].name, "12");
        assert!((own_load(&list).unwrap() - 0.8).abs() < 1e-6);
        assert_eq!(own_load(&[]), None);
    }
}
