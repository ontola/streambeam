//! Is a binary safe for a `LOCAL SYSTEM` service to execute?
//!
//! The service runs `streambeam-host.exe` as SYSTEM and picks up a staged
//! `streambeam-host.new.exe` from the same folder (see `staging`). If an
//! ordinary user can write that file or folder, any program running as that
//! user can get code executed as SYSTEM: a privilege escalation, and on the
//! lock screen a way past sign-in. The direct-download ZIP makes this the
//! default unless checked, since people extract it into Downloads.
//!
//! So before the service is installed and before every worker launch or
//! staged swap, the binary, and every folder above it up to (not including)
//! the drive root, must be writable only by SYSTEM, Administrators or
//! TrustedInstaller, and owned by one of them. `Program Files` satisfies this
//! out of the box. An administrator can opt out for a development machine
//! (`install --allow-user-writable`), which is recorded in the service's
//! registry key where only administrators can change it.

use std::path::Path;

/// SIDs allowed to own or write the worker: SYSTEM, BUILTIN\Administrators,
/// NT SERVICE\TrustedInstaller, and CREATOR OWNER (a placeholder that only
/// ever resolves to the real owner, which is checked separately).
const TRUSTED_SIDS: &[&str] = &[
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    "S-1-3-0",
];

/// Owners that are fine (CREATOR OWNER can't own anything).
const TRUSTED_OWNERS: &[&str] = &[
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

/// Access bits that let a principal replace or add files, or take control of
/// the object: write/add-file, append/add-subdirectory, delete-child, delete,
/// write-DAC, write-owner, generic-all, generic-write.
const WRITE_LIKE: u32 = 0x0000_0002
    | 0x0000_0004
    | 0x0000_0040
    | 0x0001_0000
    | 0x0004_0000
    | 0x0008_0000
    | 0x1000_0000
    | 0x4000_0000;

/// One access-control entry, reduced to what the decision needs.
#[derive(Debug, Clone)]
pub struct Ace {
    pub allow: bool,
    pub inherit_only: bool,
    pub mask: u32,
    pub sid: String,
}

/// Security facts about one path; `dacl: None` is a NULL DACL (everyone has
/// full access).
#[derive(Debug, Clone)]
pub struct Security {
    pub owner: String,
    pub dacl: Option<Vec<Ace>>,
}

/// The pure decision, separate from the Win32 calls so it can be tested
/// everywhere. `Err` names the principal that makes the path unsafe.
pub fn judge(path: &str, sec: &Security) -> Result<(), String> {
    if !TRUSTED_OWNERS.contains(&sec.owner.as_str()) {
        return Err(format!(
            "{path} is owned by {} rather than Administrators or SYSTEM",
            sec.owner
        ));
    }
    let Some(dacl) = &sec.dacl else {
        return Err(format!(
            "{path} has no access list, so everyone may change it"
        ));
    };
    for ace in dacl {
        if !ace.allow || ace.inherit_only || ace.mask & WRITE_LIKE == 0 {
            continue;
        }
        if !TRUSTED_SIDS.contains(&ace.sid.as_str()) {
            return Err(format!("{path} can be changed by {}", ace.sid));
        }
    }
    Ok(())
}

/// Check `binary` and every folder above it, up to the drive root.
pub fn check_admin_only(binary: &Path) -> Result<(), String> {
    let mut current = Some(binary);
    while let Some(path) = current {
        // The drive root (`C:\`) has no parent; its default ACL lets users
        // create folders but not replace existing ones, so it is not checked.
        let Some(parent) = path.parent() else { break };
        if parent.as_os_str().is_empty() {
            break;
        }
        let sec = read_security(path)?;
        judge(&path.display().to_string(), &sec)?;
        current = Some(parent);
    }
    Ok(())
}

#[cfg(windows)]
fn read_security(path: &Path) -> Result<Security, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };
    use windows::core::{PCWSTR, PWSTR};

    unsafe fn sid_string(sid: PSID) -> Result<String, String> {
        let mut out = PWSTR::null();
        unsafe { ConvertSidToStringSidW(sid, &mut out) }.map_err(|e| e.to_string())?;
        let s = unsafe { out.to_string() }.map_err(|e| e.to_string());
        unsafe {
            let _ = LocalFree(Some(HLOCAL(out.0.cast())));
        }
        s
    }

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!(
            "could not read the permissions of {}: error {}",
            path.display(),
            status.0
        ));
    }
    let result = (|| {
        let owner = unsafe { sid_string(owner) }?;
        if dacl.is_null() {
            return Ok(Security { owner, dacl: None });
        }
        let count = unsafe { (*dacl).AceCount };
        let mut aces = Vec::with_capacity(count as usize);
        for i in 0..u32::from(count) {
            let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
            unsafe { GetAce(dacl, i, &mut raw) }.map_err(|e| e.to_string())?;
            let header = unsafe { &*(raw as *const ACE_HEADER) };
            // ACCESS_ALLOWED (0) and ACCESS_DENIED (1) share one layout; other
            // (object/callback) types do not occur on plain files and are
            // treated as non-granting.
            if header.AceType > 1 {
                continue;
            }
            let ace = unsafe { &*(raw as *const ACCESS_ALLOWED_ACE) };
            let sid = PSID(std::ptr::addr_of!(ace.SidStart) as *mut _);
            aces.push(Ace {
                allow: header.AceType == 0,
                inherit_only: header.AceFlags & 0x08 != 0,
                mask: ace.Mask,
                sid: unsafe { sid_string(sid) }?,
            });
        }
        Ok(Security {
            owner,
            dacl: Some(aces),
        })
    })();
    unsafe {
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    }
    result
}

