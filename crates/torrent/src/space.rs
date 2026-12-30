//! Free space on the volume that holds a folder, and giving the space of a
//! part of a file back to it.

use std::fs::File;
use std::io;
use std::path::Path;

/// Bytes available to this user on the volume holding `path`.
#[cfg(windows)]
pub fn free_space(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is a nul-terminated path that outlives the call, and
    // `free` is a valid place for the result.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None) }
        .map_err(io::Error::other)?;
    Ok(free)
}

/// Bytes available to this user on the volume holding `path`.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn free_space(path: &Path) -> io::Result<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `path` is nul-terminated and `stat` is plain old data that
    // statvfs fills in.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(u64::from(stat.f_bavail) * stat.f_frsize)
}

/// Free the disk space of `start..end` of `file`, which reads as zeros from
/// then on. The file must be sparse, and open for writing. What does not fill
/// a block of the file system stays.
#[cfg(windows)]
pub(crate) fn punch(file: &File, start: u64, end: u64) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{FILE_ZERO_DATA_INFORMATION, FSCTL_SET_ZERO_DATA};

    let range = FILE_ZERO_DATA_INFORMATION {
        FileOffset: start as i64,
        BeyondFinalZero: end as i64,
    };
    let mut returned = 0;
    // SAFETY: the handle is open for writing, `range` is the control's input
    // and outlives the call, and it has no output.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            FSCTL_SET_ZERO_DATA,
            Some((&raw const range).cast()),
            size_of_val(&range) as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
    }
    .map_err(io::Error::other)
}

/// Free the disk space of `start..end` of `file`, which reads as zeros from
/// then on. The file must be open for writing. What does not fill a block of
/// the file system stays.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn punch(file: &File, start: u64, end: u64) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;

    let block = file.metadata()?.blksize().max(1);
    let (start, end) = (start.next_multiple_of(block), end / block * block);
    if start >= end {
        return Ok(());
    }
    let range = libc::fpunchhole_t {
        fp_flags: 0,
        reserved: 0,
        fp_offset: start as libc::off_t,
        fp_length: (end - start) as libc::off_t,
    };
    // SAFETY: the descriptor is open for writing, and `range` is what the
    // command takes and outlives the call.
    match unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PUNCHHOLE, &raw const range) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reports_free_space_on_the_temp_volume() {
        let free = super::free_space(&std::env::temp_dir()).unwrap();
        assert!(free > 0);
        assert!(super::free_space(std::path::Path::new("/no/such/torflix/folder")).is_err());
    }
}
