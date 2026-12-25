//! POSIX ACL validation for Linux system.posix_acl_access xattr payloads.
//! Ported from `docker-agent/pkg/programresume/instance_posix_acl.go`.

/// ACL constants.
pub const POSIX_ACL_XATTR_VERSION: u32 = 2;
pub const POSIX_ACL_HEADER_SIZE: usize = 4;
pub const POSIX_ACL_ENTRY_SIZE: usize = 8;

pub const POSIX_ACL_TAG_USER_OBJ: u16 = 0x01;
pub const POSIX_ACL_TAG_USER: u16 = 0x02;
pub const POSIX_ACL_TAG_GROUP_OBJ: u16 = 0x04;
pub const POSIX_ACL_TAG_GROUP: u16 = 0x08;
pub const POSIX_ACL_TAG_MASK: u16 = 0x10;
pub const POSIX_ACL_TAG_OTHER: u16 = 0x20;

pub const POSIX_ACL_WRITE: u16 = 0x02;
pub const POSIX_ACL_ALL: u16 = 0x07;

/// Error types for ACL verification.
#[derive(Debug)]
pub enum AclError {
    /// ACL cannot be verified as private (malformed or unrecognized).
    Unverifiable,
    /// ACL grants access to unauthorized principals.
    Granting,
}

impl std::fmt::Display for AclError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AclError::Unverifiable => write!(f, "instance path ACL cannot be verified as private"),
            AclError::Granting => write!(f, "instance path has granting ACL"),
        }
    }
}

impl std::error::Error for AclError {}

/// verify_posix_access_acl validates a Linux system.posix_acl_access xattr payload.
///
/// Ancestors (private=false) reject any write permission granted to non-root,
/// non-euid users/groups/other; private directories and files (private=true)
/// reject any read, write, or execute permission granted to non-root, non-euid
/// principals. Malformed or unrecognized ACLs fail closed.
pub fn verify_posix_access_acl(data: &[u8], euid: i64, private: bool) -> Result<(), AclError> {
    if data.len() < POSIX_ACL_HEADER_SIZE + 3 * POSIX_ACL_ENTRY_SIZE
        || !(data.len() - POSIX_ACL_HEADER_SIZE).is_multiple_of(POSIX_ACL_ENTRY_SIZE)
    {
        return Err(AclError::Unverifiable);
    }
    let version = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    if version != POSIX_ACL_XATTR_VERSION {
        return Err(AclError::Unverifiable);
    }

    let mut has_user_obj = false;
    let mut has_group_obj = false;
    let mut has_other = false;
    let mut has_mask = false;
    let mut needs_mask = false;
    let mut mask: u16 = POSIX_ACL_ALL;

    let mut off = POSIX_ACL_HEADER_SIZE;
    while off < data.len() {
        let tag = u16::from_le_bytes([data[off], data[off + 1]]);
        let perm = u16::from_le_bytes([data[off + 2], data[off + 3]]);
        if perm & !POSIX_ACL_ALL != 0 {
            return Err(AclError::Unverifiable);
        }
        match tag {
            POSIX_ACL_TAG_USER_OBJ => {
                if has_user_obj {
                    return Err(AclError::Unverifiable);
                }
                has_user_obj = true;
            }
            POSIX_ACL_TAG_GROUP_OBJ => {
                if has_group_obj {
                    return Err(AclError::Unverifiable);
                }
                has_group_obj = true;
            }
            POSIX_ACL_TAG_OTHER => {
                if has_other {
                    return Err(AclError::Unverifiable);
                }
                has_other = true;
            }
            POSIX_ACL_TAG_MASK => {
                if has_mask {
                    return Err(AclError::Unverifiable);
                }
                has_mask = true;
                mask = perm;
            }
            POSIX_ACL_TAG_USER | POSIX_ACL_TAG_GROUP => {
                needs_mask = true;
            }
            _ => return Err(AclError::Unverifiable),
        }
        off += POSIX_ACL_ENTRY_SIZE;
    }

    if !has_user_obj || !has_group_obj || !has_other || (needs_mask && !has_mask) {
        return Err(AclError::Unverifiable);
    }

    let forbidden = if private { POSIX_ACL_ALL } else { POSIX_ACL_WRITE };

    off = POSIX_ACL_HEADER_SIZE;
    while off < data.len() {
        let tag = u16::from_le_bytes([data[off], data[off + 1]]);
        let perm = u16::from_le_bytes([data[off + 2], data[off + 3]]);
        let id = u32::from_le_bytes([data[off + 4], data[off + 5], data[off + 6], data[off + 7]]);
        match tag {
            POSIX_ACL_TAG_USER_OBJ | POSIX_ACL_TAG_MASK => {}
            POSIX_ACL_TAG_USER => {
                if id == 0 || id as i64 == euid {
                    // skip — root or current user
                } else if (perm & mask) & forbidden != 0 {
                    return Err(AclError::Granting);
                }
            }
            POSIX_ACL_TAG_GROUP_OBJ | POSIX_ACL_TAG_GROUP => {
                if (perm & mask) & forbidden != 0 {
                    return Err(AclError::Granting);
                }
            }
            POSIX_ACL_TAG_OTHER => {
                if perm & forbidden != 0 {
                    return Err(AclError::Granting);
                }
            }
            _ => unreachable!(), // Already validated above
        }
        off += POSIX_ACL_ENTRY_SIZE;
    }
    Ok(())
}

