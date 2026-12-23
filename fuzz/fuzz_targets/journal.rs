#![no_main]
//! Neither a random slot nor a random payload may do more than fail to decode.
use partslide::{journal, mover::Move};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let _ = journal::decode(data);
    let _ = serde_json::from_slice::<Option<Move>>(data);
});
