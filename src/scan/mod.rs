//! Finding ADB devices on the network: what a scan visits ([`net`]), how a probe
//! reads a device's answer ([`banner`]), how results merge and match known devices
//! ([`model`]), how they are kept between runs ([`store`]), the scan itself
//! ([`probe`], [`scanner`]) and the per-daemon service ([`service`]). See `docs/scan.md`.

// Wired up by the scanner and the surfaces in the following commits.
#![allow(dead_code)]

pub mod api;
pub mod banner;
pub mod hub;
pub mod model;
pub mod net;
pub mod probe;
pub mod scanner;
pub mod service;
pub mod store;
