//! Metadata of a source file that the formatter replaces. Use the open
//! descriptors throughout, even if a name changes during the write.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

/// A copy from a file without an ACL can leave an inherited ACL in place.
/// Clear it before putting any source text in the temporary file.
#[cfg(target_os = "macos")]
pub(super) fn clear_inherited(file: &File) -> io::Result<()> {
    type Acl = *mut libc::c_void;
    // ACL_TYPE_EXTENDED in sys/acl.h.
    const EXTENDED: libc::c_int = 0x100;
    unsafe extern "C" {
        fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_int) -> Acl;
        fn acl_init(count: libc::c_int) -> Acl;
        fn acl_set_fd_np(fd: libc::c_int, acl: Acl, kind: libc::c_int) -> libc::c_int;
        fn acl_free(acl: Acl) -> libc::c_int;
    }
    let fd = file.as_raw_fd();
    // SAFETY: the file stays open and both ACLs come from the system.
    // Each non-null ACL is freed once after its last use.
    unsafe {
        let inherited = acl_get_fd_np(fd, EXTENDED);
        if inherited.is_null() {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTSUP) => Ok(()),
                _ => Err(error),
            };
        }
        acl_free(inherited);
        let empty = acl_init(0);
        if empty.is_null() {
            return Err(io::Error::last_os_error());
        }
        let failed = (acl_set_fd_np(fd, empty, EXTENDED) != 0).then(io::Error::last_os_error);
        acl_free(empty);
        failed.map_or(Ok(()), Err)
    }
}

#[cfg(target_os = "macos")]
pub(super) fn copy(from: &File, to: &File) -> io::Result<()> {
    // SAFETY: both descriptors stay open. With a null state the system
    // manages its own storage. Neither flag copies the original text.
    let result = unsafe {
        libc::fcopyfile(
            from.as_raw_fd(),
            to.as_raw_fd(),
            std::ptr::null_mut(),
            libc::COPYFILE_ACL | libc::COPYFILE_XATTR,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
pub(super) fn copy(from: &File, to: &File) -> io::Result<()> {
    use std::ffi::CStr;
    // Linux limits both the list and each value to 64 KiB.
    const LIMIT: usize = 65536;
    const ACL: &CStr = c"system.posix_acl_access";
    let mut names = vec![0u8; LIMIT];
    let from = from.as_raw_fd();
    let to = to.as_raw_fd();
    // SAFETY: the source is open and names has space for LIMIT bytes.
    let n = unsafe { libc::flistxattr(from, names.as_mut_ptr().cast(), names.len()) };
    if n < 0 {
        let error = io::Error::last_os_error();
        // The temporary file lives on the same file system.
        return if error.raw_os_error() == Some(libc::ENOTSUP) {
            Ok(())
        } else {
            Err(error)
        };
    }
    let mut acl = false;
    let mut value = Vec::<u8>::new();
    for bytes in names[..n as usize].split_inclusive(|&byte| byte == 0) {
        let name = CStr::from_bytes_with_nul(bytes).map_err(io::Error::other)?;
        if name == ACL {
            acl = true;
        } else if !bytes.starts_with(b"user.") {
            // Labels and capabilities belong to the system.
            continue;
        }
        value.resize(LIMIT, 0);
        // SAFETY: both descriptors are open, the name is terminated and
        // the buffer is large enough for the returned number of bytes.
        unsafe {
            let size = libc::fgetxattr(from, name.as_ptr(), value.as_mut_ptr().cast(), value.len());
            if size < 0
                || libc::fsetxattr(to, name.as_ptr(), value.as_ptr().cast(), size as usize, 0) != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
    }
    // The directory may have given the new file a default ACL.
    // SAFETY: the destination is open and ACL is terminated.
    if !acl && unsafe { libc::fremovexattr(to, ACL.as_ptr()) } != 0 {
        let error = io::Error::last_os_error();
        if !matches!(error.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)) {
            return Err(error);
        }
    }
    Ok(())
}
