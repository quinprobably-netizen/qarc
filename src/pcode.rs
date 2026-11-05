//! The GPU's PCODE mailbox over BAR0 MMIO, and the DG2 user fan table.
//!
//! Mailbox protocol (as in the kernel's drivers/gpu/drm/xe/xe_pcode.c):
//!   1. PCODE_MAILBOX must not have READY set (else it is busy)
//!   2. write DATA0, DATA1
//!   3. write MAILBOX = READY | param2 << 16 | param1 << 8 | command
//!   4. poll until READY clears; the low byte of MAILBOX is the status
//!
//! DG2 (Arc A-series) fan table, on command FAN_SPEED_CONTROL (0x7D):
//!   subcommand 1: number of points, 1..=10; 0 restores the stock curve.
//!                 Must come first: pairs written before it are not armed.
//!   subcommand 2: one call per pair of points, in order:
//!                 DATA0 = pt[i] | pt[i+1] << 16, pt = temp_c | speed_pct << 8
//! The firmware interpolates on GPU package temperature. Nothing can be
//! read back (every read returns 0), and the table is lost on S3 and reboot.
//!
//! Battlemage uses different subcommands (Intel's pending xe hwmon series);
//! they are not implemented here and do nothing useful on DG2.

use std::fs::OpenOptions;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

pub const PCODE_MAILBOX: usize = 0x138124;
pub const PCODE_DATA0: usize = 0x138128;
pub const PCODE_DATA1: usize = 0x13812C;
const PCODE_READY: u32 = 1 << 31;

/// DGFX_PCODE_STATUS: subcommand 0 reads the init status (bit 0 = done).
pub const PCODE_STATUS: u8 = 0x7E;
pub const FAN_SPEED_CONTROL: u8 = 0x7D;
pub const DG2_NUM_POINTS: u8 = 0x1;
pub const DG2_POINT_PAIR: u8 = 0x2;
pub const MAX_POINTS: usize = 10;

/// GPU package temperature (°C in bits 7:0) and fan tach pulse counter.
pub const PACKAGE_TEMPERATURE: usize = 0x145978;
pub const FAN_TACH: usize = 0x138140;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Busy,
    Timeout,
    /// Non-zero status byte.
    Status(u8),
    /// MMIO reads all-ones: the device is suspended or gone.
    Asleep,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Busy => write!(f, "PCODE mailbox busy"),
            Error::Timeout => write!(f, "PCODE mailbox timed out"),
            Error::Asleep => write!(f, "GPU registers read all-ones (runtime suspended?)"),
            Error::Status(s) => {
                let what = match s {
                    0x1 => "illegal command",
                    0x2 => "timed out",
                    0x3 => "illegal data",
                    0x4 => "illegal subcommand",
                    0x6 => "locked",
                    0x10 => "GT ratio out of range",
                    0x11 => "rejected",
                    _ => "unknown",
                };
                write!(f, "PCODE error {s:#x} ({what})")
            }
        }
    }
}

impl std::error::Error for Error {}

/// A mapped PCI BAR.
pub struct Mmio {
    ptr: *mut u8,
    len: usize,
}

// Plain device memory; callers serialise access.
unsafe impl Send for Mmio {}

