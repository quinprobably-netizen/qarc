//! Fan config for `qarc fan daemon`.
//!
//! `/etc/qarc/fan.conf` when that file exists, otherwise `/etc/arc-fan.conf`.
//! A new install creates only the first. `--config` replaces both.
//!
//! ```text
//! # one of:
//! curve = 50:30, 65:45, 75:65, 85:100
//! # fixed = 45
//! # stock = true          # leave the firmware's own curve
//!
//! # device = 0000:03:00.0  # only needed with several cards
//! # unsafe = false         # allow curves that never reach 100% by 95 °C
//! ```

use crate::curve;
use std::path::Path;

/// New installs. Used when it exists, and when neither file exists.
pub const PREFERRED_PATH: &str = "/etc/qarc/fan.conf";
/// arc-fan's path. Used only when `PREFERRED_PATH` is absent and this exists.
pub const LEGACY_PATH: &str = "/etc/arc-fan.conf";

/// Which path the daemon opens when `--config` is not passed.
pub fn default_path() -> &'static str {
    resolve_path(Path::new(PREFERRED_PATH).exists(), Path::new(LEGACY_PATH).exists())
}

fn resolve_path(preferred_exists: bool, legacy_exists: bool) -> &'static str {
    if preferred_exists {
        PREFERRED_PATH
    } else if legacy_exists {
        LEGACY_PATH
    } else {
        PREFERRED_PATH
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Curve(Vec<(u8, u8)>),
    Fixed(u8),
    Stock,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub mode: Mode,
    pub device: Option<String>,
    pub allow_unsafe: bool,
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut mode = None;
        let mut device = None;
        let mut allow_unsafe = false;
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (k, v) = line.split_once('=').ok_or_else(|| format!("line {}: expected key = value", n + 1))?;
            let (k, v) = (k.trim(), v.trim());
            let err = |e: String| format!("line {}: {e}", n + 1);
            let set = |m: &mut Option<Mode>, new: Mode| {
                if m.is_some() {
                    return Err(err("only one of curve, fixed, stock".into()));
                }
                *m = Some(new);
                Ok(())
            };
            match k {
                "curve" => set(&mut mode, Mode::Curve(curve::parse(v).map_err(err)?))?,
                "fixed" => {
                    let p: u8 = v.trim_end_matches('%').parse().ok().filter(|p| *p <= 100).ok_or_else(|| err("fixed is 0..=100".into()))?;
                    set(&mut mode, Mode::Fixed(p))?
                }
                "stock" => {
                    if parse_bool(v).ok_or_else(|| err("stock is true or false".into()))? {
                        set(&mut mode, Mode::Stock)?
                    }
                }
                "device" => device = Some(v.to_string()),
                "unsafe" => allow_unsafe = parse_bool(v).ok_or_else(|| err("unsafe is true or false".into()))?,
                other => return Err(err(format!("unknown key {other:?}"))),
            }
        }
        let cfg = Config { mode: mode.ok_or("set one of curve, fixed or stock")?, device, allow_unsafe };
        cfg.table()?;
        Ok(cfg)
    }

    /// The table to send; empty means the stock curve.
    pub fn table(&self) -> Result<Vec<(u8, u8)>, String> {
        match &self.mode {
            Mode::Curve(pts) => curve::table(pts, self.allow_unsafe),
            Mode::Fixed(p) if self.allow_unsafe => Ok(curve::fixed_unsafe(*p)),
            Mode::Fixed(p) => Ok(curve::fixed(*p)),
            Mode::Stock => Ok(Vec::new()),
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_config() {
        let c = Config::parse(include_str!("../qarc-fan.conf")).unwrap();
        assert!(matches!(c.mode, Mode::Curve(_)));
        assert!(!c.allow_unsafe);
    }

    #[test]
    fn modes() {
        assert_eq!(Config::parse("fixed = 45").unwrap().table().unwrap(), curve::fixed(45));
        assert!(Config::parse("stock = yes").unwrap().table().unwrap().is_empty());
        assert!(Config::parse("curve = 40:30,90:60").is_err(), "unsafe curve rejected");
        assert!(Config::parse("curve = 40:30,90:60\nunsafe = true").is_ok());
        assert!(Config::parse("fixed = 40\ncurve = 40:30,90:100").is_err());
        assert!(Config::parse("").is_err());
        assert!(Config::parse("speed = 3").is_err());
        assert_eq!(Config::parse("fixed = 50 # comment\ndevice = 03:00.0").unwrap().device.as_deref(), Some("03:00.0"));
    }

    #[test]
    fn config_path_prefers_the_new_file_and_falls_back() {
        assert_eq!(resolve_path(true, true), PREFERRED_PATH);
        assert_eq!(resolve_path(true, false), PREFERRED_PATH);
        assert_eq!(resolve_path(false, true), LEGACY_PATH);
        assert_eq!(resolve_path(false, false), PREFERRED_PATH);
    }
}
