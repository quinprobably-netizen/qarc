//! Finding the card in sysfs.

use std::path::{Path, PathBuf};

pub struct Card {
    /// `/sys/bus/pci/devices/<addr>`.
    pub path: PathBuf,
    pub device: u16,
}

/// DG2 / Alchemist PCI device ids (A310 to A770, desktop and mobile).
pub fn is_dg2(device: u16) -> bool {
    (0x5690..=0x56c2).contains(&device) || (0x4f80..=0x4f88).contains(&device)
}

fn hex_id(path: &Path) -> Option<u16> {
    let s = std::fs::read_to_string(path).ok()?;
    u16::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()
}

impl Card {
    /// The device directory at `path`, if it is an Intel DG2 card.
    pub fn at(path: &Path) -> Option<Card> {
        let device = hex_id(&path.join("device"))?;
        (hex_id(&path.join("vendor"))? == 0x8086 && is_dg2(device)).then(|| Card { path: path.to_path_buf(), device })
    }

    /// `$QARC_PCI` (a device directory) if set, else the first DG2 card
    /// bound to xe or i915.
    pub fn find() -> Result<Card, String> {
        if let Ok(p) = std::env::var("QARC_PCI") {
            return Card::at(Path::new(&p)).ok_or(format!("QARC_PCI={p} is not an Intel Arc A-series (DG2) card"));
        }
        for driver in ["xe", "i915"] {
            let Ok(dir) = std::fs::read_dir(format!("/sys/bus/pci/drivers/{driver}")) else { continue };
            if let Some(card) = dir.flatten().find_map(|e| Card::at(&e.path())) {
                return Ok(card);
            }
        }
        Err("no Intel Arc A-series (DG2) card bound to xe or i915".into())
    }

    /// The registers read as all ones while the card is runtime-suspended.
    pub fn is_awake(&self) -> bool {
        std::fs::read_to_string(self.path.join("power/runtime_status")).is_ok_and(|s| s.trim() == "active")
    }

    pub fn resource0(&self) -> PathBuf {
        self.path.join("resource0")
    }

    /// The granted clock in MHz (xe only).
    pub fn act_mhz(&self) -> Option<u32> {
        std::fs::read_to_string(self.path.join("tile0/gt0/freq0/act_freq")).ok()?.trim().parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dg2_ids_cover_the_a_series_and_nothing_else() {
        for id in [0x56a2, 0x56a0, 0x56a1, 0x5690, 0x56c2, 0x4f80, 0x4f88] {
            assert!(is_dg2(id), "{id:#06x}");
        }
        // Battlemage B580, a Tiger Lake iGPU, the A580's own audio function.
        for id in [0xe20b, 0x9a49, 0x4f90] {
            assert!(!is_dg2(id), "{id:#06x}");
        }
    }

    #[test]
    fn a_device_directory_is_accepted_only_for_an_intel_dg2_card() {
        let dir = std::env::temp_dir().join(format!("qarc-card-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let put = |vendor: &str, device: &str| {
            std::fs::write(dir.join("vendor"), vendor).unwrap();
            std::fs::write(dir.join("device"), device).unwrap();
        };
        put("0x8086\n", "0x56a2\n");
        assert_eq!(Card::at(&dir).map(|c| c.device), Some(0x56a2));
        put("0x8086\n", "0xe20b\n");
        assert!(Card::at(&dir).is_none());
        put("0x1002\n", "0x56a2\n");
        assert!(Card::at(&dir).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
