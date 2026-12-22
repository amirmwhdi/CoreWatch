//! Finding the graphics cards, and what kind each one is.
//!
//! Every DRM driver but the compute accelerators makes a `cardN` node, so
//! `/sys/class/drm` lists every card a driver handles; render nodes
//! (`renderD128`) belong to the same device as their card. Display
//! controllers on PCI without a DRM driver (the proprietary NVIDIA driver
//! without `nvidia-drm`) are added from the PCI bus. A DRM device below a
//! PCI display controller (`virtio0` under the virtio-gpu PCI device) is the
//! same card as that controller.
//!
//! Reading these folders and links never wakes a sleeping card.

use super::{GpuKind, GpuVendor};
use crate::SysRoot;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// One card's folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The device the DRM nodes hang off (or the PCI device without them).
    pub dir: PathBuf,
    /// The PCI display controller, when the card is on PCI.
    pub pci: Option<PathBuf>,
    /// DRM nodes, e.g. `["card1", "renderD128"]`, sorted.
    pub nodes: Vec<String>,
    /// Connectors with a display on, e.g. `["DP-1", "eDP-1"]`.
    pub displays: Vec<String>,
}

impl Found {
    /// The card's id: its PCI address (`0000:01:00.0`), else the device
    /// folder's name (`fde60000.gpu`). Process fdinfo names cards the same
    /// way (`drm-pdev`).
    pub fn id(&self) -> String {
        let dir = self.pci.as_ref().unwrap_or(&self.dir);
        dir.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn has_render_node(&self) -> bool {
        self.nodes.iter().any(|n| n.starts_with("renderD"))
    }
}

/// Every card, in no particular order.
pub fn find_cards(root: &SysRoot) -> Vec<Found> {
    let pci_display = pci_display_controllers(root);
    let mut cards: Vec<Found> = Vec::new();
    if let Ok(entries) = fs::read_dir(root.sys_path("class/drm")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_node(&name) {
                continue;
            }
            let Ok(dir) = entry.path().join("device").canonicalize() else {
                continue;
            };
            let pci = pci_ancestor(&dir, &pci_display);
            if pci.as_deref().is_some_and(is_virtual_function) {
                continue;
            }
            match cards.iter_mut().find(|c| c.dir == dir) {
                Some(card) => card.nodes.push(name),
                None => cards.push(Found {
                    dir,
                    pci,
                    nodes: vec![name],
                    displays: Vec::new(),
                }),
            }
        }
    }
    for dir in pci_display {
        if is_virtual_function(&dir) || cards.iter().any(|c| c.pci.as_ref() == Some(&dir)) {
            continue;
        }
        cards.push(Found {
            dir: dir.clone(),
            pci: Some(dir),
            nodes: Vec::new(),
            displays: Vec::new(),
        });
    }
    for card in &mut cards {
        card.nodes.sort();
        card.displays = displays(root, &card.nodes);
    }
    cards
}

/// The connectors of `nodes` (`card0-DP-1`) that drive a display. Their
/// `enabled` file says whether the connector has a CRTC, without probing
/// it (reading `status` would, and that can wake the card).
fn displays(root: &SysRoot, nodes: &[String]) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root.sys_path("class/drm")) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (node, connector) = name.split_once('-')?;
            if !nodes.iter().any(|n| n == node) {
                return None;
            }
            let enabled = fs::read_to_string(e.path().join("enabled")).ok()?;
            (enabled.trim() == "enabled").then(|| connector.to_owned())
        })
        .collect();
    found.sort();
    found
}

/// Which card each DRM node (`renderD128`, `card0`) belongs to, by card id.
pub fn node_ids(root: &SysRoot) -> HashMap<String, String> {
    let mut ids = HashMap::new();
    for card in find_cards(root) {
        let id = card.id();
        for node in card.nodes {
            ids.insert(node, id.clone());
        }
    }
    ids
}

