//! https://learn.microsoft.com/windows/win32/menurc/vs-versioninfo
//! https://learn.microsoft.com/windows/win32/api/verrsrc/ns-verrsrc-vs_fixedfileinfo
use super::{align, word};

fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

// wValueLength counts UTF-16 words for text, bytes for binary data.
fn block(
    key: &str,
    text: bool,
    value: Vec<u8>,
    children: impl IntoIterator<Item = Vec<u8>>,
) -> Vec<u8> {
    let mut data = vec![0; 6];
    let n = if text { value.len() / 2 } else { value.len() };
    word(&mut data, 2, u16::try_from(n).unwrap());
    word(&mut data, 4, u16::from(text));
    data.extend(wide(key));
    align(&mut data);
    data.extend(value);
    for child in children {
        align(&mut data);
        data.extend(child);
    }
    let size = u16::try_from(data.len()).expect("version resource exceeds 65535 bytes");
    word(&mut data, 0, size);
    data
}

pub(super) fn resource() -> Vec<u8> {
    let part = |s: &str| u32::from(s.parse::<u16>().expect("Windows version fields are 16-bit"));
    let high = part(env!("CARGO_PKG_VERSION_MAJOR")) << 16 | part(env!("CARGO_PKG_VERSION_MINOR"));
    let low = part(env!("CARGO_PKG_VERSION_PATCH")) << 16;
    let fixed = [
        0xfeef_04bd,
        0x0001_0000,
        high,
        low,
        high,
        low,
        0x3f,
        0,
        0x0004_0004,
        1,
        0,
        0,
        0, // no flags, Windows NT, VFT_APP
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let strings = [
        ("ProductName", "Blink Copy"),
        ("FileDescription", "Blink Copy - File copy and move"),
        ("FileVersion", env!("CARGO_PKG_VERSION")),
        ("ProductVersion", env!("CARGO_PKG_VERSION")),
        ("InternalName", env!("CARGO_PKG_NAME")),
        ("OriginalFilename", concat!(env!("CARGO_PKG_NAME"), ".exe")),
    ]
    .into_iter()
    .map(|(key, value)| block(key, true, wide(value), []));
    let table = block("040904B0", true, vec![], strings);
    let translation = block("Translation", false, vec![0x09, 0x04, 0xb0, 0x04], []);
    block(
        "VS_VERSION_INFO",
        false,
        fixed,
        [
            block("StringFileInfo", true, vec![], [table]),
            block("VarFileInfo", true, vec![], [translation]),
        ],
    )
}
