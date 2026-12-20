//! A manifest (`hostrix.toml` of a repository), given anything.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| hostrix_fuzz::manifest(data));
