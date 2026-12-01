//! Who the service answers: root, and the members of an administrator
//! group, as `sudo` and polkit see them on each distribution.

use std::ffi::{CStr, CString};

/// The groups whose members administer the machine: `wheel` (Fedora,
/// Arch, openSUSE), `sudo` (Debian, Ubuntu) and `admin` (older Ubuntu).
pub const ADMIN_GROUPS: &[&str] = &["wheel", "sudo", "admin"];

/// Whether the user `uid` (whose primary group is `gid`) may use the
/// service.
pub fn allowed(uid: u32, gid: u32) -> bool {
    if uid == 0 {
        return true;
    }
    let Some(name) = user_name(uid) else {
        return false;
    };
    let groups = groups_of(&name, gid);
    ADMIN_GROUPS
        .iter()
        .filter_map(|g| group_id(g))
        .any(|admin| groups.contains(&admin))
}

/// Size for the string buffers of the `*_r` lookups; grown when too small.
const BUF: usize = 4096;

fn user_name(uid: u32) -> Option<CString> {
    let mut buf = vec![0u8; BUF];
    loop {
        // SAFETY: an all-zero passwd is a valid value for a C struct of
        // pointers and integers; getpwuid_r fills it.
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: every pointer points to live memory of the given size.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                &mut pwd,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_name.is_null() {
            return None;
        }
        // SAFETY: pw_name points into `buf`, NUL-terminated by getpwuid_r.
        return Some(unsafe { CStr::from_ptr(pwd.pw_name) }.to_owned());
    }
}

fn group_id(name: &str) -> Option<u32> {
    let name = CString::new(name).ok()?;
    let mut buf = vec![0u8; BUF];
    loop {
        // SAFETY: as in user_name.
        let mut grp: libc::group = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::group = std::ptr::null_mut();
        // SAFETY: every pointer points to live memory of the given size.
        let rc = unsafe {
            libc::getgrnam_r(
                name.as_ptr(),
                &mut grp,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() {
            return None;
        }
        return Some(grp.gr_gid);
    }
}

/// Every group of the user `name`, from the user databases (files,
/// systemd-homed, LDAP), with its primary group `gid`.
fn groups_of(name: &CStr, gid: u32) -> Vec<u32> {
    let mut count: libc::c_int = 64;
    loop {
        let mut groups = vec![0 as libc::gid_t; usize::try_from(count).unwrap_or(64)];
        let mut n = count;
        // SAFETY: `groups` holds `n` entries; getgrouplist writes at most
        // that many and sets `n` to the number it needs.
        let rc = unsafe { libc::getgrouplist(name.as_ptr(), gid, groups.as_mut_ptr(), &mut n) };
        if rc >= 0 {
            groups.truncate(usize::try_from(n).unwrap_or(0));
            return groups;
        }
        if n <= count || n > 65_536 {
            return vec![gid];
        }
        count = n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_allowed_and_an_unknown_user_is_not() {
        assert!(allowed(0, 0));
        assert!(!allowed(4_000_000_000, 4_000_000_000));
    }

    #[test]
    fn this_user_has_a_name_and_groups() {
        let uid = rustix::process::getuid().as_raw();
        let gid = rustix::process::getgid().as_raw();
        if let Some(name) = user_name(uid) {
            assert!(groups_of(&name, gid).contains(&gid));
        }
    }
}
