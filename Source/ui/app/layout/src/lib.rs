//! Keep generated widgets in their own compilation unit so changes to the
//! wallet's Rust code can reuse them. All application logic stays in fly-ui.
//! `parts` is written by `gen`; run it after every change of a .slint file.
#![deny(unsafe_code)]

pub use fly_ui_windows::*;
