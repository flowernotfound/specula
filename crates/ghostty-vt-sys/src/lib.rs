//! FFI bindings for libghostty-vt.

#![expect(
    non_upper_case_globals,
    reason = "bindgen turns enumerators into constants of the form `GhosttyResult_GHOSTTY_SUCCESS`"
)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
