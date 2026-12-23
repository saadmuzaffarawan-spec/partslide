#![no_main]
use partslide::ntfs;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let mut b = data.to_vec();
    if b.len() >= 512 {
        b[3..11].copy_from_slice(b"NTFS    ");
        b[510..512].copy_from_slice(&[0x55, 0xAA]);
    }
    let before = ntfs::parse(&b);
    ntfs::set_start(&mut b, 1 << 40);
    assert_eq!(before, ntfs::parse(&b));
});
