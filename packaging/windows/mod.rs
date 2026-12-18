//! One x64 COFF input object, with a read-only .rsrc section. The linker
//! resolves all data RVAs. No assumptions about the final EXE's layout.
//! https://learn.microsoft.com/windows/win32/debug/pe-format
mod icon;
mod version;

fn word(data: &mut [u8], at: usize, value: u16) {
    data[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn dword(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn align(data: &mut Vec<u8>) {
    data.resize(data.len().next_multiple_of(4), 0);
}

// Return the slot for the first numeric entry after the 16-byte directory.
fn directory(data: &mut Vec<u8>, count: usize) -> usize {
    let start = data.len();
    data.resize(start + 16 + 8 * count, 0);
    word(data, start + 14, count as u16);
    start + 16
}

fn child(data: &mut Vec<u8>, slot: usize, id: u32, count: usize) -> usize {
    let offset = data.len() as u32;
    dword(data, slot, id);
    dword(data, slot + 4, 0x8000_0000 | offset);
    directory(data, count)
}

pub fn object() -> Vec<u8> {
    // Numeric entries at every level are sorted by type, ID and language.
    let (icons, group) = icon::resources();
    let types = [
        (3, icons),                           // RT_ICON
        (14, vec![(101, group)]),             // RT_GROUP_ICON
        (16, vec![(1, version::resource())]), // RT_VERSION
    ];
    let mut data = Vec::new();
    let mut leaves = Vec::new();
    let root = directory(&mut data, types.len());
    for (i, (kind, items)) in types.into_iter().enumerate() {
        let ids = child(&mut data, root + i * 8, kind, items.len());
        for (j, (id, bytes)) in items.into_iter().enumerate() {
            let lang = child(&mut data, ids + j * 8, id, 1);
            dword(&mut data, lang, 0x0409);
            leaves.push((lang, bytes));
        }
    }
    let descriptors = data.len();
    data.resize(descriptors + 16 * leaves.len(), 0);
    let mut relocations = Vec::new();
    for (i, (lang, bytes)) in leaves.into_iter().enumerate() {
        let entry = descriptors + i * 16;
        dword(&mut data, lang + 4, entry as u32);
        let payload = data.len() as u32;
        dword(&mut data, entry, payload);
        dword(&mut data, entry + 4, bytes.len() as u32);
        relocations.push(entry as u32);
        data.extend(bytes);
        align(&mut data);
    }
    coff(&data, &relocations)
}

fn coff(section: &[u8], relocations: &[u32]) -> Vec<u8> {
    const HEADER: u32 = 20 + 40; // IMAGE_FILE_HEADER + one IMAGE_SECTION_HEADER
    let mut out = vec![0; HEADER as usize];
    let reloc = HEADER + section.len() as u32;
    let symbols = reloc + 10 * relocations.len() as u32;
    word(&mut out, 0, 0x8664); // IMAGE_FILE_MACHINE_AMD64
    word(&mut out, 2, 1);
    dword(&mut out, 8, symbols);
    dword(&mut out, 12, 2); // section symbol and its auxiliary record
    let header = &mut out[20..];
    header[..5].copy_from_slice(b".rsrc");
    dword(header, 16, section.len() as u32);
    dword(header, 20, HEADER);
    dword(header, 24, reloc);
    word(header, 32, relocations.len() as u16);
    dword(header, 36, 0x4030_0040); // readable, aligned to 4, initialized data
    out.extend(section);
    for at in relocations {
        out.extend(at.to_le_bytes());
        out.extend(0u32.to_le_bytes()); // symbol index 0 = start of .rsrc
        out.extend(3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }
    let mut symbol = [0u8; 36];
    symbol[..5].copy_from_slice(b".rsrc");
    word(&mut symbol, 12, 1); // section number
    symbol[16] = 3; // IMAGE_SYM_CLASS_STATIC
    symbol[17] = 1; // one auxiliary section definition
    dword(&mut symbol, 18, section.len() as u32);
    word(&mut symbol, 22, relocations.len() as u16);
    out.extend(symbol);
    out.extend(4u32.to_le_bytes()); // empty COFF string table
    out
}
