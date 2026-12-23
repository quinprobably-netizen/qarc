//! The DG2 package power limits.
//!
//! `PACKAGE_RAPL_LIMIT` is a 64-bit register in the MCHBAR mirror. xe treats
//! it as 32 bits on DG2: the low dword is PL1 (hwmon `power2_max`), and the
//! high dword, which xe never reads or writes, is PL2. Both dwords use the
//! layout of the CPU's `MSR_PKG_POWER_LIMIT`. Measured on an Arc A580: PL2 is
//! a separate field, and it is the one that holds the clock down under load.

use crate::mmio::Mmio;

// xe: regs/xe_mchbar_regs.h, regs/xe_gt_regs.h.
pub const PACKAGE_POWER_SKU: usize = 0x145930;
pub const PACKAGE_POWER_SKU_UNIT: usize = 0x145938;
pub const PACKAGE_ENERGY_STATUS: usize = 0x14593c;
pub const PACKAGE_TEMPERATURE: usize = 0x145978;
pub const PACKAGE_RAPL_LIMIT: usize = 0x1459a0;
pub const PL2_LIMIT: usize = PACKAGE_RAPL_LIMIT + 4;
pub const GT0_PERF_LIMIT_REASONS: usize = 0x1381a8;

const LIMIT_VALUE: u32 = 0x7fff;
const LIMIT_ENABLE: u32 = 1 << 15;
const LIMIT_CLAMP: u32 = 1 << 16;
/// In the high dword only: the whole register is read-only until reset.
pub const LIMIT_LOCK: u32 = 1 << 31;

/// PL2 values this tool will write. Stock on the A580 is 150 W.
pub const PL2_RANGE_W: std::ops::RangeInclusive<u32> = 100..=190;

/// `GT0_PERF_LIMIT_REASONS` bits xe has names for. The same bits shifted up
/// by 16 are the sticky "has happened since cleared" log.
const REASONS: [(u32, &str); 8] =
    [(0, "prochot"), (1, "thermal"), (5, "ratl"), (6, "vr_thermalert"), (7, "vr_tdc"), (8, "pl4"), (10, "pl1"), (11, "pl2")];

/// The 2^-n units from `PACKAGE_POWER_SKU_UNIT`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Units {
    pub power: u32,
    pub energy: u32,
    pub time: u32,
}

impl Units {
    pub fn decode(reg: u32) -> Units {
        Units { power: reg & 0xf, energy: reg >> 8 & 0x1f, time: reg >> 16 & 0xf }
    }

    pub fn watts(self, raw: u32) -> f64 {
        (raw & LIMIT_VALUE) as f64 / (1u64 << self.power) as f64
    }

    pub fn joules(self, raw: u32) -> f64 {
        raw as f64 / (1u64 << self.energy) as f64
    }
}

/// One dword of the limit register, decoded.
#[derive(Debug, PartialEq)]
pub struct Limit {
    pub watts: f64,
    pub enabled: bool,
    pub clamp: bool,
    pub window_s: f64,
}

impl Limit {
    pub fn decode(dword: u32, u: Units) -> Limit {
        let (y, x) = (dword >> 17 & 0x1f, dword >> 22 & 0x3);
        Limit {
            watts: u.watts(dword),
            enabled: dword & LIMIT_ENABLE != 0,
            clamp: dword & LIMIT_CLAMP != 0,
            window_s: (4 + x) as f64 / 4.0 * (1u64 << y) as f64 / (1u64 << u.time) as f64,
        }
    }
}

/// The dword with only its 15-bit value replaced: enable, clamp, window and
/// lock stay as the firmware set them.
pub fn with_watts(dword: u32, watts: u32, u: Units) -> u32 {
    dword & !LIMIT_VALUE | (watts << u.power) & LIMIT_VALUE
}

/// Names of the set throttle-reason bits; unnamed ones print as `bitN`.
pub fn reason_names(bits: u32) -> String {
    let names: Vec<String> = (0..16)
        .filter(|b| bits & 1 << b != 0)
        .map(|b| REASONS.iter().find(|(k, _)| *k == b).map_or(format!("bit{b}"), |(_, n)| n.to_string()))
        .collect();
    if names.is_empty() { "none".into() } else { names.join("+") }
}

/// Parse a PL2 request: whole watts inside `PL2_RANGE_W`.
pub fn parse_pl2(arg: &str) -> Result<u32, String> {
    arg.parse::<u32>().ok().filter(|w| PL2_RANGE_W.contains(w)).ok_or(format!(
        "PL2 must be a whole number of watts in {}..={}, got {arg:?}",
        PL2_RANGE_W.start(),
        PL2_RANGE_W.end()
    ))
}

/// What `set_pl2` changed.
#[derive(Debug, PartialEq)]
pub struct Pl2Change {
    pub before: u32,
    pub after: u32,
}

