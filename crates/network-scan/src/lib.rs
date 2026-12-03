//! Network scanning using the [Mopria eSCL protocol](https://mopria.org/mopria-escl-specification).
//! A capability query never starts a job. The caller chooses the source and confirms acquisition separately.

#![cfg(not(target_arch = "wasm32"))]

mod capabilities;
mod client;

pub use capabilities::{Capabilities, Colour, Paper, Settings, Source};
pub use client::{Acquisition, Scanner};

#[cfg(test)]
mod tests;
