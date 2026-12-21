//! Frames of the protocol between the Control Plane and its nodes, given anything.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| hostrix_fuzz::protocol(data));
