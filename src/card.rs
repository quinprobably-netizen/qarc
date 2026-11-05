//! Finding DG2 cards and reading what the kernel already reports.

use crate::pcode::Mmio;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

pub const XE_DRIVER: &str = "/sys/bus/pci/drivers/xe";
pub const I915_DRIVER: &str = "/sys/bus/pci/drivers/i915";

/// PCI device IDs of DG2 (Alchemist) parts.
pub fn is_dg2(device_id: u16) -> bool {
    matches!(device_id, 0x4f80..=0x4f88 | 0x5690..=0x56c2)
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn hex(path: &Path) -> Option<u16> {
    u16::from_str_radix(read(path)?.trim_start_matches("0x"), 16).ok()
}

pub struct Card {
    /// PCI device directory, e.g. /sys/bus/pci/devices/0000:03:00.0
    pub dir: PathBuf,
}

impl Card {
    pub fn address(&self) -> String {
        self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    pub fn ids(&self) -> String {
        let h = |f: &str| hex(&self.dir.join(f)).map_or("????".into(), |v| format!("{v:04x}"));
        format!("{}:{} (subsystem {}:{})", h("vendor"), h("device"), h("subsystem_vendor"), h("subsystem_device"))
    }

    pub fn driver(&self) -> String {
        fs::read_link(self.dir.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "none".into())
    }

    fn hwmon(&self) -> Option<PathBuf> {
        fs::read_dir(self.dir.join("hwmon")).ok()?.flatten().map(|e| e.path()).next()
    }

    /// Fan RPM as the driver reports it (`fan1_input`).
    pub fn rpm(&self) -> Option<i64> {
        read(&self.hwmon()?.join("fan1_input"))?.parse().ok()
    }

    /// (label, °C) for each hwmon temperature.
    pub fn temps(&self) -> Vec<(String, f64)> {
        let Some(hw) = self.hwmon() else { return Vec::new() };
        let mut out: Vec<(String, f64)> = (1..=8)
            .filter_map(|i| {
                let v: f64 = read(&hw.join(format!("temp{i}_input")))?.parse().ok()?;
                let label = read(&hw.join(format!("temp{i}_label"))).unwrap_or_else(|| format!("temp{i}"));
                Some((label, v / 1000.0))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn map(&self) -> io::Result<Mmio> {
        Mmio::open(&self.dir.join("resource0"))
    }

    /// Run `f` with the card held awake (runtime PM `on`), restoring the
    /// previous setting afterwards. Registers read all-ones while suspended.
    pub fn awake<T>(&self, f: impl FnOnce() -> T) -> io::Result<T> {
        let ctl = self.dir.join("power/control");
        let saved = read(&ctl);
        let pin = saved.as_deref().is_some_and(|s| s != "on");
        if pin {
            fs::write(&ctl, "on")?;
            let end = Instant::now() + Duration::from_secs(2);
            while read(&self.dir.join("power/runtime_status")).is_some_and(|s| s != "active") && Instant::now() < end {
                thread::sleep(Duration::from_millis(10));
            }
        }
        let out = f();
        if pin && let Some(s) = saved {
            let _ = fs::write(&ctl, s);
        }
        Ok(out)
    }
}

/// DG2 cards bound to a driver directory (normally `XE_DRIVER`).
pub fn find_in(driver_dir: &Path) -> Vec<Card> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(driver_dir)
        .map(|rd| rd.flatten().map(|e| e.path()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.join("resource0").exists() && hex(&p.join("device")).is_some_and(is_dg2))
        .map(|p| fs::canonicalize(&p).unwrap_or(p))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs.into_iter().map(|dir| Card { dir }).collect()
}

/// DG2 cards on the xe (or i915) driver.
pub fn find() -> Vec<Card> {
    let mut cards = find_in(Path::new(XE_DRIVER));
    cards.extend(find_in(Path::new(I915_DRIVER)));
    cards
}

/// The card at a PCI address ("0000:03:00.0" or "03:00.0"), or the only one.
pub fn select(address: Option<&str>) -> Result<Card, String> {
    let cards = find();
    match address {
        Some(a) => cards
            .into_iter()
            .find(|c| c.address() == a || c.address().ends_with(&format!(":{a}")) || c.address() == format!("0000:{a}"))
            .ok_or_else(|| format!("no Arc A-series card at {a}")),
        None => match cards.len() {
            0 => Err("no Arc A-series (DG2) card found on the xe or i915 driver".into()),
            1 => Ok(cards.into_iter().next().unwrap()),
            _ => Err(format!(
                "several cards found ({}); pick one with --device",
                cards.iter().map(Card::address).collect::<Vec<_>>().join(", ")
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dg2_ids() {
        for id in [0x56a0, 0x56a1, 0x56a2, 0x56a5, 0x5690, 0x4f80] {
            assert!(is_dg2(id), "{id:x}");
        }
        for id in [0xe20b, 0xe211, 0x7d55, 0x9a49] {
            assert!(!is_dg2(id), "{id:x}");
        }
    }
}
