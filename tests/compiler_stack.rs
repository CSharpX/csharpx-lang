//! Check the linked compiler executable without relying on dumpbin or an SDK.
#![cfg(all(windows, target_env = "msvc"))]

#[test]
fn compiler_reserves_eight_mib_of_stack() {
    let image = std::fs::read(env!("CARGO_BIN_EXE_csxx")).unwrap();
    assert_eq!(&image[..2], b"MZ");
    let pe = u32::from_le_bytes(image[0x3c..0x40].try_into().unwrap()) as usize;
    assert_eq!(&image[pe..pe + 4], b"PE\0\0");

    // Skip the signature and 20-byte COFF header. SizeOfStackReserve
    // starts at offset 72 in both optional header formats.
    let header = &image[pe + 24..];
    let reserve = match u16::from_le_bytes(header[..2].try_into().unwrap()) {
        0x10b => u64::from(u32::from_le_bytes(header[72..76].try_into().unwrap())),
        0x20b => u64::from_le_bytes(header[72..80].try_into().unwrap()),
        magic => panic!("unknown PE optional header magic {magic:#x}"),
    };
    assert_eq!(reserve, 8 * 1024 * 1024);
}
