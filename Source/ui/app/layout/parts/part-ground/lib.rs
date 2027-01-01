// Written by layout/generate.py, a file for each system's scroll bars.
#![deny(unsafe_code)]
#[cfg(target_os = "android")]
include!("material.rs");
#[cfg(target_vendor = "apple")]
include!("cupertino.rs");
#[cfg(not(any(target_os = "android", target_vendor = "apple")))]
include!("fluent.rs");
