//! Fake machines, shared by the test files.

#![allow(dead_code, reason = "each test file uses its own part of this")]

use tuxvitals_core::SysRoot;

pub fn fixture(name: &str) -> SysRoot {
    SysRoot::at(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
}

/// A fake `/sys` written by a test, for links and changes the fixtures in
/// the repository cannot hold.
pub struct Tree(pub std::path::PathBuf);

impl Tree {
    pub fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("tuxvitals-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("sys/bus/pci/devices")).unwrap();
        std::fs::create_dir_all(base.join("sys/class/drm")).unwrap();
        std::fs::create_dir_all(base.join("sys/bus/drivers")).unwrap();
        Self(base)
    }

    pub fn root(&self) -> SysRoot {
        SysRoot::at(&self.0)
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub fn link(&self, path: &str, target: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let target = if target.starts_with('/') {
            std::path::PathBuf::from(target)
        } else {
            self.0.join(target)
        };
        std::os::unix::fs::symlink(target, path).unwrap();
    }

    /// A PCI device `0000:<address>` with its ids, class and driver.
    pub fn pci(&self, address: &str, vendor: &str, class: &str, driver: &str) -> String {
        let dir = format!("sys/devices/pci0000:00/{address}");
        self.write(&format!("{dir}/vendor"), &format!("0x{vendor}\n"));
        self.write(&format!("{dir}/device"), "0x0001\n");
        self.write(&format!("{dir}/subsystem_vendor"), "0x0000\n");
        self.write(&format!("{dir}/subsystem_device"), "0x0000\n");
        self.write(&format!("{dir}/class"), &format!("0x{class}\n"));
        self.write(&format!("{dir}/power/runtime_status"), "active\n");
        self.link(&format!("sys/bus/pci/devices/{address}"), &dir);
        self.link(
            &format!("{dir}/driver"),
            &format!("sys/bus/drivers/{driver}"),
        );
        dir
    }

    /// A DRM node in `/sys/class/drm` for the device folder `dir`.
    pub fn node(&self, name: &str, dir: &str) {
        self.write(&format!("{dir}/drm/{name}/dev"), "226:0\n");
        self.link(
            &format!("sys/class/drm/{name}"),
            &format!("{dir}/drm/{name}"),
        );
        self.link(&format!("{dir}/drm/{name}/device"), dir);
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
