//! Who can write the manifest of a project.
//!
//! The search for the root goes upward from the scenario, so it can find a
//! `runcil.yaml` that another user put into a directory such as `/tmp`. Its
//! commands for secrets would run as the user of `runcil`.

use std::ffi::CStr;
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Refuses the manifest `path`, opened as `file`, if somebody else than the
/// user and root can write it, its directory, or the directory of the file
/// that it links to.
pub(super) fn check(path: &Path, file: &File) -> io::Result<()> {
    let user = user();
    let real = path.canonicalize()?;
    let mut places = vec![("it", file.metadata()?)];
    for dir in [path.parent(), real.parent()].into_iter().flatten() {
        places.push(("its directory", dir.metadata()?));
    }
    for (place, meta) in places {
        if let Some((who, advice)) = others(&meta, user) {
            return Err(io::Error::other(format!(
                "{who} {place}, and a manifest can name commands that run as you; {advice}"
            )));
        }
    }
    Ok(())
}

/// Who else can write the file or the directory of `meta`, and what to do.
fn others(meta: &Metadata, user: u32) -> Option<(&'static str, &'static str)> {
    if meta.uid() != 0 && meta.uid() != user {
        return Some((
            "another user owns",
            "use a copy of the project that belongs to you",
        ));
    }
    let shared = meta.mode() & 0o020 != 0 && !is_private(meta.gid(), user);
    (shared || meta.mode() & 0o002 != 0).then_some((
        "other users can write",
        "check what it says, then take the right away with chmod go-w",
    ))
}

/// The user of `runcil`. Behind `sudo` it is the one who called `sudo`,
/// because `sudo runcil run` in a project of that user is common.
fn user() -> u32 {
    // SAFETY: geteuid takes no argument, reads no memory and cannot fail.
    let user = unsafe { libc::geteuid() };
    let caller = std::env::var("SUDO_UID").ok().and_then(|v| v.parse().ok());
    caller.filter(|_| user == 0).unwrap_or(user)
}

/// Whether `gid` is the group that many Linux systems make for each user:
/// it has the name of the user and no other member. Those systems let the
/// group write every new file, which lets in nobody else.
fn is_private(gid: u32, user: u32) -> bool {
    let mut names = [0; 4 << 10];
    let mut members = [0; 16 << 10];
    let mut found = std::ptr::null_mut();
    let mut found_group = std::ptr::null_mut();
    // SAFETY: the functions fill the structures, whose pointers point into
    // the two buffers, and set the last argument if they found an entry. The
    // list of the members ends with a null pointer.
    unsafe {
        let mut passwd = std::mem::zeroed();
        let mut group: libc::group = std::mem::zeroed();
        libc::getpwuid_r(
            user,
            &mut passwd,
            names.as_mut_ptr(),
            names.len(),
            &mut found,
        );
        libc::getgrgid_r(
            gid,
            &mut group,
            members.as_mut_ptr(),
            members.len(),
            &mut found_group,
        );
        if found.is_null() || found_group.is_null() {
            return false;
        }
        let name = CStr::from_ptr(passwd.pw_name);
        let mut member = group.gr_mem;
        while !(*member).is_null() {
            if CStr::from_ptr(*member) != name {
                return false;
            }
            member = member.add(1);
        }
        CStr::from_ptr(group.gr_name) == name
    }
}