/// `card0`, `renderD128`; not connectors (`card0-eDP-1`) or `version`.
fn is_node(name: &str) -> bool {
    let digits = |rest: &str| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix("card").is_some_and(digits)
        || name.strip_prefix("renderD").is_some_and(digits)
}

/// PCI devices of class 0x03xxxx (VGA, 3D and other display controllers).
fn pci_display_controllers(root: &SysRoot) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(entries) = fs::read_dir(root.sys_path("bus/pci/devices")) {
        for entry in entries.flatten() {
            let class = fs::read_to_string(entry.path().join("class")).unwrap_or_default();
            if class.trim().starts_with("0x03") {
                dirs.extend(entry.path().canonicalize());
            }
        }
    }
    dirs
}

/// `dir` itself or the nearest folder above it that is a PCI display
/// controller.
fn pci_ancestor(dir: &Path, pci_display: &[PathBuf]) -> Option<PathBuf> {
    dir.ancestors()
        .find(|a| pci_display.iter().any(|p| p == a))
        .map(Path::to_owned)
}

/// A virtual function of an SR-IOV card, shown to virtual machines: part of
/// its physical card, not a card of its own here.
fn is_virtual_function(pci: &Path) -> bool {
    pci.join("physfn").symlink_metadata().is_ok()
}

/// Drivers of virtual machines' graphics.
const VIRTUAL_DRIVERS: &[&str] = &[
    "virtio_gpu",
    "virtio-gpu",
    "vmwgfx",
    "qxl",
    "bochs",
    "bochs-drm",
    "cirrus",
    "cirrus-qemu",
    "cirrus_qemu",
    "hyperv_drm",
    "vboxvideo",
    "xen_drm_front",
    "vkms",
];

/// PCI vendors whose display devices are all emulated: Red Hat (virtio
/// 1af4, QEMU 1b36), VMware, QEMU's bochs (1234), VirtualBox, Hyper-V.
const VIRTUAL_VENDORS: &[&str] = &["1af4", "1b36", "15ad", "1234", "80ee", "1414"];

/// Drivers of display controllers that draw a picture and nothing else:
/// server management chips, USB displays, the firmware's framebuffer.
const DISPLAY_ONLY_DRIVERS: &[&str] = &[
    "ast",
    "mgag200",
    "hibmc-drm",
    "udl",
    "gud",
    "evdi",
    "gm12u320",
    "simple-framebuffer",
    "efi-framebuffer",
    "vesa-framebuffer",
    "simpledrm",
    "efidrm",
    "vesadrm",
    "ofdrm",
    "loongson",
];

/// PCI vendors of server management chips: ASPEED, Matrox.
const DISPLAY_ONLY_VENDORS: &[&str] = &["1a03", "102b"];

/// Drivers of GPUs, for devices that are not on PCI (ARM and other systems
/// on a chip; a test tree's plain folders).
const GPU_DRIVERS: &[&str] = &[
    "panfrost", "panthor", "lima", "v3d", "etnaviv", "powervr", "adreno", "msm", "tyr", "asahi",
    "nouveau", "i915", "xe", "amdgpu", "radeon",
];

