//! Any bytes as a picture of the book: refused or read, never a panic.
#![no_main]

use libfuzzer_sys::fuzz_target;
use tickwork_core::join;

fuzz_target!(|data: &[u8]| {
    let _ = join::load(data);
});
