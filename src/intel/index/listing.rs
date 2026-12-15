//! Directory listings that carry a change stamp for every entry, so a warm
//! index run can find candidates without opening each file. A stamp is only
//! a hint: the parent module decides when one may stand in for a read.
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::{self, File},
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const NS: i64 = 1_000_000_000;

/// Choose the policy for the canonical project root. Nested mounts and
/// redirected storage can be invisible here. The explicit verify mode
/// always takes precedence.
#[cfg(windows)]
pub(super) fn local_stamps(root: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(prefix)) = root.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false; // Also covers UNC and verbatim UNC roots.
    };
    let drive = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: drive is a NUL-terminated drive root, live throughout the call.
    // DRIVE_FIXED or DRIVE_RAMDISK. Mapped, unknown and removable drives verify.
    matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 3 | 6)
}

#[cfg(target_os = "linux")]
pub(super) fn local_stamps(root: &Path) -> bool {
    use std::{io::Read, os::unix::fs::MetadataExt};
    let Ok(meta) = root.metadata() else {
        return false;
    };
    let Ok(file) = File::open("/proc/self/mountinfo") else {
        return false;
    };
    let mut mounts = String::new();
    file.take(1024 * 1024).read_to_string(&mut mounts).is_ok() && local_mount(meta.dev(), &mounts)
}

#[cfg(target_os = "linux")]
fn local_mount(device: u64, mounts: &str) -> bool {
    // Linux dev_t encodes a 12:8 legacy pair plus the high bits of each.
    let major = ((device >> 8) & 0xfff) | ((device >> 32) & 0xffff_f000);
    let minor = (device & 0xff) | ((device >> 12) & 0xffff_ff00);
    let wanted = format!("{major}:{minor}");
    mounts.lines().any(|line| {
        if line.split_ascii_whitespace().nth(2) != Some(wanted.as_str()) {
            return false;
        }
        let kind = line
            .split_once(" - ")
            .and_then(|(_, tail)| tail.split_ascii_whitespace().next());
        matches!(
            kind,
            Some(
                "ext2"
                    | "ext3"
                    | "ext4"
                    | "xfs"
                    | "btrfs"
                    | "f2fs"
                    | "zfs"
                    | "overlay"
                    | "tmpfs"
                    | "ramfs"
            )
        )
    })
}

#[cfg(target_os = "macos")]
pub(super) fn local_stamps(root: &Path) -> bool {
    !root.starts_with("/Volumes") && !root.starts_with("/Network")
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(super) fn local_stamps(_root: &Path) -> bool {
    false
}

/// What the file system reports about one file. Equal stamps alone never
/// prove equal content; see `settled` and the verification rules in `index`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Stamp {
    /// Device or volume serial, then inode or file id.
    pub id: [u64; 2],
    pub len: u64,
    /// Last write, nanoseconds since the Unix epoch.
    pub modified: i64,
    /// Last status change (Unix ctime, Windows ChangeTime) in nanoseconds
    /// since the Unix epoch; 0 where the file system keeps none. Writes,
    /// permission changes and resetting the write time all move it.
    pub changed: i64,
    /// Unix mode or Windows attributes.
    pub mode: u64,
}

impl Stamp {
    /// Same content state through a listing and an open handle. File ids and
    /// attribute bits are reported differently by the two, so only size and
    /// times count here.
    pub fn same_state(&self, other: &Stamp) -> bool {
        self.len == other.len && self.modified == other.modified && self.changed == other.changed
    }

    /// The newest time and whether it carries sub-second precision. Coarse
    /// file systems (FAT, some network shares) store whole seconds or worse.
    fn newest(&self) -> (i64, bool) {
        let fine = self.modified % NS != 0 || self.changed % NS != 0;
        (self.modified.max(self.changed), fine)
    }

    /// True when any write after `now` must move this stamp: its newest time
    /// lies at least one timestamp granule before `now`. Otherwise a write in
    /// the same granule could leave the stamp unchanged (a "racy" entry).
    pub fn settled(&self, now: i64, fine: i64, coarse: i64) -> bool {
        let (newest, is_fine) = self.newest();
        newest.saturating_add(if is_fine { fine } else { coarse }) <= now
    }

    /// Nanoseconds to wait until a read could settle this stamp, if the file
    /// system has fine timestamps and the stamp is not in the future.
    pub fn wait(&self, now: i64, fine: i64) -> Option<i64> {
        let (newest, is_fine) = self.newest();
        (is_fine && newest <= now).then(|| newest.saturating_add(fine).saturating_sub(now).max(0))
    }
}

