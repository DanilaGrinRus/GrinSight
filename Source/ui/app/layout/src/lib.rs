//! Keep generated widgets in their own compilation unit so changes to the
//! wallet's Rust code can reuse them. All application logic stays in fly-ui.
#![deny(unsafe_code)]

slint::include_modules!();
