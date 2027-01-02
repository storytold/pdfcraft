//! The crate's integration tests, linked into one test binary.

mod support {
    pub mod bytes;
    pub mod fixture;
}

mod batch;
mod malformed;
mod properties;
mod round_trip;
