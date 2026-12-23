//! qarc: the parts of an Intel Arc A-series (DG2) card that Linux's xe driver
//! keeps out of reach. Root only for writes.
//!
//!   qarc power [SECS]   read-only: decode PL1, PL2, the lock bit and the
//!                       throttle reasons, then log watts / clock / reason
//!                       twice a second for SECS
//!   qarc pl2 WATTS      WRITE the PL2 power limit (100..=190; stock 150).
//!                       A reboot restores stock.
//!   qarc fan ...        fan curve (see `qarc fan --help`)

use qarc::card::{self, Card};
use qarc::config::{self, Config};
use qarc::curve;
use qarc::mmio::Mmio;
use qarc::pcode::{self, FAN_TACH, PCODE_STATUS};
use qarc::rapl::{self, Limit, Units};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: qarc power [SECS] | qarc pl2 WATTS | qarc fan <command>";

const FAN_HELP: &str = "qarc fan: fan control for Intel Arc A-series (DG2) cards

usage: qarc fan [--device ADDR] [--unsafe] <command>

  status               card, temperatures, fan speed, last applied setting
  list                 Arc A-series cards found
  set PCT              fixed fan speed, 0..100 (ramps to 100% at 85-95 °C)
  curve T:P,...        fan curve on GPU temperature, e.g. 50:30,70:55,88:100
                       (up to 9 points; must reach 100% by 95 °C)
  auto                 hand the fan back to the card's stock curve (on every
                       card, unless --device picks one)
  daemon [--config F]  apply the fan config now and every 30 s (the setting
                       is lost on suspend); stock curve on exit
  check                read-only diagnostics

options:
  --device ADDR        PCI address (0000:03:00.0) when there are several cards
  --unsafe             allow curves that never reach 100% by 95 °C, and a
                       fixed speed without the hot ramp
  --config FILE        daemon only. Default: /etc/qarc/fan.conf if it exists,
                       otherwise /etc/arc-fan.conf if that exists

set, curve, auto, daemon and check need root. Settings last until reboot or
suspend; use the daemon (qarc-fan.service) to keep them.";

const STATE_FILE: &str = "/run/qarc-fan/applied";
const LEGACY_STATE_FILE: &str = "/run/arc-fan/applied";
/// omarchy-fand (github.com/quinprobably-netizen/omarchy-fans) drives the
/// same fan table when it runs.
const OMARCHY_FAND_SOCKET: &str = "/run/omarchy-fans/control.sock";
const REFRESH: Duration = Duration::from_secs(30);

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn die(msg: impl std::fmt::Display) -> ! {
    eprintln!("qarc: {msg}");
    std::process::exit(1)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--version") {
        println!("qarc {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.first().is_some_and(|a| a == "fan") {
        fan(args.into_iter().skip(1).collect());
        return ExitCode::SUCCESS;
    }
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

fn open(card: &Card, writable: bool) -> Result<Mmio, String> {
    if !card.is_awake() {
        return Err(format!("{} is runtime-suspended; wake it first", card.dir.display()));
    }
    let res = card.resource0();
    let mmio = if writable { Mmio::open_write(&res) } else { Mmio::open_read(&res) };
    let mmio = mmio.map_err(|e| format!("{}: {e} (qarc needs root)", res.display()))?;
    if mmio.read32(rapl::PL2_LIMIT) == u32::MAX {
        return Err(format!("{}: the registers read all ones: the card is asleep or gone", card.dir.display()));
    }
    Ok(mmio)
}

fn limit_line(name: &str, dword: u32, u: Units) -> String {
    let l = Limit::decode(dword, u);
    format!("{name}  {:>6.1} W  {}  clamp={}  window {:.3} s", l.watts, if l.enabled { "enabled " } else { "disabled" }, l.clamp as u8, l.window_s)
}

fn power(secs: u64) -> Result<(), String> {
    let card = Card::find()?;
    let m = open(&card, false)?;
    let u = Units::decode(m.read32(rapl::PACKAGE_POWER_SKU_UNIT));
    let (pl1, pl2) = (m.read32(rapl::PACKAGE_RAPL_LIMIT), m.read32(rapl::PL2_LIMIT));
    let (sku_lo, sku_hi) = (m.read32(rapl::PACKAGE_POWER_SKU), m.read32(rapl::PACKAGE_POWER_SKU + 4));
    println!("card     {}  8086:{:04x}", card.dir.display(), card.device());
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
    let mut prev = Some((m.read32(rapl::PACKAGE_ENERGY_STATUS), Instant::now()));
    for tick in 1..=secs * 2 {
        std::thread::sleep(Duration::from_millis(500));
        println!("{:>6.1} {}", tick as f64 / 2.0, log_row(&m, u, &mut prev, card.act_mhz().unwrap_or(0)));
    }
    Ok(())
}

/// One line of the power log. `prev` is the last energy reading, dropped when
/// the card falls asleep: its registers then read all ones.
fn log_row(m: &Mmio, u: Units, prev: &mut Option<(u32, Instant)>, mhz: u32) -> String {
    let (energy, now) = (m.read32(rapl::PACKAGE_ENERGY_STATUS), Instant::now());
    let (reasons, temp) = (m.read32(rapl::GT0_PERF_LIMIT_REASONS), m.read32(pcode::PACKAGE_TEMPERATURE));
    if energy == u32::MAX || temp == u32::MAX {
        *prev = None;
        return "asleep: the registers read all ones".into();
    }
    let watts = prev.replace((energy, now)).map_or("-".into(), |(before, at)| {
        format!("{:.1}", u.joules(energy.wrapping_sub(before)) / now.duration_since(at).as_secs_f64())
    });
    format!("{watts:>6} {mhz:>5} {:>3}  {}", temp & 0xff, rapl::reason_names(reasons))
}

fn pl2(watts: u32) -> Result<(), String> {
    let m = open(&Card::find()?, true)?;
    let u = Units::decode(m.read32(rapl::PACKAGE_POWER_SKU_UNIT));
    let change = rapl::set_pl2(&m, watts)?;
    println!("PL2 {:.1} W -> {:.1} W  (raw {:#010x} -> {:#010x})", u.watts(change.before), u.watts(change.after), change.before, change.after);
    Ok(())
}

fn map(card: &Card) -> Result<Mmio, String> {
    card.map().map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            return "permission denied: run as root".into();
        }
        format!("cannot map {}/resource0: {e}", card.dir.display())
    })
}

