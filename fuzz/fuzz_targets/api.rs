//! A request to the API, given anything: never an internal error.
#![no_main]

thread_local! {
    static API: hostrix_fuzz::Api = hostrix_fuzz::Api::new();
}

libfuzzer_sys::fuzz_target!(|data: &[u8]| API.with(|api| {
    api.request(data);
}));
