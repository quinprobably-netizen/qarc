//! qarc: the parts of an Intel Arc A-series (DG2) card that Linux's xe driver
//! keeps out of reach. Root only.
//!
//!   qarc power [SECS]   read-only: decode PL1, PL2, the lock bit and the
//!                       throttle reasons, then log watts / clock / reason
//!                       twice a second for SECS
//!   qarc pl2 WATTS      WRITE the PL2 power limit (100..=190; stock 150).
//!                       A reboot restores stock.

mod card;
mod mmio;
mod rapl;

use card::Card;
use mmio::Mmio;
use rapl::{Limit, Units};
use std::process::ExitCode;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: qarc power [SECS] | qarc pl2 WATTS";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let run = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["power"] => power(0),
        ["power", secs] => secs.parse().map_err(|_| format!("SECS must be a whole number, got {secs:?}")).and_then(power),
        ["pl2", watts] => rapl::parse_pl2(watts).and_then(pl2),
        ["help" | "-h" | "--help"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("qarc: {e}");
            ExitCode::FAILURE
        }
    }
}

fn open(writable: bool) -> Result<(Card, Mmio), String> {
    let card = Card::find()?;
    if !card.is_awake() {
        return Err(format!("{} is runtime-suspended; wake it first", card.path.display()));
    }
    let res = card.resource0();
    let mmio = if writable { Mmio::open_write(&res) } else { Mmio::open_read(&res) };
    let mmio = mmio.map_err(|e| format!("{}: {e} (qarc needs root)", res.display()))?;
    Ok((card, mmio))
}

fn limit_line(name: &str, dword: u32, u: Units) -> String {
    let l = Limit::decode(dword, u);
    format!("{name}  {:>6.1} W  {}  clamp={}  window {:.3} s", l.watts, if l.enabled { "enabled " } else { "disabled" }, l.clamp as u8, l.window_s)
}

fn power(secs: u64) -> Result<(), String> {
    let (card, m) = open(false)?;
    let u = Units::decode(m.read32(rapl::PACKAGE_POWER_SKU_UNIT));
    let (pl1, pl2) = (m.read32(rapl::PACKAGE_RAPL_LIMIT), m.read32(rapl::PL2_LIMIT));
    let (sku_lo, sku_hi) = (m.read32(rapl::PACKAGE_POWER_SKU), m.read32(rapl::PACKAGE_POWER_SKU + 4));
    println!("card     {}  8086:{:04x}", card.path.display(), card.device);
    println!("units    power 1/{} W  energy 1/{} J  time 1/{} s", 1u64 << u.power, 1u64 << u.energy, 1u64 << u.time);
    println!("raw      pl1={pl1:#010x}  pl2={pl2:#010x}");
    println!("{}", limit_line("PL1    ", pl1, u));
    println!("{}", limit_line("PL2    ", pl2, u));
    println!("lock     {}", if pl2 & rapl::LIMIT_LOCK != 0 { "SET: read-only until the card resets" } else { "clear: the register accepts writes" });
    println!("sku      tdp {:.1} W  min {:.1} W  max {:.1} W  (raw {sku_lo:#010x} {sku_hi:#010x})", u.watts(sku_lo), u.watts(sku_lo >> 16), u.watts(sku_hi));
    let r = m.read32(rapl::GT0_PERF_LIMIT_REASONS);
    println!("limited  now {}  since-cleared {}  (raw {r:#010x})", rapl::reason_names(r), rapl::reason_names(r >> 16));
    if secs == 0 {
        return Ok(());
    }
    println!("     t      W   MHz  °C  limited-by");
    let (mut prev, mut last) = (m.read32(rapl::PACKAGE_ENERGY_STATUS), Instant::now());
    for tick in 1..=secs * 2 {
        std::thread::sleep(Duration::from_millis(500));
        let energy = m.read32(rapl::PACKAGE_ENERGY_STATUS);
        let now = Instant::now();
        let watts = u.joules(energy.wrapping_sub(prev)) / now.duration_since(last).as_secs_f64();
        (prev, last) = (energy, now);
        println!(
            "{:>6.1} {watts:>6.1} {:>5} {:>3}  {}",
            tick as f64 / 2.0,
            card.act_mhz().unwrap_or(0),
            m.read32(rapl::PACKAGE_TEMPERATURE) & 0xff,
            rapl::reason_names(m.read32(rapl::GT0_PERF_LIMIT_REASONS))
        );
    }
    Ok(())
}

fn pl2(watts: u32) -> Result<(), String> {
    let (_, m) = open(true)?;
    let u = Units::decode(m.read32(rapl::PACKAGE_POWER_SKU_UNIT));
    let change = rapl::set_pl2(&m, watts)?;
    println!("PL2 {:.1} W -> {:.1} W  (raw {:#010x} -> {:#010x})", u.watts(change.before), u.watts(change.after), change.before, change.after);
    Ok(())
}
