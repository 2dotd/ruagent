//! Trusted instance-root opening and private-file checks.
//! Ported from `docker-agent/pkg/programresume/{instance_unix.go,
//! instance_acl_linux.go, instance_acl_darwin.go, instance_parent_other.go}`.
//!
//! Every directory from `/` down to the data dir is walked through open
//! descriptors, so an ancestor cannot be swapped between checks, and each
//! component's ownership, mode and ACL are verified. The returned descriptor
//! of the private `resume-instances` subdirectory plays the role of Go's
//! `os.Root`: all later file I/O goes through `*at` calls relative to it.

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use imp::*;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) use other::*;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod imp {
    use std::ffi::CString;
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::path::PathBuf;

    use anyhow::{anyhow, bail, Result};

    use super::super::instance::{INSTANCE_DIR_NAME, MAX_INSTANCE_BYTES};
    use super::super::posix_acl::AclError;

    const MAX_DARWIN_ROOT_SYMLINK_HOPS: usize = 8;

    #[cfg(target_os = "macos")]
    const DIR_TRAVERSE_OPEN_FLAGS: libc::c_int =
        libc::O_SEARCH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    #[cfg(target_os = "linux")]
    const DIR_TRAVERSE_OPEN_FLAGS: libc::c_int =
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    /// The subset of `stat` the checks need, normalised across platforms.
    #[derive(Clone, Copy)]
    pub(crate) struct Stat {
        pub dev: u64,
        pub ino: u64,
        pub uid: u32,
        pub mode: u32,
        pub size: i64,
        mtime: (i64, i64),
    }

    #[allow(clippy::unnecessary_cast)] // field widths differ between Linux and macOS
    fn to_stat(st: &libc::stat) -> Stat {
        Stat {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
            uid: st.st_uid as u32,
            mode: st.st_mode as u32,
            size: st.st_size as i64,
            mtime: (st.st_mtime as i64, st.st_mtime_nsec as i64),
        }
    }

    #[allow(clippy::unnecessary_cast)]
    const S_IFMT: u32 = libc::S_IFMT as u32;
    #[allow(clippy::unnecessary_cast)]
    const S_IFDIR: u32 = libc::S_IFDIR as u32;
    #[allow(clippy::unnecessary_cast)]
    const S_IFLNK: u32 = libc::S_IFLNK as u32;
    #[allow(clippy::unnecessary_cast)]
    const S_IFREG: u32 = libc::S_IFREG as u32;

    impl Stat {
        fn kind(&self) -> u32 {
            self.mode & S_IFMT
        }
        pub fn is_regular(&self) -> bool {
            self.kind() == S_IFREG
        }
        pub fn modified(&self) -> Option<std::time::SystemTime> {
            let (sec, nsec) = self.mtime;
            let secs = u64::try_from(sec).ok()?;
            let nanos = u32::try_from(nsec).ok()?;
            std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(secs, nanos))
        }
    }

    fn cstr(s: &str) -> io::Result<CString> {
        CString::new(s).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
    }

    fn errno() -> io::Error {
        io::Error::last_os_error()
    }

    fn euid() -> u32 {
        // SAFETY: geteuid has no preconditions.
        unsafe { libc::geteuid() }
    }

    pub(crate) fn fstat(fd: RawFd) -> io::Result<Stat> {
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: st is a valid out pointer for fstat.
        if unsafe { libc::fstat(fd, st.as_mut_ptr()) } != 0 {
            return Err(errno());
        }
        // SAFETY: fstat succeeded and filled st.
        Ok(to_stat(unsafe { &st.assume_init() }))
    }

    /// `fstatat(dir, name, AT_SYMLINK_NOFOLLOW)`.
    pub(crate) fn lstat_at(dir: RawFd, name: &str) -> io::Result<Stat> {
        let c = cstr(name)?;
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: c is NUL-terminated and st is a valid out pointer.
        if unsafe { libc::fstatat(dir, c.as_ptr(), st.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW) }
            != 0
        {
            return Err(errno());
        }
        // SAFETY: fstatat succeeded and filled st.
        Ok(to_stat(unsafe { &st.assume_init() }))
    }

    pub(crate) fn open_at(
        dir: RawFd,
        name: &str,
        flags: libc::c_int,
        mode: u32,
    ) -> io::Result<OwnedFd> {
        let c = cstr(name)?;
        // SAFETY: c is NUL-terminated; the returned fd is owned below.
        let fd = unsafe { libc::openat(dir, c.as_ptr(), flags, mode as libc::c_uint) };
        if fd < 0 {
            return Err(errno());
        }
        // SAFETY: fd is a freshly opened descriptor we own.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    pub(crate) fn unlink_at(dir: RawFd, name: &str) -> io::Result<()> {
        let c = cstr(name)?;
        // SAFETY: c is NUL-terminated.
        if unsafe { libc::unlinkat(dir, c.as_ptr(), 0) } != 0 {
            return Err(errno());
        }
        Ok(())
    }

    pub(crate) fn rename_at(dir: RawFd, from: &str, to: &str) -> io::Result<()> {
        let (f, t) = (cstr(from)?, cstr(to)?);
        // SAFETY: both names are NUL-terminated.
        if unsafe { libc::renameat(dir, f.as_ptr(), dir, t.as_ptr()) } != 0 {
            return Err(errno());
        }
        Ok(())
    }

    /// Go `openTrustedInstanceRoot`: returns the private subdirectory's
    /// descriptor and its resolved path.
    pub(crate) fn open_trusted_instance_root(
        data_dir: &str,
        create: bool,
    ) -> Result<(OwnedFd, PathBuf)> {
        let cleaned = clean(data_dir);
        let (dir_fd, resolved) = walk_trusted_path(split_unix_components(&cleaned), 0)?;
        let dir = dir_fd.as_raw_fd();

        if create {
            let c = cstr(INSTANCE_DIR_NAME)?;
            // SAFETY: c is NUL-terminated.
            if unsafe { libc::mkdirat(dir, c.as_ptr(), 0o700) } != 0 {
                let e = errno();
                if e.raw_os_error() != Some(libc::EEXIST) {
                    return Err(e.into());
                }
            }
        }
        let sub_path = resolved.join(INSTANCE_DIR_NAME);
        let sub_lstat = match lstat_at(dir, INSTANCE_DIR_NAME) {
            Ok(st) => st,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                bail!("lstat {}: file does not exist", sub_path.display())
            }
            Err(e) => return Err(e.into()),
        };
        if sub_lstat.kind() != S_IFDIR {
            bail!("unsafe instance state directory");
        }
        let sub_fd = open_at(
            dir,
            INSTANCE_DIR_NAME,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0,
        )?;
        let sub_stat =
            fstat(sub_fd.as_raw_fd()).map_err(|_| anyhow!("instance state directory changed"))?;
        if !same_unix_stat(&sub_lstat, &sub_stat) {
            bail!("instance state directory changed");
        }
        check_trusted_fd(sub_fd.as_raw_fd(), &sub_stat, true, true)?;
        Ok((sub_fd, sub_path))
    }

    // filepath.Clean for an absolute path.
    fn clean(p: &str) -> String {
        let mut out: Vec<&str> = Vec::new();
        for c in p.split('/') {
            match c {
                "" | "." => {}
                ".." => {
                    out.pop();
                }
                c => out.push(c),
            }
        }
        format!("/{}", out.join("/"))
    }

    /// Go `splitUnixComponents`.
    fn split_unix_components(abs: &str) -> Vec<String> {
        abs.split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// Go `walkTrustedPath`.
    fn walk_trusted_path(components: Vec<String>, hops: usize) -> Result<(OwnedFd, PathBuf)> {
        if hops > MAX_DARWIN_ROOT_SYMLINK_HOPS {
            bail!("too many symlinks in instance path");
        }
        let mut dir_fd = open_at(libc::AT_FDCWD, "/", DIR_TRAVERSE_OPEN_FLAGS, 0)?;
        let root_stat = fstat(dir_fd.as_raw_fd())?;
        check_trusted_fd(dir_fd.as_raw_fd(), &root_stat, components.is_empty(), false)?;

        let mut resolved = PathBuf::from("/");
        for (idx, component) in components.iter().enumerate() {
            let is_final = idx == components.len() - 1;
            let unsafe_component = || anyhow!("unsafe instance path component {component:?}");
            let lstat = lstat_at(dir_fd.as_raw_fd(), component)
                .map_err(|e| anyhow!("unsafe instance path component {component:?}: {e}"))?;
            if lstat.kind() == S_IFLNK {
                // macOS top-level system links (/var -> private/var) live in a
                // root-owned / and point under /private/. Never follow user
                // symlinks or a symlink at the final component.
                if idx == 0 && !is_final && is_trusted_darwin_system_symlink(&lstat) {
                    let target = read_link_at(dir_fd.as_raw_fd(), component)
                        .map_err(|_| unsafe_component())?;
                    let expanded =
                        resolve_darwin_system_link(&target).ok_or_else(unsafe_component)?;
                    let mut next = split_unix_components(&expanded);
                    next.extend(components[idx + 1..].iter().cloned());
                    drop(dir_fd);
                    return walk_trusted_path(next, hops + 1);
                }
                return Err(unsafe_component());
            }
            if lstat.kind() != S_IFDIR {
                return Err(unsafe_component());
            }
            let next_fd = open_at(dir_fd.as_raw_fd(), component, DIR_TRAVERSE_OPEN_FLAGS, 0)?;
            let next_stat =
                fstat(next_fd.as_raw_fd()).map_err(|_| anyhow!("instance path changed"))?;
            if !same_unix_stat(&lstat, &next_stat) {
                bail!("instance path changed");
            }
            check_trusted_fd(next_fd.as_raw_fd(), &next_stat, is_final, false)?;
            dir_fd = next_fd;
            resolved.push(component);
        }
        Ok((dir_fd, resolved))
    }

    /// Go `readLinkAt`.
    fn read_link_at(dir: RawFd, name: &str) -> Result<String> {
        let c = cstr(name)?;
        let mut buf = vec![0u8; 256];
        loop {
            // SAFETY: buf is valid for buf.len() bytes and c is NUL-terminated.
            let n =
                unsafe { libc::readlinkat(dir, c.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                return Err(errno().into());
            }
            let n = n as usize;
            if n < buf.len() {
                buf.truncate(n);
                return Ok(String::from_utf8_lossy(&buf).into_owned());
            }
            if buf.len() >= 4096 {
                bail!("symlink target too long");
            }
            buf = vec![0u8; buf.len() * 2];
        }
    }

    /// Go `isTrustedDarwinSystemSymlink`.
    fn is_trusted_darwin_system_symlink(st: &Stat) -> bool {
        cfg!(target_os = "macos") && st.uid == 0
    }

    /// Go `resolveDarwinSystemLink`: `None` unless the target lies under /private/.
    fn resolve_darwin_system_link(target: &str) -> Option<String> {
        let cleaned = clean(&format!("/{}", target.trim_start_matches('/')));
        cleaned.starts_with("/private/").then_some(cleaned)
    }

    /// Go `sameUnixStat` / `sameFileInfoAndStat`.
    pub(crate) fn same_unix_stat(a: &Stat, b: &Stat) -> bool {
        a.dev == b.dev && a.ino == b.ino
    }

    /// Go `checkTrustedFD`.
    fn check_trusted_fd(fd: RawFd, st: &Stat, owner_only: bool, private: bool) -> Result<()> {
        const UNSAFE: &str = "unsafe instance path ownership or permissions";
        if st.kind() != S_IFDIR {
            bail!(UNSAFE);
        }
        let euid = euid();
        if owner_only {
            if st.uid != euid {
                bail!("instance directory must be owned by the current user");
            }
        } else if st.uid != 0 && st.uid != euid {
            bail!(UNSAFE);
        }
        if st.mode & 0o022 != 0 {
            bail!(UNSAFE);
        }
        if private && st.mode & 0o077 != 0 {
            bail!("unsafe instance state directory");
        }
        verify_no_granting_acl(fd, private).map_err(Into::into)
    }

    /// Go `verifyPrivateFile`.
    pub(crate) fn verify_private_file(f: &File) -> Result<Stat> {
        let st = fstat(f.as_raw_fd()).map_err(|_| anyhow!("unsafe instance state file"))?;
        if !st.is_regular()
            || st.uid != euid()
            || st.mode & 0o077 != 0
            || st.size > MAX_INSTANCE_BYTES as i64
        {
            bail!("unsafe instance state file");
        }
        verify_no_granting_acl(f.as_raw_fd(), true)?;
        Ok(st)
    }

    #[cfg(target_os = "macos")]
    mod acl_ffi {
        use std::ffi::c_void;
        pub type AclT = *mut c_void;
        pub type AclEntryT = *mut c_void;
        pub const ACL_TYPE_EXTENDED: libc::c_int = 0x0000_0100;
        pub const ACL_FIRST_ENTRY: libc::c_int = 0;
        pub const ACL_NEXT_ENTRY: libc::c_int = -1;
        pub const ACL_EXTENDED_DENY: libc::c_int = 2;
        extern "C" {
            pub fn acl_get_fd_np(fd: libc::c_int, ty: libc::c_int) -> AclT;
            pub fn acl_get_entry(
                acl: AclT,
                entry_id: libc::c_int,
                entry_p: *mut AclEntryT,
            ) -> libc::c_int;
            pub fn acl_get_tag_type(entry: AclEntryT, tag: *mut libc::c_int) -> libc::c_int;
            pub fn acl_free(obj: *mut c_void) -> libc::c_int;
        }
    }

    /// Go `verifyNoGrantingACL` (darwin): no extended ACL, or only
    /// `ACL_EXTENDED_DENY` entries such as macOS's default home-directory
    /// "everyone deny delete" entry.
    #[cfg(target_os = "macos")]
    fn verify_no_granting_acl(fd: RawFd, _private: bool) -> Result<(), AclError> {
        use acl_ffi::*;
        // SAFETY: plain libSystem ACL calls on a valid fd; the ACL is freed on every path.
        unsafe {
            let acl = acl_get_fd_np(fd, ACL_TYPE_EXTENDED);
            if acl.is_null() {
                return match errno().raw_os_error() {
                    Some(libc::ENOENT) => Ok(()),
                    _ => Err(AclError::Unverifiable),
                };
            }
            let mut entry: AclEntryT = std::ptr::null_mut();
            let mut rc = acl_get_entry(acl, ACL_FIRST_ENTRY, &mut entry);
            let mut result = Ok(());
            while rc == 0 {
                let mut tag: libc::c_int = 0;
                if acl_get_tag_type(entry, &mut tag) != 0 {
                    result = Err(AclError::Unverifiable);
                    break;
                }
                if tag != ACL_EXTENDED_DENY {
                    result = Err(AclError::Granting);
                    break;
                }
                rc = acl_get_entry(acl, ACL_NEXT_ENTRY, &mut entry);
            }
            if result.is_ok() && rc != -1 {
                result = Err(AclError::Unverifiable);
            }
            acl_free(acl);
            result
        }
    }

    #[cfg(target_os = "linux")]
    const MAX_POSIX_ACL_BYTES: usize = 64 * 1024;

    /// Go `verifyNoGrantingACL` (linux): POSIX access ACL must not grant to
    /// others, and no NFSv4 ACL may be present.
    #[cfg(target_os = "linux")]
    fn verify_no_granting_acl(fd: RawFd, private: bool) -> Result<(), AclError> {
        use super::super::posix_acl::verify_posix_access_acl;
        let not_supported = |e: &io::Error| matches!(e.raw_os_error(), Some(c) if c == libc::EOPNOTSUPP || c == libc::ENOTSUP);
        match read_fd_xattr(fd, "system.posix_acl_access") {
            Ok(data) => verify_posix_access_acl(&data, i64::from(euid()), private)?,
            Err(e) if e.raw_os_error() == Some(libc::ENODATA) => {}
            // With POSIX ACL xattrs disabled on a local filesystem the mode
            // bits are authoritative; fail closed on network/FUSE filesystems.
            Err(e) if not_supported(&e) => verify_local_posix_mode_fs(fd)?,
            Err(_) => return Err(AclError::Unverifiable),
        }
        let name = cstr("system.nfs4_acl").map_err(|_| AclError::Unverifiable)?;
        // SAFETY: size query with a null buffer.
        let n = unsafe { libc::fgetxattr(fd, name.as_ptr(), std::ptr::null_mut(), 0) };
        if n >= 0 {
            return Err(AclError::Granting);
        }
        let e = errno();
        match e.raw_os_error() {
            Some(libc::ENODATA) => Ok(()),
            _ if not_supported(&e) => verify_local_posix_mode_fs(fd),
            _ => Err(AclError::Unverifiable),
        }
    }

    /// Go `readFDXattr`.
    #[cfg(target_os = "linux")]
    fn read_fd_xattr(fd: RawFd, attr: &str) -> io::Result<Vec<u8>> {
        let unverifiable = || io::Error::other(AclError::Unverifiable.to_string());
        let name = cstr(attr)?;
        for _ in 0..2 {
            // SAFETY: size query with a null buffer.
            let size = unsafe { libc::fgetxattr(fd, name.as_ptr(), std::ptr::null_mut(), 0) };
            if size < 0 {
                return Err(errno());
            }
            let size = size as usize;
            if size == 0 || size > MAX_POSIX_ACL_BYTES {
                return Err(unverifiable());
            }
            let mut buf = vec![0u8; size];
            // SAFETY: buf is valid for size bytes.
            let n = unsafe { libc::fgetxattr(fd, name.as_ptr(), buf.as_mut_ptr().cast(), size) };
            if n < 0 {
                let e = errno();
                if e.raw_os_error() == Some(libc::ERANGE) {
                    continue;
                }
                return Err(e);
            }
            buf.truncate(n as usize);
            return Ok(buf);
        }
        Err(unverifiable())
    }

    /// Go `verifyLocalPOSIXModeFS`: only local filesystems whose mode bits
    /// are authoritative pass.
    #[cfg(target_os = "linux")]
    #[allow(clippy::unnecessary_cast)]
    fn verify_local_posix_mode_fs(fd: RawFd) -> Result<(), AclError> {
        const TMPFS_MAGIC: i64 = 0x0102_1994;
        const EXT4_SUPER_MAGIC: i64 = 0xEF53;
        const XFS_SUPER_MAGIC: i64 = 0x5846_5342;
        const BTRFS_SUPER_MAGIC: i64 = 0x9123_683E;
        const OVERLAYFS_SUPER_MAGIC: i64 = 0x794C_7630;
        const F2FS_SUPER_MAGIC: i64 = 0xF2F5_2010;
        const RAMFS_MAGIC: i64 = 0x8584_58F6;
        let mut st = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: st is a valid out pointer for fstatfs.
        if unsafe { libc::fstatfs(fd, st.as_mut_ptr()) } != 0 {
            return Err(AclError::Unverifiable);
        }
        // SAFETY: fstatfs succeeded.
        let mut fs_type = unsafe { st.assume_init() }.f_type as i64;
        // f_type is 32-bit on 32-bit Linux: undo sign extension of magics >= 0x80000000.
        if (-0x8000_0000..0).contains(&fs_type) {
            fs_type += 1 << 32;
        }
        match fs_type {
            TMPFS_MAGIC
            | EXT4_SUPER_MAGIC
            | XFS_SUPER_MAGIC
            | BTRFS_SUPER_MAGIC
            | OVERLAYFS_SUPER_MAGIC
            | F2FS_SUPER_MAGIC
            | RAMFS_MAGIC => Ok(()),
            _ => Err(AclError::Unverifiable),
        }
    }
}

/// Go `instance_parent_other.go`: fail closed where private ACLs cannot be verified.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod other {
    use anyhow::{bail, Result};

    pub(crate) fn unsupported() -> Result<()> {
        if cfg!(windows) {
            // Windows file modes do not establish private ACLs.
            bail!("instance state storage is not supported on Windows");
        }
        bail!("instance state storage is not supported on this platform")
    }
}