fn describe(table: &[(u8, u8)]) -> String {
    if table.is_empty() {
        return "stock firmware curve".into();
    }
    table.iter().map(|(t, s)| format!("{t}°:{s}%")).collect::<Vec<_>>().join(" ")
}

fn apply(card: &Card, mmio: &Mmio, table: &[(u8, u8)]) -> Result<(), String> {
    card.awake(|| mmio.commit(table)).map_err(|e| format!("runtime PM: {e}"))??;
    let _ = std::fs::create_dir_all(Path::new(STATE_FILE).parent().unwrap());
    let _ = std::fs::write(STATE_FILE, format!("{} {}\n", unix_time(), describe(table)));
    Ok(())
}

/// `apply` for the one-shot commands.
fn send(card: &Card, table: &[(u8, u8)]) -> Result<(), String> {
    warn_if_omarchy_fand();
    apply(card, &map(card)?, table)
}

/// The cards `fan auto` hands back: without --device, all of them. systemd
/// runs it after a daemon crash, when only the config knew which card it was.
fn auto_cards(device: Option<&str>, found: Vec<Card>) -> Result<Vec<Card>, String> {
    if device.is_none() && found.len() > 1 { Ok(found) } else { card::select(device).map(|c| vec![c]) }
}

/// Run `f` on every card, even after one fails.
fn on_each(cards: &[Card], f: impl Fn(&Card) -> Result<(), String>) -> Result<(), String> {
    let errors: Vec<String> = cards.iter().filter_map(|c| f(c).err().map(|e| format!("{}: {e}", c.address()))).collect();
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

/// omarchy-fand is listening (a leftover socket file alone does not count).
fn omarchy_fand_running() -> bool {
    std::os::unix::net::UnixStream::connect(OMARCHY_FAND_SOCKET).is_ok()
}

fn warn_if_omarchy_fand() {
    if omarchy_fand_running() {
        eprintln!(
            "qarc: warning: omarchy-fand is running and drives this fan too; it will overwrite \
             this within 30 s. Use `omarchy-fans` instead, or stop omarchy-fand."
        );
    }
}

fn unix_time() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn read_state() -> Option<String> {
    std::fs::read_to_string(STATE_FILE).ok().or_else(|| std::fs::read_to_string(LEGACY_STATE_FILE).ok())
}

fn fan(mut args: Vec<String>) {
    let mut take = |flag: &str, value: bool| -> Option<String> {
        let i = args.iter().position(|a| a == flag)?;
        args.remove(i);
        if value {
            if i < args.len() { Some(args.remove(i)) } else { die(format!("{flag} needs a value")) }
        } else {
            Some(String::new())
        }
    };
    let device = take("--device", true);
    let allow_unsafe = take("--unsafe", false).is_some();
    let config_path = take("--config", true).map(PathBuf::from);
    if take("--help", false).is_some() || take("-h", false).is_some() {
        println!("{FAN_HELP}");
        return;
    }
    if take("--version", false).is_some() {
        println!("qarc {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let cmd = if args.is_empty() { "status".to_string() } else { args.remove(0) };
    let card = || card::select(device.as_deref()).unwrap_or_else(|e| die(e));

    match cmd.as_str() {
        "list" => {
            let cards = card::find();
            if cards.is_empty() {
                println!("no Arc A-series (DG2) card found");
            }
            for c in cards {
                println!("{}  {}  driver {}", c.address(), c.ids(), c.driver());
            }
        }
        "status" => status(&card()),
        "set" => {
            let pct: u8 = args.first().and_then(|a| a.trim_end_matches('%').parse().ok()).filter(|p| *p <= 100)
                .unwrap_or_else(|| die("usage: qarc fan set PCT (0..100)"));
            let table = if allow_unsafe { curve::fixed_unsafe(pct) } else { curve::fixed(pct) };
            send(&card(), &table).unwrap_or_else(|e| die(e));
            println!("fan set to {pct}%: {}", describe(&table));
        }
        "curve" => {
            let spec = args.first().unwrap_or_else(|| die("usage: qarc fan curve T:P,T:P,..."));
            let table = curve::parse(spec).and_then(|p| curve::table(&p, allow_unsafe)).unwrap_or_else(|e| die(e));
            send(&card(), &table).unwrap_or_else(|e| die(e));
            println!("fan curve: {}", describe(&table));
        }
        "auto" => {
            auto_cards(device.as_deref(), card::find()).and_then(|cards| on_each(&cards, |c| send(c, &[]))).unwrap_or_else(|e| die(e));
            println!("stock firmware curve restored");
        }
        "daemon" => daemon(device.as_deref(), &config_path.unwrap_or_else(|| config::default_path().into())),
        "check" => check(&card()),
        other => die(format!("unknown command {other:?} (see qarc fan --help)")),
    }
}

fn status(c: &Card) {
    println!("{}  {}  driver {}", c.address(), c.ids(), c.driver());
    let temps = c.temps();
    if !temps.is_empty() {
        println!("  {}", temps.iter().map(|(l, v)| format!("{l} {v:.0}°C")).collect::<Vec<_>>().join("  "));
    }
    println!("  fan {}", c.rpm().map_or("— (no hwmon fan1_input)".into(), |r| format!("{r} rpm")));
    match read_state() {
        Some(s) => {
            let (at, what) = s.trim().split_once(' ').unwrap_or(("0", s.trim()));
            let age = unix_time().saturating_sub(at.parse().unwrap_or(0));
            println!("  applied {what} ({age} s ago)");
        }
        None => println!("  applied: nothing this boot (stock firmware curve)"),
    }
}

/// Read-only: registers the kernel reads anyway, plus PCODE's init status.
fn check(c: &Card) {
    let m = map(c).unwrap_or_else(|e| die(e));
    let (init, temp, rpm) = measure(c, &m, Duration::from_secs(2)).unwrap_or_else(|e| die(e));
    println!("{}  {}  driver {}", c.address(), c.ids(), c.driver());
    println!("  package temperature (MMIO)  {temp}°C");
    match init {
        Ok((d0, _)) if d0 & 1 == 1 => println!("  PCODE mailbox               ok (init complete)"),
        Ok((d0, _)) => println!("  PCODE mailbox               answered, init status {d0:#x}"),
        Err(e) => println!("  PCODE mailbox               {e}"),
    }
    println!("  fan (tach counter)          {rpm:.0} rpm");
}

type Transaction = Result<(u32, u32), pcode::Error>;

/// PCODE's init status, the package temperature, and the fan speed over `window`.
fn measure(c: &Card, m: &Mmio, window: Duration) -> std::io::Result<(Transaction, u32, f64)> {
    c.awake(|| {
        let (init, temp) = (m.request(PCODE_STATUS, 0, 0, 0), m.package_temp());
        let (first, start) = (m.read32(FAN_TACH), Instant::now());
        std::thread::sleep(window);
        let pulses = m.read32(FAN_TACH).wrapping_sub(first);
        (init, temp, f64::from(pulses) / 2.0 * 60.0 / start.elapsed().as_secs_f64())
    })
}

fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn daemon(device: Option<&str>, path: &Path) {
    // SAFETY: async-signal-safe handler that only sets an atomic.
    unsafe {
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
    }
    if omarchy_fand_running() {
        die("omarchy-fand is running and drives this fan; stop it first (systemctl stop omarchy-fand)");
    }
    let mut cfg = load(path).unwrap_or_else(|e| die(e));
    let card = card::select(device.or(cfg.device.as_deref())).unwrap_or_else(|e| die(e));
    let mmio = map(&card).unwrap_or_else(|e| die(e));
    eprintln!("qarc fan {}: {} {} config {}", env!("CARGO_PKG_VERSION"), card.address(), card.ids(), path.display());
    let mut last = String::new();
    while !STOP.load(Ordering::Relaxed) {
        match load(path) {
            Ok(c) => cfg = c,
            Err(e) => eprintln!("warning: keeping the previous setting: {e}"),
        }
        let table = cfg.table().expect("validated when parsed");
        match apply(&card, &mmio, &table) {
            Ok(()) => {
                let now = describe(&table);
                if now != last {
                    eprintln!("applied {now}");
                    last = now;
                }
            }
            Err(e) => eprintln!("warning: {e}"),
        }
        let start = Instant::now();
        while !STOP.load(Ordering::Relaxed) && start.elapsed() < REFRESH {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    match apply(&card, &mmio, &[]) {
        Ok(()) => eprintln!("stock firmware curve restored"),
        Err(e) => eprintln!("error: could not restore the stock curve: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A device directory in the temp dir, with a file as BAR0.
    fn fake_card(name: &str) -> Card {
        let dir = std::env::temp_dir().join(format!("qarc-main-{name}-{}", std::process::id()));
        fs::create_dir_all(dir.join("power")).unwrap();
        fs::write(dir.join("power/control"), "auto\n").unwrap();
        fs::write(dir.join("power/runtime_status"), "active\n").unwrap();
        fs::File::create(dir.join("resource0")).unwrap().set_len(0x146000).unwrap();
        Card { dir }
    }

    #[test]
    fn a_card_that_drops_out_is_not_read_as_limits_or_watts() {
        let c = fake_card("asleep");
        let bar = c.map().unwrap();
        let fill = |v: u32| {
            for reg in [rapl::PACKAGE_ENERGY_STATUS, pcode::PACKAGE_TEMPERATURE, rapl::PL2_LIMIT, rapl::GT0_PERF_LIMIT_REASONS] {
                bar.write32(reg, v);
            }
        };
        let u = Units { power: 3, energy: 14, time: 10 };
        // Long enough ago that a busy machine's delay does not show in the watts.
        let start = Instant::now() - Duration::from_secs(1000);
        let (mut prev, mut rows) = (Some((0, start)), Vec::new());
        for v in [16384 * 100_000, u32::MAX, 5, 5] {
            fill(v);
            rows.push(log_row(&bar, u, &mut prev, 2100));
        }
        fill(5);
        assert!(open(&c, false).is_ok());
        fill(u32::MAX);
        let opened = open(&c, false).map(|_| "opened");
        fs::remove_dir_all(&c.dir).unwrap();
        assert!(rows[0].trim_start().starts_with("100.0  2100"), "{rows:#?}");
        assert!(rows[1].contains("all ones"), "{rows:#?}");
        assert!(rows[2].trim_start().starts_with("-  2100"), "no baseline after waking: {rows:#?}");
        assert!(rows[3].trim_start().starts_with("0.0  2100"), "{rows:#?}");
        assert!(opened.as_ref().is_err_and(|e| e.contains("all ones")), "{opened:?}");
    }

    #[test]
    fn auto_without_a_device_restores_every_card_even_if_one_fails() {
        let found = ["0000:03:00.0", "0000:0a:00.0"].map(|a| Card { dir: Path::new("/nonexistent").join(a) });
        let cards = auto_cards(None, found.into()).unwrap();
        let sent = std::cell::RefCell::new(Vec::new());
        let r = on_each(&cards, |c| {
            sent.borrow_mut().push(c.address());
            if c.address().contains(":03:") { Err("PCODE mailbox busy".into()) } else { Ok(()) }
        });
        assert_eq!(*sent.borrow(), ["0000:03:00.0", "0000:0a:00.0"]);
        assert_eq!(r, Err("0000:03:00.0: PCODE mailbox busy".into()));
    }

    #[test]
    fn the_tach_is_read_while_the_card_is_held_awake() {
        let c = fake_card("tach");
        let m = c.map().unwrap();
        // The card suspends (all ones) as soon as nothing holds it awake.
        let done = AtomicBool::new(false);
        let rpm = std::thread::scope(|s| {
            s.spawn(|| {
                let (bar, mut pulses) = (c.map().unwrap(), 0);
                while !done.load(Ordering::Relaxed) {
                    let held = fs::read_to_string(c.dir.join("power/control")).unwrap().trim() != "auto";
                    pulses += 1;
                    bar.write32(FAN_TACH, if held { pulses } else { u32::MAX });
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            std::thread::sleep(Duration::from_millis(20));
            let r = measure(&c, &m, Duration::from_millis(100));
            done.store(true, Ordering::Relaxed);
            r.unwrap().2
        });
        fs::remove_dir_all(&c.dir).unwrap();
        // At most one pulse per ms: 30000 rpm.
        assert!(rpm > 0.0 && rpm <= 40_000.0, "{rpm} rpm");
    }
}
