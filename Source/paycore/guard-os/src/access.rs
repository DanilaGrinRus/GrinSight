//! Inspect the Windows DACL without changing permissions or invoking a shell.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;

type Raw = *mut c_void;

#[repr(C)]
struct Acl {
    revision: u8,
    reserved: u8,
    size: u16,
    entries: u16,
    reserved_2: u16,
}

#[repr(C)]
struct AceHeader {
    kind: u8,
    flags: u8,
    size: u16,
}

#[link(name = "advapi32")]
extern "system" {
    fn GetNamedSecurityInfoW(
        name: *const u16,
        object: u32,
        requested: u32,
        owner: *mut Raw,
        group: *mut Raw,
        dacl: *mut *mut Acl,
        sacl: *mut *mut Acl,
        descriptor: *mut Raw,
    ) -> u32;
    fn GetAce(acl: *mut Acl, index: u32, entry: *mut Raw) -> i32;
    fn EqualSid(a: Raw, b: Raw) -> i32;
    fn IsWellKnownSid(sid: Raw, kind: u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(memory: Raw) -> Raw;
}

struct SecurityDescriptor(Raw);

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: the named security query allocates this descriptor with LocalAlloc.
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

/// Does the file or directory grant access to a principal other than its
/// owner, SYSTEM or Administrators? This conservative warning does not
/// attempt to compute effective rights against deny entries or group membership.
pub fn storage_has_shared_grants(path: &Path) -> io::Result<bool> {
    const FILE_OBJECT: u32 = 1;
    const OWNER_AND_DACL: u32 = 1 | 4;
    const LOCAL_SYSTEM_SID: u32 = 22;
    const BUILTIN_ADMINISTRATORS_SID: u32 = 26;
    const METADATA_ONLY: u32 = 0x0002_0000 | 0x0010_0000;
    const ACCESS_ALLOWED_SID_OFFSET: usize = 8;

    // Use the extended Windows spelling for the filesystem API. The
    // path passed between our processes retains its ordinary spelling.
    let extended = path.canonicalize()?;
    let mut name: Vec<u16> = extended.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid storage path",
        ));
    }
    name.push(0);
    let mut owner = null_mut();
    let mut acl: *mut Acl = null_mut();
    let mut descriptor = SecurityDescriptor(null_mut());
    // SAFETY: name is a NUL-terminated Windows path and the remaining pointers
    // are writable outputs. Owner and DACL borrow from the descriptor on success.
    let result = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            FILE_OBJECT,
            OWNER_AND_DACL,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor.0,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(
            i32::try_from(result).unwrap_or(i32::MAX),
        ));
    }
    if acl.is_null() {
        return Ok(true); // A null DACL allows everyone.
    }
    // SAFETY: the successful query returned a DACL stored in descriptor.
    let entries = unsafe { (*acl).entries };
    for i in 0..u32::from(entries) {
        let mut entry: Raw = null_mut();
        // SAFETY: i is within the ACL's entry count; GetAce sets entry.
        if unsafe { GetAce(acl, i, &mut entry) } == 0 || entry.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a successful GetAce gives us the header of a live ACE.
        let header = unsafe { &*entry.cast::<AceHeader>() };
        match header.kind {
            // Compound, object and callback allow entries carry additional
            // semantics. Do not silently treat them as private.
            4 | 5 | 9 | 11 => return Ok(true),
            0 => {}
            _ => continue,
        }
        if header.size < 16 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "short allow entry",
            ));
        }
        // SAFETY: basic ACCESS_ALLOWED_ACE has a mask at byte 4 followed by a
        // SID at byte 8. The ACL returned by Windows owns the complete entry.
        let (mask, sid) = unsafe {
            (
                entry.cast::<u8>().add(4).cast::<u32>().read_unaligned(),
                entry
                    .cast::<u8>()
                    .add(ACCESS_ALLOWED_SID_OFFSET)
                    .cast::<c_void>(),
            )
        };
        // SAFETY: sid and owner (when non-null) are SIDs in the queried descriptor.
        let trusted = unsafe {
            (!owner.is_null() && EqualSid(owner, sid) != 0)
                || IsWellKnownSid(sid, LOCAL_SYSTEM_SID) != 0
                || IsWellKnownSid(sid, BUILTIN_ADMINISTRATORS_SID) != 0
        };
        if !trusted && mask & !METADATA_ONLY != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}