/// Wall clock in the unit of [`Stamp`] times.
pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

/// One directory entry. `linked` covers symlinks, junctions and every other
/// reparse point; such an entry is neither `dir` nor `file` for the walk.
pub(super) struct Item {
    pub name: OsString,
    pub dir: bool,
    pub file: bool,
    pub linked: bool,
    pub len: u64,
    /// `None` where the platform cannot report a status change time cheaply;
    /// such files are read on every run.
    pub stamp: Option<Stamp>,
}

/// Lists `dir` without following links. On Windows one handle enumeration
/// returns every stamp; on Unix each entry costs one `fstatat`.
pub(super) fn list(dir: &Path) -> io::Result<Vec<io::Result<Item>>> {
    #[cfg(windows)]
    {
        match windows::list(dir) {
            // File systems without FileIdBothDirectoryInfo fall back to a
            // plain listing without stamps.
            Err(err) if matches!(err.raw_os_error(), Some(1 | 50 | 87 | 124)) => {}
            other => return other,
        }
    }
    Ok(fs::read_dir(dir)?
        .take(super::MAX_ENTRIES + 1)
        .map(|entry| -> io::Result<Item> {
            let entry = entry?;
            // Neither platform follows a link here.
            let meta = entry.metadata()?;
            let linked = super::linked(&meta);
            Ok(Item {
                name: entry.file_name(),
                dir: meta.is_dir() && !linked,
                file: meta.is_file() && !linked,
                linked,
                len: meta.len(),
                stamp: portable_stamp(&meta),
            })
        })
        .collect())
}

#[cfg(unix)]
fn portable_stamp(meta: &fs::Metadata) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    if meta.nlink() != 1 {
        return None;
    }
    Some(Stamp {
        id: [meta.dev(), meta.ino()],
        len: meta.len(),
        modified: meta
            .mtime()
            .wrapping_mul(NS)
            .wrapping_add(meta.mtime_nsec()),
        changed: meta
            .ctime()
            .wrapping_mul(NS)
            .wrapping_add(meta.ctime_nsec()),
        mode: u64::from(meta.mode()),
    })
}

#[cfg(not(unix))]
fn portable_stamp(_meta: &fs::Metadata) -> Option<Stamp> {
    None
}

