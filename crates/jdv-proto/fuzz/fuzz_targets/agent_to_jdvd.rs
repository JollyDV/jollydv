#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| jdv_proto::fuzzing::agent_to_jdvd(data));
