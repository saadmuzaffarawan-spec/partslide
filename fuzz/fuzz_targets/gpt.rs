#![no_main]
//! Repairs the checksums of random input so that the fuzzer gets past them.
use partslide::gpt;

fn seal(b: &mut [u8]) {
    b[512..520].copy_from_slice(b"EFI PART");
    b[524..528].copy_from_slice(&92u32.to_le_bytes());
    b[536..544].copy_from_slice(&1u64.to_le_bytes());
    b[584..592].copy_from_slice(&2u64.to_le_bytes());
    b[592..600].copy_from_slice(&[128, 0, 0, 0, 128, 0, 0, 0]);
    let crc = crc32(&b[1024..1024 + 128 * 128]);
    b[600..604].copy_from_slice(&crc.to_le_bytes());
    b[528..532].fill(0);
    let crc = crc32(&b[512..604]);
    b[528..532].copy_from_slice(&crc.to_le_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, b| {
        (0..8).fold(c ^ u32::from(*b), |c, _| if c & 1 == 1 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 })
    })
}

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let _ = gpt::parse(data, 0, 512, 1);
    let mut b = data.to_vec();
    b.resize(17408, 0);
    seal(&mut b);
    if let Ok(t) = gpt::parse(&b, 0, 512, 1) {
        assert!(t.check().is_ok());
        t.gaps();
    }
});