/// Helper to encode a POSIX ACL entry for testing.
#[cfg(test)]
pub fn encode_test_posix_acl(version: u32, entries: &[(u16, u16, u32)]) -> Vec<u8> {
    let mut buf = vec![0u8; POSIX_ACL_HEADER_SIZE + entries.len() * POSIX_ACL_ENTRY_SIZE];
    buf[0..4].copy_from_slice(&version.to_le_bytes());
    for (i, &(tag, perm, id)) in entries.iter().enumerate() {
        let off = POSIX_ACL_HEADER_SIZE + i * POSIX_ACL_ENTRY_SIZE;
        buf[off..off + 2].copy_from_slice(&tag.to_le_bytes());
        buf[off + 2..off + 4].copy_from_slice(&perm.to_le_bytes());
        buf[off + 4..off + 8].copy_from_slice(&id.to_le_bytes());
    }
    buf
}

#[cfg(test)]
pub const POSIX_ACL_UNDEFINED_ID: u32 = 0xffffffff;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_verify_posix_access_acl() {
        const EUID: i64 = 1000;

        struct TestCase {
            name: &'static str,
            data: Vec<u8>,
            allow_ancestor: bool,
            allow_private: bool,
        }

        let cases = vec![
            TestCase {
                name: "minimal 0755 acl",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_GROUP_OBJ, 5, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 5, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: true,
                allow_private: false,
            },
            TestCase {
                name: "minimal 0700 acl",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: true,
                allow_private: true,
            },
            TestCase {
                name: "read-only named user and group on ancestor",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_USER, 5, 42),
                    (POSIX_ACL_TAG_GROUP_OBJ, 5, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_GROUP, 5, 42),
                    (POSIX_ACL_TAG_MASK, 5, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 5, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: true,
                allow_private: false,
            },
            TestCase {
                name: "writable named user masked to read-only",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_USER, 7, 42),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_MASK, 5, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: true,
                allow_private: false,
            },
            TestCase {
                name: "writable named user masked to zero",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_USER, 7, 42),
                    (POSIX_ACL_TAG_GROUP_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_MASK, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: true,
                allow_private: true,
            },
            TestCase {
                name: "writable named user unmasked",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_USER, 7, 1),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_MASK, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: false,
                allow_private: false,
            },
            TestCase {
                name: "writable named group unmasked",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_GROUP, 6, 99),
                    (POSIX_ACL_TAG_MASK, 6, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: false,
                allow_private: false,
            },
            TestCase {
                name: "other is not masked by ACL_MASK",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_USER, 0, 42),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_MASK, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 6, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: false,
                allow_private: false,
            },
            TestCase {
                name: "named user for euid and root allowed",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_USER, 7, 0),
                    (POSIX_ACL_TAG_USER, 7, EUID as u32),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_MASK, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: true,
                allow_private: true,
            },
            TestCase {
                name: "wrong version fails closed",
                data: encode_test_posix_acl(1, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: false,
                allow_private: false,
            },
            TestCase {
                name: "truncated payload fails closed",
                data: vec![2, 0, 0, 0, 1, 0],
                allow_ancestor: false,
                allow_private: false,
            },
            TestCase {
                name: "missing mask for named user fails closed",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_USER, 0, 42),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: false,
                allow_private: false,
            },
            TestCase {
                name: "unknown tag fails closed",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 7, POSIX_ACL_UNDEFINED_ID),
                    (0x99, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: false,
                allow_private: false,
            },
            TestCase {
                name: "invalid permission bits fail closed",
                data: encode_test_posix_acl(POSIX_ACL_XATTR_VERSION, &[
                    (POSIX_ACL_TAG_USER_OBJ, 0x0f, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_GROUP_OBJ, 0, POSIX_ACL_UNDEFINED_ID),
                    (POSIX_ACL_TAG_OTHER, 0, POSIX_ACL_UNDEFINED_ID),
                ]),
                allow_ancestor: false,
                allow_private: false,
            },
        ];

        for tc in &cases {
            let ancestor_result = verify_posix_access_acl(&tc.data, EUID, false);
            if tc.allow_ancestor {
                assert!(ancestor_result.is_ok(), "ancestor should be allowed: {}", tc.name);
            } else {
                assert!(ancestor_result.is_err(), "ancestor should be rejected: {}", tc.name);
            }

            let private_result = verify_posix_access_acl(&tc.data, EUID, true);
            if tc.allow_private {
                assert!(private_result.is_ok(), "private should be allowed: {}", tc.name);
            } else {
                assert!(private_result.is_err(), "private should be rejected: {}", tc.name);
            }
        }
    }
}