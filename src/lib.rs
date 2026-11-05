//! arc-fan: fan control for Intel Arc A-series (DG2) graphics cards on Linux.
//!
//! The kernel's `xe` and `i915` drivers only report the fan speed of these
//! cards. Their firmware does accept a user fan curve through the GPU's
//! PCODE mailbox; this crate writes it directly over PCI BAR0.

pub mod card;
pub mod config;
pub mod curve;
pub mod pcode;
