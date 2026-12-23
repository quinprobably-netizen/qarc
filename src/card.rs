//! Finding DG2 cards in sysfs, and reading what the kernel already reports.

use crate::mmio::Mmio;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

pub const XE_DRIVER: &str = "/sys/bus/pci/drivers/xe";
pub const I915_DRIVER: &str = "/sys/bus/pci/drivers/i915";

/// PCI device IDs of DG2 (Alchemist) parts: A310 to A770, desktop and mobile.
pub fn is_dg2(device: u16) -> bool {
    (0x5690..=0x56c2).contains(&device) || (0x4f80..=0x4f88).contains(&device)
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn hex(path: &Path) -> Option<u16> {
    u16::from_str_radix(read(path)?.trim_start_matches("0x"), 16).ok()
}

pub struct Card {
    /// PCI device directory, e.g. `/sys/bus/pci/devices/0000:03:00.0`.
    pub dir: PathBuf,
}

impl Card {
    /// The device directory at `path`, if it is an Intel DG2 card.
    pub fn at(path: &Path) -> Option<Card> {
        let device = hex(&path.join("device"))?;
        (hex(&path.join("vendor"))? == 0x8086 && is_dg2(device)).then(|| Card { dir: path.to_path_buf() })
    }

    /// `$QARC_PCI` (a device directory) if set, else the only DG2 card
    /// bound to xe or i915.
    pub fn find() -> Result<Card, String> {
        if let Ok(p) = std::env::var("QARC_PCI") {
            return Card::at(Path::new(&p)).ok_or(format!("QARC_PCI={p} is not an Intel Arc A-series (DG2) card"));
        }
        Card::find_under(&[Path::new(XE_DRIVER), Path::new(I915_DRIVER)])
    }

    fn find_under(driver_dirs: &[&Path]) -> Result<Card, String> {
        let entries = driver_dirs.iter().filter_map(|d| fs::read_dir(d).ok()).flatten().flatten();
        let cards: Vec<Card> = entries.filter_map(|e| Card::at(&e.path())).collect();
        if cards.is_empty() {
            return Err("no Intel Arc A-series (DG2) card bound to xe or i915".into());
        }
        only(cards, "QARC_PCI=/sys/bus/pci/devices/ADDR")
    }

    pub fn device(&self) -> u16 {
        hex(&self.dir.join("device")).unwrap_or(0)
    }

    /// The registers read as all ones while the card is runtime-suspended.
    pub fn is_awake(&self) -> bool {
        read(&self.dir.join("power/runtime_status")).is_some_and(|s| s == "active")
    }

    pub fn resource0(&self) -> PathBuf {
        self.dir.join("resource0")
    }

    /// The granted clock in MHz (xe only).
    pub fn act_mhz(&self) -> Option<u32> {
        read(&self.dir.join("tile0/gt0/freq0/act_freq"))?.parse().ok()
    }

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

    /// Map BAR0 read-write. Root only. The mapping must cover the PCODE registers.
    pub fn map(&self) -> io::Result<Mmio> {
        Mmio::open(&self.resource0())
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
    select_from(find(), address)
}

fn select_from(cards: Vec<Card>, address: Option<&str>) -> Result<Card, String> {
    match address {
        Some(a) => cards
            .into_iter()
            .find(|c| c.address() == a || c.address().split_once(':').is_some_and(|(_, bus_dev_fn)| bus_dev_fn == a))
            .ok_or_else(|| format!("no Arc A-series card at {a}")),
        None => only(cards, "--device"),
    }
}

/// The only card there is: a write must never go to one picked by chance.
fn only(cards: Vec<Card>, option: &str) -> Result<Card, String> {
    match cards.len() {
        0 => Err("no Arc A-series (DG2) card found on the xe or i915 driver".into()),
        1 => Ok(cards.into_iter().next().unwrap()),
        _ => Err(format!(
            "several cards found ({}); pick one with {option}",
            cards.iter().map(Card::address).collect::<Vec<_>>().join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dg2_ids_cover_the_a_series_and_nothing_else() {
        for id in [0x56a2, 0x56a0, 0x56a1, 0x56a5, 0x5690, 0x56c2, 0x4f80, 0x4f88] {
            assert!(is_dg2(id), "{id:#06x}");
        }
        // Battlemage B580, a Tiger Lake iGPU, the A580's own audio function.
        for id in [0xe20b, 0xe211, 0x7d55, 0x9a49, 0x4f90] {
            assert!(!is_dg2(id), "{id:#06x}");
        }
    }

    #[test]
    fn a_card_is_selected_by_a_whole_pci_address() {
        let pick = |a| {
            let cards = ["0000:03:00.0", "0000:0a:00.0"].map(|n| Card { dir: Path::new("/nonexistent").join(n) });
            select_from(cards.into(), a).map(|c| c.address())
        };
        assert_eq!(pick(Some("0000:0a:00.0")).as_deref(), Ok("0000:0a:00.0"));
        assert_eq!(pick(Some("0a:00.0")).as_deref(), Ok("0000:0a:00.0"));
        assert!(pick(None).unwrap_err().contains("several cards"));
        for part in ["00.0", "0", "", ":0a:00.0", "0b:00.0"] {
            assert!(pick(Some(part)).is_err(), "{part:?} picked {:?}", pick(Some(part)));
        }
    }

    #[test]
    fn the_power_commands_refuse_to_guess_between_two_cards() {
        let root = std::env::temp_dir().join(format!("qarc-two-{}", std::process::id()));
        let (xe, i915) = (root.join("xe"), root.join("i915"));
        let add = |dir: PathBuf| {
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("vendor"), "0x8086\n").unwrap();
            fs::write(dir.join("device"), "0x56a2\n").unwrap();
        };
        let find = || Card::find_under(&[&xe, &i915]).map(|c| c.dir);
        assert!(find().unwrap_err().contains("bound to xe or i915"));
        add(i915.join("0000:0a:00.0"));
        assert_eq!(find(), Ok(i915.join("0000:0a:00.0")));
        add(xe.join("0000:03:00.0"));
        let two = find();
        fs::remove_dir_all(&root).unwrap();
        assert!(two.as_ref().is_err_and(|e| e.contains("0000:03:00.0, 0000:0a:00.0") && e.contains("QARC_PCI")), "{two:?}");
    }

    #[test]
    fn a_device_directory_is_accepted_only_for_an_intel_dg2_card() {
        let dir = std::env::temp_dir().join(format!("qarc-card-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let put = |vendor: &str, device: &str| {
            fs::write(dir.join("vendor"), vendor).unwrap();
            fs::write(dir.join("device"), device).unwrap();
        };
        put("0x8086\n", "0x56a2\n");
        assert_eq!(Card::at(&dir).map(|c| c.device()), Some(0x56a2));
        put("0x8086\n", "0xe20b\n");
        assert!(Card::at(&dir).is_none());
        put("0x1002\n", "0x56a2\n");
        assert!(Card::at(&dir).is_none());
        fs::remove_dir_all(&dir).unwrap();
    }
}
