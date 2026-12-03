//! Document acquisition through platform scanner drivers and the [Mopria eSCL protocol](https://mopria.org/mopria-escl-specification).
//! A capability query never starts a job. The caller chooses the source and confirms acquisition separately.

#![cfg(not(target_arch = "wasm32"))]

mod capabilities;
mod client;
pub mod discovery;
#[cfg(target_os = "linux")]
pub mod linux_scan;
#[cfg(windows)]
pub mod windows_scan;

pub use capabilities::{Capabilities, Colour, Paper, Settings, Source};
pub use client::{Acquisition, ScanEvent, Scanner};

#[cfg(test)]
mod tests;