impl Mmio {
    /// Map a BAR, e.g. /sys/bus/pci/devices/0000:03:00.0/resource0 (root only).
    pub fn open(resource: &Path) -> io::Result<Mmio> {
        let file = OpenOptions::new().read(true).write(true).open(resource)?;
        let len = file.metadata()?.len() as usize;
        if len < PACKAGE_TEMPERATURE + 4 {
            return Err(io::Error::other("BAR too small for the PCODE registers"));
        }
        // SAFETY: mapping a sysfs resource file of the checked length.
        let ptr = unsafe {
            libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0)
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Mmio { ptr: ptr.cast(), len })
    }

    pub fn read32(&self, off: usize) -> u32 {
        assert!(off + 4 <= self.len && off.is_multiple_of(4), "register {off:#x} out of range");
        // SAFETY: in bounds and aligned.
        unsafe { std::ptr::read_volatile(self.ptr.add(off).cast::<u32>()) }
    }

    fn write32(&self, off: usize, v: u32) {
        assert!(off + 4 <= self.len && off.is_multiple_of(4), "register {off:#x} out of range");
        // SAFETY: in bounds and aligned.
        unsafe { std::ptr::write_volatile(self.ptr.add(off).cast::<u32>(), v) }
    }

    fn wait_idle(&self, timeout: Duration) -> Result<u32, Error> {
        let end = Instant::now() + timeout;
        loop {
            let mb = self.read32(PCODE_MAILBOX);
            if mb == u32::MAX {
                return Err(Error::Asleep);
            }
            if mb & PCODE_READY == 0 {
                return Ok(mb);
            }
            if Instant::now() >= end {
                return Err(Error::Timeout);
            }
            thread::sleep(Duration::from_micros(50));
        }
    }

    /// One mailbox transaction; returns (DATA0, DATA1).
    ///
    /// The kernel serialises its own mailbox use with a lock we cannot take.
    /// Checking READY first makes a collision fail as `Busy` instead of
    /// interleaving; `request` retries.
    pub fn mailbox(&self, cmd: u8, param1: u8, param2: u8, data0: u32, data1: u32) -> Result<(u32, u32), Error> {
        match self.wait_idle(Duration::from_millis(20)) {
            Err(Error::Timeout) => return Err(Error::Busy),
            r => r?,
        };
        self.write32(PCODE_DATA0, data0);
        self.write32(PCODE_DATA1, data1);
        self.write32(PCODE_MAILBOX, PCODE_READY | (u32::from(param2) << 16) | (u32::from(param1) << 8) | u32::from(cmd));
        let mb = self.wait_idle(Duration::from_millis(100))?;
        let out = (self.read32(PCODE_DATA0), self.read32(PCODE_DATA1));
        match (mb & 0xff) as u8 {
            0 => Ok(out),
            s => Err(Error::Status(s)),
        }
    }

    /// `mailbox`, retrying while it is busy.
    pub fn request(&self, cmd: u8, param1: u8, param2: u8, data0: u32) -> Result<(u32, u32), Error> {
        for _ in 0..50 {
            match self.mailbox(cmd, param1, param2, data0, 0) {
                Err(Error::Busy) => thread::sleep(Duration::from_millis(2)),
                r => return r,
            }
        }
        Err(Error::Busy)
    }

    /// Install a DG2 user fan table; an empty table restores the stock curve.
    pub fn commit(&self, points: &[(u8, u8)]) -> Result<(), String> {
        validate(points)?;
        self.request(FAN_SPEED_CONTROL, DG2_NUM_POINTS, 0, points.len() as u32)
            .map_err(|e| format!("point count: {e}"))?;
        for (i, d) in pairs(points).into_iter().enumerate() {
            self.request(FAN_SPEED_CONTROL, DG2_POINT_PAIR, 0, d).map_err(|e| format!("points {}-{}: {e}", 2 * i, 2 * i + 1))?;
        }
        Ok(())
    }

    pub fn package_temp(&self) -> u32 {
        self.read32(PACKAGE_TEMPERATURE) & 0xff
    }
}

impl Drop for Mmio {
    fn drop(&mut self) {
        // SAFETY: our own mapping.
        unsafe { libc::munmap(self.ptr.cast(), self.len) };
    }
}

pub fn encode(temp: u8, speed: u8) -> u32 {
    u32::from(temp) | (u32::from(speed.min(100)) << 8)
}

pub fn validate(points: &[(u8, u8)]) -> Result<(), String> {
    if points.len() > MAX_POINTS {
        return Err(format!("at most {MAX_POINTS} points"));
    }
    if points.iter().any(|&(_, s)| s > 100) {
        return Err("speed is a percentage, 0..=100".into());
    }
    if points.windows(2).any(|w| w[1].0 < w[0].0 || w[1].1 < w[0].1) {
        return Err("temperatures and speeds must not decrease".into());
    }
    Ok(())
}

/// Points packed two per word, as subcommand 2 takes them.
pub fn pairs(points: &[(u8, u8)]) -> Vec<u32> {
    points.chunks(2).map(|c| encode(c[0].0, c[0].1) | c.get(1).map_or(0, |&(t, s)| encode(t, s) << 16)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_two_points_per_word() {
        let pts = [(40, 35), (60, 50), (80, 100)];
        assert_eq!(pairs(&pts), vec![(40 | 35 << 8) | ((60 | 50 << 8) << 16), 80 | 100 << 8]);
    }

    #[test]
    fn validation() {
        assert!(validate(&[(40, 35), (60, 50)]).is_ok());
        assert!(validate(&[]).is_ok(), "empty = stock curve");
        assert!(validate(&[(60, 50), (40, 60)]).is_err());
        assert!(validate(&[(40, 60), (60, 50)]).is_err());
        assert!(validate(&[(40, 101)]).is_err());
        assert!(validate(&[(0, 0); 11]).is_err());
    }

    #[test]
    fn speed_is_clamped_in_encoding() {
        assert_eq!(encode(50, 200) >> 8, 100);
    }
}
