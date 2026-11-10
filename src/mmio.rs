//! A mapped PCI BAR (`/sys/bus/pci/devices/<addr>/resource0`, root only).

use std::fs::OpenOptions;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;

pub struct Mmio {
    ptr: *mut u8,
    len: usize,
    writable: bool,
}

impl Mmio {
    /// Map for reading only: the kernel refuses any write through it.
    pub fn open_read(resource: &Path) -> io::Result<Mmio> {
        Mmio::open(resource, false)
    }

    pub fn open_write(resource: &Path) -> io::Result<Mmio> {
        Mmio::open(resource, true)
    }

    fn open(resource: &Path, writable: bool) -> io::Result<Mmio> {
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
        // SAFETY: the mapping made in `open`, unmapped once.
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
}