/// Write PL2 and confirm the card kept it.
///
/// xe never touches this dword on DG2 (its PL1 accesses are 32-bit), so there
/// is no driver state to race with or to leave stale.
pub fn set_pl2(m: &Mmio, watts: u32) -> Result<Pl2Change, String> {
    if !PL2_RANGE_W.contains(&watts) {
        return Err(format!("{watts} W is outside {}..={} W", PL2_RANGE_W.start(), PL2_RANGE_W.end()));
    }
    let u = Units::decode(m.read32(PACKAGE_POWER_SKU_UNIT));
    let before = m.read32(PL2_LIMIT);
    if before == u32::MAX {
        return Err("the register reads all ones: the card is asleep".into());
    }
    if before & LIMIT_LOCK != 0 {
        return Err("the limit register is locked until the card resets".into());
    }
    if before & LIMIT_ENABLE == 0 {
        return Err(format!("PL2 is not enabled (raw {before:#010x}): not the layout this tool knows"));
    }
    if watts << u.power > LIMIT_VALUE {
        return Err(format!("{watts} W does not fit the register in the units the card reports (1/{} W)", 1u32 << u.power));
    }
    let want = with_watts(before, watts, u);
    m.write32(PL2_LIMIT, want);
    std::thread::sleep(std::time::Duration::from_millis(50));
    let after = m.read32(PL2_LIMIT);
    if after != want {
        return Err(format!("the card did not keep the value: wrote {want:#010x}, reads {after:#010x}"));
    }
    Ok(Pl2Change { before, after })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mmio::fake::FakeBar;

    /// The units an Arc A580 reports: 1/8 W, 1/16384 J, 1/1024 s.
    const U: Units = Units { power: 3, energy: 14, time: 10 };
    const UNIT_REG: u32 = 0x000a_0e03;
    /// Both limit dwords as read from a stock A580: 150 W, enabled, clamp, 28 s.
    const STOCK: u32 = 0x00dd_84b0;
    const BAR_LEN: u64 = 0x146000;

    fn bar(pl2: u32) -> FakeBar {
        FakeBar::new(BAR_LEN, &[(PACKAGE_POWER_SKU_UNIT, UNIT_REG), (PACKAGE_RAPL_LIMIT, STOCK), (PL2_LIMIT, pl2)])
    }

    #[test]
    fn units_come_from_the_three_fields() {
        assert_eq!(Units::decode(UNIT_REG), U);
        assert_eq!(U.joules(16384 * 3), 3.0);
    }

    #[test]
    fn the_stock_dword_decodes_to_150_watts_over_28_seconds() {
        assert_eq!(Limit::decode(STOCK, U), Limit { watts: 150.0, enabled: true, clamp: true, window_s: 28.0 });
    }

    #[test]
    fn the_lock_bit_is_not_part_of_the_value() {
        let l = Limit::decode(LIMIT_LOCK | (152 * 8), U);
        assert_eq!((l.watts, l.enabled, l.clamp), (152.0, false, false));
    }

    #[test]
    fn with_watts_replaces_only_the_value_bits() {
        assert_eq!(with_watts(STOCK, 175, U), 0x00dd_8578);
        assert_eq!(Limit::decode(with_watts(STOCK, 175, U), U), Limit { watts: 175.0, enabled: true, clamp: true, window_s: 28.0 });
        assert_eq!(with_watts(LIMIT_LOCK | STOCK, 100, U) & LIMIT_LOCK, LIMIT_LOCK);
    }

    #[test]
    fn reasons_are_named_by_bit_and_unnamed_bits_still_show() {
        assert_eq!(reason_names(0), "none");
        assert_eq!(reason_names(1 << 11), "pl2");
        assert_eq!(reason_names(1 << 1 | 1 << 10), "thermal+pl1");
        // The sticky half of 0x29000000, as read from the card.
        assert_eq!(reason_names(0x2900_0000 >> 16), "pl4+pl2+bit13");
    }

    #[test]
    fn pl2_requests_are_whole_watts_in_range() {
        assert_eq!(parse_pl2("150"), Ok(150));
        assert_eq!(parse_pl2("190"), Ok(190));
        for bad in ["191", "99", "0", "-5", "175.5", "max", ""] {
            assert!(parse_pl2(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn set_pl2_changes_pl2_and_leaves_pl1_alone() {
        let b = bar(STOCK);
        let change = set_pl2(&b.write(), 175).unwrap();
        assert_eq!(change, Pl2Change { before: STOCK, after: 0x00dd_8578 });
        let m = b.read();
        assert_eq!(m.read32(PL2_LIMIT), 0x00dd_8578);
        assert_eq!(m.read32(PACKAGE_RAPL_LIMIT), STOCK);
    }

    #[test]
    fn set_pl2_refuses_a_locked_disabled_or_sleeping_register() {
        for (pl2, why) in [(LIMIT_LOCK | STOCK, "locked"), (STOCK & !LIMIT_ENABLE, "not enabled"), (u32::MAX, "asleep")] {
            let b = bar(pl2);
            let err = set_pl2(&b.write(), 175).unwrap_err();
            assert!(err.contains(why), "{err}");
            assert_eq!(b.read().read32(PL2_LIMIT), pl2, "register changed despite refusal");
        }
    }

    #[test]
    fn set_pl2_refuses_units_the_value_does_not_fit() {
        // All ones (the card dropped out for one read), and 1/256 W units.
        for units in [u32::MAX, 0x000a_0e08] {
            let b = bar(STOCK);
            b.write().write32(PACKAGE_POWER_SKU_UNIT, units);
            let r = set_pl2(&b.write(), 175);
            assert!(r.as_ref().is_err_and(|e| e.contains("unit")), "{r:x?}");
            assert_eq!(b.read().read32(PL2_LIMIT), STOCK, "register changed despite refusal");
        }
    }

    #[test]
    fn set_pl2_refuses_watts_outside_the_range() {
        let b = bar(STOCK);
        assert!(set_pl2(&b.write(), 250).is_err());
        assert_eq!(b.read().read32(PL2_LIMIT), STOCK);
    }
}