/// The stamp of an open file, current at the time of the call.
pub(super) fn opened(file: &File) -> io::Result<Stamp> {
    #[cfg(unix)]
    {
        portable_stamp(&file.metadata()?).ok_or_else(|| io::Error::other("No stamp"))
    }
    #[cfg(windows)]
    {
        windows::opened(file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

#[cfg(windows)]
mod windows {
    use super::{Item, Stamp};
    use std::{
        ffi::OsString,
        fs::{File, OpenOptions},
        io,
        os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
        path::Path,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle, GetFileInformationByHandleEx,
    };

    const DIRECTORY: u32 = 0x10;
    const REPARSE: u32 = 0x400;
    const NO_MORE_FILES: i32 = 18;
    /// FILE_ID_BOTH_DIR_INFO up to FileName.
    const HEAD: usize = 104;
    const DOT: u16 = b'.' as u16;

    /// FILETIME (100 ns since 1601) to nanoseconds since 1970; 0 stays unknown.
    fn filetime(value: i64) -> i64 {
        if value == 0 {
            0
        } else {
            value
                .saturating_sub(116_444_736_000_000_000)
                .saturating_mul(100)
        }
    }

    pub(super) fn list(dir: &Path) -> io::Result<Vec<io::Result<Item>>> {
        // FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES; BACKUP_SEMANTICS opens a
        // directory, OPEN_REPARSE_POINT opens a junction itself, never its target.
        let handle = OpenOptions::new()
            .access_mode(0x0001 | 0x0080)
            .custom_flags(0x0200_0000 | 0x0020_0000)
            .open(dir)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `handle` owns a live handle for this synchronous call, and
        // `info` is an initialized, exclusively borrowed output buffer.
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // The listing below reads through this handle, so a folder swapped for
        // a junction after the caller's checks is refused here.
        if info.dwFileAttributes & DIRECTORY == 0 || info.dwFileAttributes & REPARSE != 0 {
            return Err(io::Error::other(
                "Directory changed or linked while listing",
            ));
        }
        let volume = u64::from(info.dwVolumeSerialNumber);
        // u64 storage keeps every record 8-byte aligned as the API requires.
        let mut buffer = vec![0u64; 8192];
        let size = (buffer.len() * 8) as u32;
        let mut items = Vec::new();
        loop {
            // SAFETY: the buffer is writable for `size` bytes and outlives the
            // synchronous call; 10 is FileIdBothDirectoryInfo, which continues
            // the enumeration that the first call on a fresh handle starts.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    handle.as_raw_handle(),
                    10,
                    buffer.as_mut_ptr().cast(),
                    size,
                )
            };
            if ok == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(NO_MORE_FILES) {
                    return Ok(items);
                }
                return Err(err);
            }
            // SAFETY: u8 has no alignment or validity requirements and the
            // u64 buffer is fully initialized.
            let bytes = unsafe {
                std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), buffer.len() * 8)
            };
            records(bytes, volume, &mut items)?;
            if items.len() > super::super::MAX_ENTRIES {
                return Ok(items);
            }
        }
    }

    /// Decodes one batch of FILE_ID_BOTH_DIR_INFO records with bounds checks.
    fn records(bytes: &[u8], volume: u64, items: &mut Vec<io::Result<Item>>) -> io::Result<()> {
        let bad = || io::Error::other("Malformed directory listing");
        let mut offset = 0usize;
        loop {
            let head = bytes.get(offset..offset + HEAD).ok_or_else(bad)?;
            let u32_at = |at: usize| {
                u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]])
            };
            let i64_at = |at: usize| {
                let mut raw = [0u8; 8];
                raw.copy_from_slice(&head[at..at + 8]);
                i64::from_le_bytes(raw)
            };
            let next = u32_at(0) as usize;
            let attributes = u32_at(56);
            let name_len = u32_at(60) as usize;
            let name = bytes
                .get(offset + HEAD..offset + HEAD + name_len)
                .filter(|name| name.len() % 2 == 0)
                .ok_or_else(bad)?;
            let wide: Vec<u16> = name
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect();
            if wide != [DOT] && wide != [DOT, DOT] {
                let linked = attributes & REPARSE != 0;
                let dir = attributes & DIRECTORY != 0;
                let len = i64_at(40) as u64;
                items.push(Ok(Item {
                    name: OsString::from_wide(&wide),
                    dir: dir && !linked,
                    file: !dir && !linked,
                    linked,
                    len,
                    stamp: Some(Stamp {
                        id: [volume, i64_at(96) as u64],
                        len,
                        modified: filetime(i64_at(24)),
                        changed: filetime(i64_at(32)),
                        mode: u64::from(attributes),
                    }),
                }));
            }
            if next == 0 {
                return Ok(());
            }
            offset = offset.checked_add(next).ok_or_else(bad)?;
        }
    }

    pub(super) fn opened(file: &File) -> io::Result<Stamp> {
        // FILE_BASIC_INFO: creation, access, write and change time (i64
        // each), then the attributes; 40 bytes with padding.
        let mut info = [0u64; 5];
        // SAFETY: `file` owns a live handle for this synchronous call, and
        // `info` is a writable, 8-byte aligned buffer of 40 bytes.
        let ok = unsafe {
            GetFileInformationByHandleEx(file.as_raw_handle(), 0, info.as_mut_ptr().cast(), 40)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Stamp {
            id: [0, 0],
            len: file.metadata()?.len(),
            modified: filetime(info[2] as i64),
            changed: filetime(info[3] as i64),
            mode: info[4] & 0xffff_ffff,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn record(name: &str, attributes: u32, next: u32) -> Vec<u8> {
            let wide: Vec<u16> = name.encode_utf16().collect();
            let mut raw = vec![0u8; HEAD];
            raw[0..4].copy_from_slice(&next.to_le_bytes());
            raw[24..32].copy_from_slice(&(116_444_736_000_000_000i64 + 15).to_le_bytes());
            raw[32..40].copy_from_slice(&(116_444_736_000_000_000i64 + 17).to_le_bytes());
            raw[40..48].copy_from_slice(&9i64.to_le_bytes());
            raw[56..60].copy_from_slice(&attributes.to_le_bytes());
            raw[60..64].copy_from_slice(&((wide.len() * 2) as u32).to_le_bytes());
            raw[96..104].copy_from_slice(&77i64.to_le_bytes());
            for unit in wide {
                raw.extend_from_slice(&unit.to_le_bytes());
            }
            while !raw.len().is_multiple_of(8) {
                raw.push(0);
            }
            raw
        }

        #[test]
        fn decodes_records_skips_dots_and_rejects_truncation() {
            let mut bytes = Vec::new();
            for (name, attributes) in [(".", DIRECTORY), ("..", DIRECTORY), ("Shop.luau", 0x20)] {
                let mut one = record(name, attributes, 0);
                let next = if name == "Shop.luau" {
                    0
                } else {
                    one.len() as u32
                };
                one[0..4].copy_from_slice(&next.to_le_bytes());
                bytes.extend(one);
            }
            bytes.extend(record("Linked", DIRECTORY | REPARSE, 0));
            let mut items = Vec::new();
            records(&bytes, 5, &mut items).unwrap();
            assert_eq!(items.len(), 1);
            let item = items.pop().unwrap().unwrap();
            assert_eq!(item.name.to_str(), Some("Shop.luau"));
            assert!(item.file && !item.dir && !item.linked);
            let stamp = item.stamp.unwrap();
            assert_eq!(stamp.id, [5, 77]);
            assert_eq!((stamp.len, stamp.modified, stamp.changed), (9, 1500, 1700));
            let linked = record("Linked", DIRECTORY | REPARSE, 0);
            records(&linked, 5, &mut items).unwrap();
            let item = items.pop().unwrap().unwrap();
            assert!(item.linked && !item.dir && !item.file);
            let truncated = &linked[..HEAD + 2];
            assert!(records(truncated, 5, &mut Vec::new()).is_err());
            let mut runaway = record("a", 0, 4096);
            runaway.truncate(HEAD + 8);
            assert!(records(&runaway, 5, &mut Vec::new()).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn mount_policy_checks_the_roots_device_and_declines_unknown_mounts() {
        let mounts =
            "71 1 8:2 / / rw - ext4 /dev/disk rw\n72 1 0:4144 / /remote rw - nfs4 host:/ rw\n";
        assert!(local_mount(0x802, mounts));
        assert!(!local_mount(0x1000030, mounts));
        assert!(!local_mount(0x803, mounts));
        assert!(!local_mount(
            0x802,
            "71 1 8:2 / / rw - fuse.sshfs host:/ rw"
        ));
    }

    #[cfg(windows)]
    #[test]
    fn unc_roots_use_verification_without_contacting_the_share() {
        for path in [r"\\server\share\game", r"\\?\UNC\server\share\game"] {
            assert!(!local_stamps(Path::new(path)));
        }
    }

    fn stamp(modified: i64, changed: i64) -> Stamp {
        Stamp {
            id: [1, 2],
            len: 3,
            modified,
            changed,
            mode: 0,
        }
    }

    #[test]
    fn settling_needs_a_full_granule_and_respects_coarse_clocks() {
        let fine = 100;
        let coarse = 3 * NS;
        let now = 50 * NS;
        // Sub-second times: one fine granule suffices.
        assert!(stamp(now - 101, now - 200).settled(now, fine, coarse));
        assert!(!stamp(now - 99, now - 200).settled(now, fine, coarse));
        // The status change time counts as well as the write time.
        assert!(!stamp(now - 500, now - 50).settled(now, fine, coarse));
        // Whole seconds: only the coarse margin.
        assert!(!stamp(now - NS, 0).settled(now, fine, coarse));
        assert!(stamp(now - 3 * NS, 0).settled(now, fine, coarse));
        // Future times never settle and are not waited for.
        assert!(!stamp(now + 1001, 0).settled(now, fine, coarse));
        assert_eq!(stamp(now + 1001, 0).wait(now, fine), None);
        assert_eq!(stamp(now - NS, 0).wait(now, fine), None);
        assert_eq!(stamp(now - 40, now - 60).wait(now, fine), Some(60));
        assert_eq!(stamp(now - 4000, now - 6000 + 1).wait(now, fine), Some(0));
    }

    #[test]
    fn same_state_ignores_ids_and_modes_but_not_times() {
        let a = stamp(10, 20);
        let mut b = a;
        b.id = [9, 9];
        b.mode = 7;
        assert!(a.same_state(&b));
        b.changed += 1;
        assert!(!a.same_state(&b));
    }

    #[test]
    fn listing_reports_files_dirs_and_open_handles_agree() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("Sub")).unwrap();
        fs::write(temp.path().join("A.luau"), b"return 1").unwrap();
        let mut items: Vec<Item> = list(temp.path())
            .unwrap()
            .into_iter()
            .map(Result::unwrap)
            .collect();
        items.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(items.len(), 2);
        assert!(items[0].file && !items[0].dir && items[0].len == 8);
        assert!(items[1].dir && !items[1].file && !items[1].linked);
        #[cfg(any(unix, windows))]
        {
            let seen = items[0].stamp.unwrap();
            let open = opened(&File::open(temp.path().join("A.luau")).unwrap()).unwrap();
            assert!(seen.same_state(&open), "{seen:?} {open:?}");
            assert!(seen.modified > 0 && seen.changed > 0);
        }
    }
}
