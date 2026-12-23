//! qarc fan against an emulated card: BAR0 is a file, and a thread plays
//! PCODE, logging each FAN_SPEED_CONTROL request and completing it the way
//! an A580 does (mailbox cleared to 0, status 0).

use qarc::card::{self, Card};
use qarc::curve;
use std::fs;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAILBOX: usize = 0x138124;
const BAR: usize = 16 << 20;
static N: AtomicUsize = AtomicUsize::new(0);

struct FakeCard {
    root: PathBuf,
    card: Card,
    log: Arc<Mutex<Vec<(u8, u8, u32)>>>,
    busy_once: Arc<AtomicBool>,
    /// Fan requests to accept before refusing one with "illegal data".
    refuse_after: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FakeCard {
    fn new(device: &str) -> Self {
        let root = std::env::temp_dir().join(format!("qarc-fan-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let dir = root.join("xe/0000:03:00.0");
        fs::create_dir_all(dir.join("power")).unwrap();
        fs::write(dir.join("device"), format!("{device}\n")).unwrap();
        fs::write(dir.join("power/control"), "auto\n").unwrap();
        fs::write(dir.join("power/runtime_status"), "active\n").unwrap();
        fs::File::create(dir.join("resource0")).unwrap().set_len(BAR as u64).unwrap();
        let file = fs::OpenOptions::new().read(true).write(true).open(dir.join("resource0")).unwrap();
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), BAR, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0) } as usize;
        assert_ne!(ptr, libc::MAP_FAILED as usize);
        let (log, stop, busy_once) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let refuse_after = Arc::new(AtomicUsize::new(usize::MAX));
        let thread = {
            let (log, stop, busy_once, refuse_after) = (log.clone(), stop.clone(), busy_once.clone(), refuse_after.clone());
            thread::spawn(move || {
                let reg = |off: usize| (ptr + off) as *mut u32;
                while !stop.load(Ordering::Relaxed) {
                    let mb = unsafe { std::ptr::read_volatile(reg(MAILBOX)) };
                    if mb & (1 << 31) != 0 {
                        if busy_once.swap(false, Ordering::Relaxed) {
                            thread::sleep(Duration::from_millis(30)); // the kernel holds the mailbox
                        }
                        let data0 = unsafe { std::ptr::read_volatile(reg(MAILBOX + 4)) };
                        let mut status = 0;
                        if mb & 0xff == 0x7d {
                            log.lock().unwrap().push((((mb >> 8) & 0xff) as u8, ((mb >> 16) & 0xff) as u8, data0));
                            if refuse_after.fetch_sub(1, Ordering::Relaxed) == 0 {
                                status = 0x3;
                            }
                        }
                        unsafe { std::ptr::write_volatile(reg(MAILBOX + 4), u32::from(mb & 0xff == 0x7e)) };
                        unsafe { std::ptr::write_volatile(reg(MAILBOX), status) };
                    }
                    thread::sleep(Duration::from_micros(20));
                }
                unsafe { libc::munmap(ptr as *mut libc::c_void, BAR) };
            })
        };
        FakeCard { card: Card { dir }, root, log, busy_once, refuse_after, stop, thread: Some(thread) }
    }

    fn log(&self) -> Vec<(u8, u8, u32)> {
        self.log.lock().unwrap().clone()
    }
}

impl Drop for FakeCard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn finds_only_dg2_cards() {
    let a580 = FakeCard::new("0x56a2");
    let found = card::find_in(&a580.root.join("xe"));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].address(), "0000:03:00.0");
    let b580 = FakeCard::new("0xe20b");
    assert!(card::find_in(&b580.root.join("xe")).is_empty(), "Battlemage uses another protocol");
}

#[test]
fn curve_is_sent_count_first_then_pairs() {
    let fake = FakeCard::new("0x56a2");
    let m = fake.card.map().unwrap();
    let table = curve::table(&[(50, 30), (70, 55), (88, 100)], false).unwrap();
    m.commit(&table).unwrap();
    let p = |t: u32, s: u32| t | s << 8;
    assert_eq!(fake.log(), vec![
        (1, 0, 4),
        (2, 0, p(50, 30) | p(70, 55) << 16),
        (2, 0, p(88, 100) | p(89, 100) << 16),
    ]);
}

#[test]
fn auto_sends_zero_points() {
    let fake = FakeCard::new("0x56a2");
    fake.card.map().unwrap().commit(&[]).unwrap();
    assert_eq!(fake.log(), vec![(1, 0, 0)]);
}

#[test]
fn a_half_sent_curve_is_replaced_by_the_stock_curve() {
    let fake = FakeCard::new("0x56a2");
    let m = fake.card.map().unwrap();
    fake.refuse_after.store(2, Ordering::Relaxed); // the count and the first pair pass
    let err = m.commit(&curve::fixed(40)).unwrap_err();
    assert!(err.contains("points 2-3") && err.contains("illegal data"), "{err}");
    assert_eq!(fake.log().last(), Some(&(1, 0, 0)), "the card was left on a partial table");
}

#[test]
fn waits_out_a_busy_mailbox() {
    let fake = FakeCard::new("0x56a2");
    let m = fake.card.map().unwrap();
    m.commit(&curve::fixed(40)).unwrap();
    fake.busy_once.store(true, Ordering::Relaxed);
    m.commit(&curve::fixed(60)).unwrap();
    let log = fake.log();
    assert_eq!(log.len(), 6, "{log:?}");
    assert_eq!(log[3], (1, 0, 4));
    assert_eq!((log[4].2 >> 8) & 0xff, 60);
}

#[test]
fn awake_pins_runtime_pm_and_restores_it() {
    let fake = FakeCard::new("0x56a2");
    let ctl = fake.card.dir.join("power/control");
    let seen = fake.card.awake(|| fs::read_to_string(&ctl).unwrap()).unwrap();
    assert_eq!(seen.trim(), "on");
    assert_eq!(fs::read_to_string(&ctl).unwrap().trim(), "auto");
}

#[test]
fn reads_init_status() {
    let fake = FakeCard::new("0x56a2");
    let (d0, _) = fake.card.map().unwrap().request(0x7e, 0, 0, 0).unwrap();
    assert_eq!(d0, 1);
}
