use std::{
    fs::File,
    mem::offset_of,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, Prefix},
    ptr,
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        BusTypeUsb, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, GetVolumeInformationByHandleW,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{
            DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
            STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY,
            StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
        },
        WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
    },
};

// The caller has checked the directory and rejected mount points and junctions.
fn drive(destination: &Path) -> Option<(u8, u32)> {
    let mut parts = destination.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) = (parts.next(), parts.next())
    else {
        return None;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return None;
    };
    let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a NUL-terminated UTF-16 drive root.
    Some((letter, unsafe { GetDriveTypeW(root.as_ptr()) }))
}

pub fn local_drive(path: &Path) -> bool {
    matches!(drive(path), Some((_, DRIVE_FIXED | DRIVE_REMOVABLE)))
}

pub fn local_ntfs(destination: &Path, guard: &File) -> bool {
    if !local_drive(destination) {
        return false;
    }
    let mut name = [0u16; 32];
    // SAFETY: the pinned directory stays open and name holds the supplied capacity.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            guard.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    ok != 0 && name[..5].iter().copied().eq("NTFS\0".encode_utf16())
}

pub fn parallel_small_files(destination: &Path) -> bool {
    match drive(destination) {
        Some((_, DRIVE_REMOVABLE)) => true,
        _ => solid_state(destination),
    }
}

pub fn solid_state(path: &Path) -> bool {
    matches!(drive(path), Some((letter, DRIVE_FIXED)) if no_seek_penalty(letter))
}

pub fn usb_removable(destination: &Path) -> bool {
    let Some((letter, DRIVE_REMOVABLE)) = drive(destination) else {
        return false;
    };
    // Oversized or truncated descriptors fall back to the default policy.
    query_property(letter, StorageDeviceProperty, &mut [0xff; 4096]).is_some_and(usb_descriptor)
}

fn usb_descriptor(data: &[u8]) -> bool {
    const SIZE: usize = size_of::<STORAGE_DEVICE_DESCRIPTOR>();
    const BUS: usize = offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
    data.len() >= SIZE
        && data[..4] == (SIZE as u32).to_le_bytes() // Version
        && data[4..8] == (data.len() as u32).to_le_bytes() // Size includes appended strings
        && data[BUS..BUS + 4] == BusTypeUsb.to_le_bytes()
}

fn no_seek_penalty(letter: u8) -> bool {
    const SIZE: usize = size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>();
    let mut data = [0xff; SIZE];
    query_property(letter, StorageDeviceSeekPenaltyProperty, &mut data).is_some_and(|data| {
        data.len() == SIZE
            && data[..4] == (SIZE as u32).to_le_bytes() // Version
            && data[4..8] == (SIZE as u32).to_le_bytes() // Size
            && data[offset_of!(DEVICE_SEEK_PENALTY_DESCRIPTOR, IncursSeekPenalty)] == 0
    })
}

// Keep driver output as bytes until validated, including any BOOLEAN fields.
fn query_property(letter: u8, property: STORAGE_PROPERTY_ID, data: &mut [u8]) -> Option<&[u8]> {
    let volume = File::options()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(format!(r"\\.\{}:", char::from(letter)))
        .ok()?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: property,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut returned = 0;
    // SAFETY: the handle and both buffers remain live for the synchronous query.
    let ok = unsafe {
        DeviceIoControl(
            volume.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            ptr::from_ref(&query).cast(),
            size_of_val(&query) as u32,
            data.as_mut_ptr().cast(),
            data.len() as u32,
            &mut returned,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    data.get(..returned as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_and_relative_paths_are_sequential() {
        for path in [
            r"\\server\share\dir",
            r"\\?\UNC\server\share",
            r"X:dir",
            "dir",
        ] {
            assert!(!parallel_small_files(Path::new(path)));
            assert!(!usb_removable(Path::new(path)));
        }
    }

    #[test]
    fn usb_requires_a_complete_matching_descriptor() {
        const SIZE: usize = size_of::<STORAGE_DEVICE_DESCRIPTOR>();
        const BUS: usize = offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
        let mut data = [0u8; SIZE + 16];
        data[..4].copy_from_slice(&(SIZE as u32).to_le_bytes());
        data[4..8].copy_from_slice(&((SIZE + 16) as u32).to_le_bytes());
        assert!(!usb_descriptor(&data));
        data[BUS..BUS + 4].copy_from_slice(&BusTypeUsb.to_le_bytes());
        assert!(usb_descriptor(&data));
        assert!(!usb_descriptor(&data[..8]));
        assert!(!usb_descriptor(&data[..SIZE]));
        data[..4].fill(0);
        assert!(!usb_descriptor(&data));
    }

    #[test]
    #[ignore = "queries the local benchmark volumes"]
    fn show_storage_policy() {
        for path in [r"D:\test", r"E:\test", r"F:\test"] {
            let parallel = parallel_small_files(Path::new(path));
            let usb = usb_removable(Path::new(path));
            let guard = File::options()
                .read(true)
                .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .unwrap();
            println!(
                "{path} parallel={parallel} usb_removable={usb} local_ntfs={}",
                local_ntfs(Path::new(path), &guard)
            );
            assert_eq!(
                parallel,
                parallel_small_files(Path::new(&format!(r"\\?\{path}")))
            );
            assert_eq!(usb, usb_removable(Path::new(&format!(r"\\?\{path}"))));
        }
    }
}
