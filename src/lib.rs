//! qarc: Intel Arc A-series (DG2) power limits and fan control on Linux.
//!
//! The kernel's `xe` and `i915` drivers report fan speed and one power limit
//! (PL1). PL2 sits in a register `xe` does not expose on DG2, and the firmware
//! accepts a user fan curve through the GPU's PCODE mailbox. This crate talks
//! to both directly over PCI BAR0.

pub mod card;
pub mod config;
pub mod curve;
pub mod mmio;
pub mod pcode;
pub mod rapl;