#[cfg(not(windows))]
fn read_security(_path: &Path) -> Result<Security, String> {
    Err("permission checks are only implemented on Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ace(sid: &str, mask: u32) -> Ace {
        Ace {
            allow: true,
            inherit_only: false,
            mask,
            sid: sid.into(),
        }
    }

    const USERS: &str = "S-1-5-32-545";
    const READ_EXECUTE: u32 = 0x0012_00a9;
    const FULL: u32 = 0x001f_01ff;

    fn program_files() -> Security {
        Security {
            owner: TRUSTED_OWNERS[2].into(),
            dacl: Some(vec![
                ace("S-1-5-18", FULL),
                ace("S-1-5-32-544", FULL),
                ace(USERS, READ_EXECUTE),
            ]),
        }
    }

    #[test]
    fn program_files_style_acl_is_trusted() {
        assert!(judge("C:\\Program Files\\StreamBeam", &program_files()).is_ok());
    }

    #[test]
    fn user_write_access_is_refused() {
        let mut sec = program_files();
        sec.dacl.as_mut().unwrap().push(ace(USERS, 0x0000_0002));
        let err = judge("C:\\x", &sec).unwrap_err();
        assert!(err.contains(USERS), "{err}");
    }

    #[test]
    fn user_owned_profile_folder_is_refused() {
        let sec = Security {
            owner: "S-1-5-21-1-2-3-1001".into(),
            dacl: Some(vec![ace("S-1-5-21-1-2-3-1001", FULL)]),
        };
        assert!(judge("C:\\Users\\joep\\Downloads", &sec).is_err());
    }

    #[test]
    fn null_dacl_is_refused() {
        let sec = Security {
            owner: "S-1-5-32-544".into(),
            dacl: None,
        };
        assert!(judge("C:\\x", &sec).is_err());
    }

    #[test]
    fn inherit_only_and_deny_entries_do_not_grant() {
        let mut sec = program_files();
        let dacl = sec.dacl.as_mut().unwrap();
        dacl.push(Ace {
            inherit_only: true,
            ..ace(USERS, FULL)
        });
        dacl.push(Ace {
            allow: false,
            ..ace(USERS, FULL)
        });
        assert!(judge("C:\\x", &sec).is_ok());
    }
}