/// What kind of card this is. `amd_apu`: amdgpu's hwmon has the APU-only
/// `vddnb` voltage.
pub fn kind(
    found: &Found,
    vendor: GpuVendor,
    pci_vendor: &str,
    driver: Option<&str>,
    amd_apu: bool,
) -> GpuKind {
    let driver = driver.unwrap_or_default();
    if VIRTUAL_DRIVERS.contains(&driver)
        || (found.pci.is_some() && VIRTUAL_VENDORS.contains(&pci_vendor))
    {
        return GpuKind::Virtual;
    }
    if DISPLAY_ONLY_DRIVERS.contains(&driver)
        || (found.pci.is_some() && DISPLAY_ONLY_VENDORS.contains(&pci_vendor))
    {
        return GpuKind::DisplayOnly;
    }
    let Some(pci) = &found.pci else {
        // On a system on a chip the GPU is part of the chip; a device that
        // renders nothing only drives displays.
        return if GPU_DRIVERS.contains(&driver) || found.has_render_node() {
            GpuKind::Integrated
        } else {
            GpuKind::DisplayOnly
        };
    };
    // Integrated graphics are on the processor's own bus 0, Intel's always
    // at 02.0 and older AMD ones at 01.x. A virtual machine puts a card that
    // is passed through to it on bus 0 as well, at any place.
    let slot = pci
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|address| address.split_once(":00:"))
        .map(|(_, slot)| slot);
    let integrated = match vendor {
        GpuVendor::Amd if driver == "amdgpu" => amd_apu,
        GpuVendor::Amd => slot.is_some_and(|s| s.starts_with("01.")),
        GpuVendor::Intel => slot == Some("02.0"),
        // On PCI NVIDIA's are cards of their own.
        GpuVendor::Nvidia => false,
        GpuVendor::Other => slot.is_some(),
    };
    if integrated {
        GpuKind::Integrated
    } else {
        GpuKind::Discrete
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(pci: Option<&str>, nodes: &[&str]) -> Found {
        let dir = PathBuf::from(format!("/sys/devices/{}", pci.unwrap_or("platform/gpu")));
        Found {
            pci: pci.map(|_| dir.clone()),
            dir,
            nodes: nodes.iter().map(std::string::ToString::to_string).collect(),
            displays: Vec::new(),
        }
    }

    #[test]
    fn nodes_and_not_connectors() {
        assert!(is_node("card0"));
        assert!(is_node("renderD128"));
        assert!(!is_node("card0-eDP-1"));
        assert!(!is_node("version"));
        assert!(!is_node("card"));
    }

    #[test]
    fn kinds() {
        use GpuKind::*;
        let intel_igpu = found(Some("0000:00:02.0"), &["card0"]);
        assert_eq!(
            kind(&intel_igpu, GpuVendor::Intel, "8086", Some("i915"), false),
            Integrated
        );
        let arc = found(Some("0000:03:00.0"), &["card1"]);
        assert_eq!(
            kind(&arc, GpuVendor::Intel, "8086", Some("xe"), false),
            Discrete
        );
        // Cards passed through to a virtual machine.
        for (vendor, id, driver) in [
            (GpuVendor::Nvidia, "10de", "nvidia"),
            (GpuVendor::Intel, "8086", "xe"),
            (GpuVendor::Amd, "1002", "radeon"),
        ] {
            let passed = found(Some("0000:00:1e.0"), &["card0"]);
            assert_eq!(
                kind(&passed, vendor, id, Some(driver), false),
                Discrete,
                "{driver}"
            );
        }
        let kaveri = found(Some("0000:00:01.0"), &["card0"]);
        assert_eq!(
            kind(&kaveri, GpuVendor::Amd, "1002", Some("radeon"), false),
            Integrated
        );
        // An AMD APU sits off bus 0; its hwmon tells.
        let apu = found(Some("0000:c4:00.0"), &["card0"]);
        assert_eq!(
            kind(&apu, GpuVendor::Amd, "1002", Some("amdgpu"), true),
            Integrated
        );
        assert_eq!(
            kind(&apu, GpuVendor::Amd, "1002", Some("amdgpu"), false),
            Discrete
        );
        let bmc = found(Some("0000:05:00.0"), &["card0"]);
        assert_eq!(
            kind(&bmc, GpuVendor::Other, "1a03", Some("ast"), false),
            DisplayOnly
        );
        let vm = found(Some("0000:00:01.0"), &["card0"]);
        assert_eq!(
            kind(&vm, GpuVendor::Other, "1af4", Some("virtio-pci"), false),
            Virtual
        );
        // Off PCI: a Mali GPU renders, the display controller does not.
        let mali = found(None, &["card1", "renderD128"]);
        assert_eq!(
            kind(&mali, GpuVendor::Other, "", Some("panthor"), false),
            Integrated
        );
        let display = found(None, &["card0"]);
        assert_eq!(
            kind(&display, GpuVendor::Other, "", Some("rockchip-drm"), false),
            DisplayOnly
        );
    }
}
