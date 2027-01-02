//! The crate's integration tests, linked into one test binary.

mod support {
    pub mod bytes;
    pub mod fixture;
}

mod callout_border;
mod malformed;
mod properties;
mod round_trip;
