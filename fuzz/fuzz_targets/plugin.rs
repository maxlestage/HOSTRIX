//! The package of a plugin and what a plugin says, given anything.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    hostrix_fuzz::plugin(data);
});
