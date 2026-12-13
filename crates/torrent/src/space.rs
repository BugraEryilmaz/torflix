//! Free space on the volume that holds a folder.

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
#[cfg(target_os = "macos")]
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
    Ok(stat.f_bavail as u64 * stat.f_frsize as u64)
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
