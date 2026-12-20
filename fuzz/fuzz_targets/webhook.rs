//! A delivery of GitHub, given anything.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| hostrix_fuzz::webhook(data));
