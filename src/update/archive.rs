use super::{EXE, invalid};
use crate::shell::registration::DLL;
use miniz_oxide::inflate::{
    TINFLStatus,
    core::{
        DecompressorOxide, decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
    },
};
use rawzip::{CompressionMethod, ZipArchive};
use std::io;

pub(super) const FILES: &[&str] = &[
    "guide.md",
    "third-party.md",
    "licenses/COPYING.MinGW-w64-runtime.txt",
    "licenses/gcc-COPYING.RUNTIME.txt",
    "licenses/gcc-COPYING3.txt",
    "licenses/rust-Apache-2.0.txt",
    "licenses/rust-COPYRIGHT-library.html",
    "licenses/rust-dependencies.txt",
    "licenses/rust-LLVM-exception.txt",
    "licenses/rust-mingw-README.txt",
    "licenses/rust-MIT.txt",
    "licenses/rust-Unicode-3.0.txt",
    "licenses/windows-rs-Apache-2.0.txt",
    "licenses/windows-rs-MIT.txt",
    DLL,
    EXE,
];

fn inflate(data: &[u8], size: usize) -> io::Result<Vec<u8>> {
    let mut result = vec![0; size];
    let status = decompress(
        &mut DecompressorOxide::default(),
        data,
        &mut result,
        0,
        TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
    );
    if status != (TINFLStatus::Done, data.len(), size) {
        return Err(invalid());
    }
    Ok(result)
}

pub(super) fn unpack(zip: &[u8]) -> io::Result<Vec<(&'static str, Vec<u8>)>> {
    let mut remaining = 32 * 1024 * 1024usize;
    if zip.len() > remaining {
        return Err(invalid());
    }
    let archive = ZipArchive::from_slice(zip).map_err(|_| invalid())?;
    if archive.entries_hint() != FILES.len() as u64 || archive.end_offset() != zip.len() as u64 {
        return Err(invalid());
    }
    let mut files = vec![None; FILES.len()];
    let mut offset = 0;
    for record in archive.entries() {
        let record = record.map_err(|_| invalid())?;
        let name = record.file_path().as_bytes();
        let index = FILES
            .iter()
            .position(|path| path.as_bytes() == name)
            .ok_or_else(invalid)?;
        if files[index].is_some()
            || record.local_header_offset() != offset
            || record.flags().bits() & !0x0806 != 0
            || !matches!(record.external_attributes(), 0 | 0x20 | 0x80)
            || record.extra_fields().next().is_some()
        {
            return Err(invalid());
        }
        let entry = archive
            .get_entry(record.wayfinder())
            .map_err(|_| invalid())?;
        offset = entry.compressed_data_range().1;
        let local = entry.local_header();
        if local.file_path().as_bytes() != name
            || local.compression_method() != record.compression_method()
            || local.flags() != record.flags()
            || local.crc32() != record.crc32()
            || local.compressed_size_hint() != record.compressed_size_hint()
            || local.uncompressed_size_hint() != record.uncompressed_size_hint()
            || local.extra_fields().next().is_some()
        {
            return Err(invalid());
        }
        let size = usize::try_from(record.uncompressed_size_hint()).map_err(|_| invalid())?;
        remaining = remaining.checked_sub(size).ok_or_else(invalid)?;
        if size == 0 {
            return Err(invalid());
        }
        let data = match record.compression_method() {
            CompressionMethod::DEFLATE => inflate(entry.data(), size)?,
            CompressionMethod::STORE if entry.data().len() == size => entry.data().to_vec(),
            _ => return Err(invalid()),
        };
        if rawzip::crc32(&data) != record.crc32() {
            return Err(invalid());
        }
        files[index] = Some((FILES[index], data));
    }
    if offset != archive.directory_offset() {
        return Err(invalid());
    }
    files
        .into_iter()
        .map(|file| file.ok_or_else(invalid))
        .collect()
}
