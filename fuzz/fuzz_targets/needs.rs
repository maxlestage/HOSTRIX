//! A file of a repository read for what its project needs, given anything.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| hostrix_fuzz::needs(data));
