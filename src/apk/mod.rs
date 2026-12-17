//! Understanding APKs and split bundles without a device: the binary XML
//! and resource table readers, the bundle loader, the choice of splits for a
//! device and the store of uploads waiting to be installed.
//!
//! No existing crate fits: `apk-info` needs Rust 1.95 (the project's floor
//! is 1.89), reads whole files into memory and resolves a resource to its
//! first value, where an icon needs the best density and a label the default
//! locale. The formats are small and documented, so they are read here.

pub mod api;
pub mod arsc;
pub mod axml;
pub mod bundle;
pub mod manifest;
#[cfg(test)]
mod real;
pub mod select;
pub mod stage;
pub mod zipfile;
