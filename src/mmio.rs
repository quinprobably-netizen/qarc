//! A mapped PCI BAR (`/sys/bus/pci/devices/<addr>/resource0`, root only).

use std::fs::OpenOptions;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;

/// Package-temperature register, the highest offset the fan path touches.
const FAN_BAR_END: usize = 0x145978 + 4;

pub struct Mmio {
    ptr: *mut u8,
    len: usize,
    writable: bool,
}

// SAFETY: the mapping is owned exclusively by this value. Send moves that
// ownership to another thread; Mmio is not Sync, so two threads cannot use
// one mapping at once. Callers (the fan worker) keep it on a single thread.
unsafe impl Send for Mmio {}

impl Mmio {
    /// Map for reading only: the kernel refuses any write through it.
    pub fn open_read(resource: &Path) -> io::Result<Mmio> {
        Mmio::open_inner(resource, false)
    }

    pub fn open_write(resource: &Path) -> io::Result<Mmio> {
        Mmio::open_inner(resource, true)
    }

    /// Map read-write, and require the BAR to cover the PCODE fan registers.
    /// This is the mapping `qarc fan` and the mailbox use.
    pub fn open(resource: &Path) -> io::Result<Mmio> {
        let mmio = Mmio::open_write(resource)?;
        if mmio.len < FAN_BAR_END {
            return Err(io::Error::other("BAR too small for the PCODE registers"));
        }
        Ok(mmio)
    }

    fn open_inner(resource: &Path, writable: bool) -> io::Result<Mmio> {
        let file = OpenOptions::new().read(true).write(writable).open(resource)?;
        let len = file.metadata()?.len() as usize;
        if len == 0 {
            return Err(io::Error::other("empty resource file"));
        }
        let prot = if writable { libc::PROT_READ | libc::PROT_WRITE } else { libc::PROT_READ };
        // SAFETY: mapping a file of the length just read; the result is checked.
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, prot, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Mmio { ptr: ptr.cast(), len, writable })
    }

    fn check(&self, off: usize) {
        assert!(off.is_multiple_of(4) && off + 4 <= self.len, "register {off:#x} is outside the {:#x}-byte BAR", self.len);
    }

    pub fn read32(&self, off: usize) -> u32 {
        self.check(off);
        // SAFETY: aligned and in bounds.
        unsafe { std::ptr::read_volatile(self.ptr.add(off).cast::<u32>()) }
    }

    pub fn write32(&self, off: usize, value: u32) {
        self.check(off);
        assert!(self.writable, "write to {off:#x} through a read-only mapping");
        // SAFETY: aligned, in bounds, and the mapping is writable.
        unsafe { std::ptr::write_volatile(self.ptr.add(off).cast::<u32>(), value) }
    }
}

impl Drop for Mmio {
    fn drop(&mut self) {
        // SAFETY: the mapping made in `open_inner`, unmapped once.
        unsafe { libc::munmap(self.ptr.cast(), self.len) };
    }
}

/// A file-backed stand-in for a BAR, for tests.
#[cfg(test)]
pub mod fake {
    use super::Mmio;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub struct FakeBar {
        pub path: PathBuf,
    }

    impl FakeBar {
        /// A zero-filled file of `len` bytes with `regs` written into it.
        pub fn new(len: u64, regs: &[(usize, u32)]) -> FakeBar {
            static N: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!("qarc-bar-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            std::fs::File::create(&path).unwrap().set_len(len).unwrap();
            let bar = FakeBar { path };
            let m = bar.write();
            for &(off, v) in regs {
                m.write32(off, v);
            }
            bar
        }

        pub fn read(&self) -> Mmio {
            Mmio::open_read(&self.path).unwrap()
        }

        pub fn write(&self) -> Mmio {
            Mmio::open_write(&self.path).unwrap()
        }
    }

    impl Drop for FakeBar {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeBar;
    use super::Mmio;

    #[test]
    fn a_write_is_seen_by_a_separate_read_mapping() {
        let bar = FakeBar::new(0x2000, &[(0x1004, 0xdead_beef)]);
        assert_eq!(bar.read().read32(0x1004), 0xdead_beef);
        assert_eq!(bar.read().read32(0x1000), 0);
    }

    #[test]
    #[should_panic(expected = "outside")]
    fn a_register_past_the_end_is_refused() {
        FakeBar::new(0x1000, &[]).read().read32(0x1000);
    }

    #[test]
    #[should_panic(expected = "read-only")]
    fn a_read_mapping_refuses_writes() {
        FakeBar::new(0x1000, &[]).read().write32(0, 1);
    }

    #[test]
    fn open_refuses_a_bar_that_cannot_hold_the_fan_registers() {
        let bar = FakeBar::new(0x1000, &[]);
        match Mmio::open(&bar.path) {
            Err(err) => assert!(err.to_string().contains("too small"), "{err}"),
            Ok(_) => panic!("a BAR smaller than the fan registers was accepted"),
        }
    }
}
