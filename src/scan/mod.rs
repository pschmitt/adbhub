//! Finding ADB devices on the network: what a scan visits ([`net`]), how a probe
//! reads a device's answer ([`banner`]), how results merge and match known devices
//! ([`model`]) and how they are kept between runs ([`store`]). See `docs/scan.md`.

// Wired up by the scanner and the surfaces in the following commits.
#![allow(dead_code)]

pub mod banner;
pub mod model;
pub mod net;
pub mod store;
