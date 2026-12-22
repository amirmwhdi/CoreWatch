//! What the processes do on a card.

use corewatch_core::gpu::EngineClass;
use corewatch_core::process::gpu::CardUsage;
use corewatch_core::Snapshot;
use std::collections::HashMap;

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
    let names: HashMap<u32, &str> = snapshot
        .processes
        .as_ref()
        .map(|p| p.processes.iter().map(|i| (i.pid, &*i.name)).collect())
        .unwrap_or_default();
    let mut list: Vec<OnCard> = Vec::new();
    let mut add = |pid: u32, usage: &CardUsage| {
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
                name: names
                    .get(&pid)
                    .map_or_else(|| pid.to_string(), |n| n.to_string()),
                usage: usage.clone(),
            }),
        }
    };
    if let Some(p) = &snapshot.processes {
        for info in p.processes.iter() {
            for usage in &info.gpu_cards {
                add(info.pid, usage);
            }
        }
    }
    if let Some(g) = &snapshot.gpu {
        for (pid, usage) in &g.processes {
            add(*pid, usage);
        }
    }
    list.retain(|p| p.usage.busy() > 0.0 || p.usage.memory.is_some_and(|m| m > 0));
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
