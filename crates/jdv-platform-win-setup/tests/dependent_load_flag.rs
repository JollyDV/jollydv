//! `jdv-setup.exe` runs elevated from wherever its zip was extracted. The DLLs it imports at load time are resolved
//! before its first line runs, so `harden_dll_search` can't cover them: the linker's `/DEPENDENTLOADFLAG` makes the
//! loader search System32 alone for them. This test reads the flag back from the built executable's load
//! configuration directory.
#![cfg(all(windows, target_env = "msvc"))]

/// LOAD_LIBRARY_SEARCH_SYSTEM32.
const SEARCH_SYSTEM32: u16 = 0x800;

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The `DependentLoadFlags` field of a PE32+ image's load configuration directory.
fn dependent_load_flags(image: &[u8]) -> u16 {
    let pe = u32_at(image, 0x3c) as usize;
    assert_eq!(&image[pe..pe + 4], b"PE\0\0", "a PE signature");
    let sections = u16_at(image, pe + 6) as usize;
    let optional = pe + 24;
    let optional_size = u16_at(image, pe + 20) as usize;
    assert_eq!(u16_at(image, optional), 0x20b, "a PE32+ optional header");
    // Data directory 10, the load configuration: its RVA and size.
    let directory = optional + 112 + 10 * 8;
    let (rva, size) = (u32_at(image, directory), u32_at(image, directory + 4));
    assert!(
        rva != 0 && size >= 80,
        "a load configuration directory with DependentLoadFlags (size {size})"
    );
    // The RVA to a file offset, through the section that holds it.
    let table = optional + optional_size;
    let offset = (0..sections)
        .map(|i| table + i * 40)
        .find_map(|s| {
            let (virtual_size, virtual_address, raw) = (
                u32_at(image, s + 8),
                u32_at(image, s + 12),
                u32_at(image, s + 20),
            );
            (virtual_address..virtual_address + virtual_size)
                .contains(&rva)
                .then(|| (rva - virtual_address + raw) as usize)
        })
        .expect("a section holding the load configuration");
    // IMAGE_LOAD_CONFIG_DIRECTORY64: DependentLoadFlags follows CSDVersion, at 0x4e.
    u16_at(image, offset + 0x4e)
}

#[test]
fn jdv_setup_loads_its_imports_from_system32_alone() {
    let image = std::fs::read(env!("CARGO_BIN_EXE_jdv-setup")).expect("the built jdv-setup.exe");
    assert_eq!(dependent_load_flags(&image), SEARCH_SYSTEM32);
}
