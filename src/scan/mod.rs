//! Finding ADB devices on the network: what a scan visits ([`net`]), how a probe
//! reads a device's answer ([`banner`]), how results merge and match known devices
//! ([`model`]), how they are kept between runs ([`store`]), the scan itself
//! ([`probe`], [`scanner`]) and the per-daemon service ([`service`]). See `docs/scan.md`.

pub mod adbauth;
pub mod api;
pub mod banner;
pub mod hub;
pub mod identify;
pub mod model;
pub mod net;
pub mod periodic;
pub mod probe;
pub mod scanner;
pub mod service;
pub mod store;
