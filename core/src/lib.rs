#![no_std]

extern crate alloc;
#[cfg(feature = "service")]
extern crate std;

pub mod acpi;
pub mod aml;
#[cfg(feature = "service")]
pub mod config;
pub mod ecmb;
#[cfg(feature = "service")]
pub mod keeper;
#[cfg(feature = "service")]
pub mod state;
pub mod vpc;
