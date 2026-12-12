//! Fan curves as the user writes them, and the tables sent to the card.

use crate::pcode::MAX_POINTS;

/// The firmware holds the last point's speed above it; like the reference
/// tool, a sentinel one degree above the last point is appended, so one of
/// the ten slots is reserved.
pub const MAX_USER_POINTS: usize = MAX_POINTS - 1;

/// Unless `--unsafe` is given, a curve must reach 100% by this temperature.
/// DG2 throttles around 90-100 °C; the hwmon `temp2` critical is ~97 °C.
pub const SAFE_FULL_SPEED_TEMP: u8 = 95;

/// Parse "40:30,60:50,80:100" (°C:percent).
pub fn parse(spec: &str) -> Result<Vec<(u8, u8)>, String> {
    let mut pts = Vec::new();
    for tok in spec.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let (t, s) = tok.split_once(':').ok_or_else(|| format!("{tok:?}: expected TEMP:PERCENT"))?;
        let t: u8 = t.trim().parse().map_err(|_| format!("{tok:?}: bad temperature"))?;
        let s: u8 = s.trim().trim_end_matches('%').parse().map_err(|_| format!("{tok:?}: bad percent"))?;
        if s > 100 {
            return Err(format!("{tok:?}: percent must be 0..=100"));
        }
        pts.push((t, s));
    }
    Ok(pts)
}

/// Check a user curve and build the table to send.
pub fn table(points: &[(u8, u8)], allow_unsafe: bool) -> Result<Vec<(u8, u8)>, String> {
    if points.is_empty() {
        return Err("a curve needs at least one point".into());
    }
    if points.len() > MAX_USER_POINTS {
        return Err(format!("at most {MAX_USER_POINTS} points"));
    }
    if points.windows(2).any(|w| w[1].0 <= w[0].0) {
        return Err("temperatures must increase".into());
    }
    if points.windows(2).any(|w| w[1].1 < w[0].1) {
        return Err("speeds must not decrease".into());
    }
    let &(last_t, last_s) = points.last().unwrap();
    if !allow_unsafe && !points.iter().any(|&(t, s)| s == 100 && t <= SAFE_FULL_SPEED_TEMP) {
        return Err(format!(
            "the curve must reach 100% by {SAFE_FULL_SPEED_TEMP} °C (add e.g. {SAFE_FULL_SPEED_TEMP}:100), or pass --unsafe"
        ));
    }
    let mut out = points.to_vec();
    out.push((last_t.saturating_add(1), last_s));
    Ok(out)
}

/// A fixed duty, still ramping to 100% between 85 and 95 °C: if nothing
/// re-applies the setting the card protects itself.
pub fn fixed(pct: u8) -> Vec<(u8, u8)> {
    let pct = pct.min(100);
    vec![(0, pct), (85, pct), (95, 100), (96, 100)]
}

/// Fixed duty with no hot ramp (`--unsafe`).
pub fn fixed_unsafe(pct: u8) -> Vec<(u8, u8)> {
    let pct = pct.min(100);
    vec![(0, pct), (110, pct)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcode::validate;

    #[test]
    fn parses_curve_specs() {
        assert_eq!(parse("40:30, 60:50,80:100%").unwrap(), vec![(40, 30), (60, 50), (80, 100)]);
        assert!(parse("40-30").is_err());
        assert!(parse("40:130").is_err());
        assert!(parse("400:30").is_err());
    }

    #[test]
    fn curve_table_appends_sentinel() {
        let t = table(&[(40, 30), (90, 100)], false).unwrap();
        assert_eq!(t, vec![(40, 30), (90, 100), (91, 100)]);
        assert!(validate(&t).is_ok());
    }

    #[test]
    fn unsafe_curves_need_opt_in() {
        assert!(table(&[(40, 30), (90, 60)], false).is_err(), "never reaches 100%");
        assert!(table(&[(40, 30), (99, 100)], false).is_err(), "100% too late");
        assert!(table(&[(40, 30), (90, 60)], true).is_ok());
    }

    #[test]
    fn curve_rules() {
        assert!(table(&[], false).is_err());
        assert!(table(&[(60, 30), (60, 100)], false).is_err(), "temps must increase");
        assert!(table(&[(40, 60), (90, 50)], true).is_err(), "speeds must not decrease");
        let ten: Vec<(u8, u8)> = (0..10).map(|i| (40 + i * 5, if i == 9 { 100 } else { 30 })).collect();
        assert!(table(&ten, false).is_err(), "ten user points leave no room for the sentinel");
    }

    #[test]
    fn fixed_tables_are_valid() {
        for p in [0, 40, 100] {
            assert!(validate(&fixed(p)).is_ok());
            assert!(validate(&fixed_unsafe(p)).is_ok());
        }
        assert_eq!(fixed(30).last(), Some(&(96, 100)));
    }
}
