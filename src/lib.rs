//! Implementation modules shared by the ZATO gateway and its tests.
//! For installation and the supported HTTP API, see the [ZATO guides](https://zato.computer/docs/).

pub mod registry;

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}
pub mod auth;
pub mod history;
pub mod otel;
pub mod pricing;
pub mod rollup;
pub mod selection;
pub mod usage;
