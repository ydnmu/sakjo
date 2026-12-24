//! Per-volume file identities from buffered directory queries. No volume handle or admin rights.
use super::*;
use disk::{Usage, plain};
use std::{
    io,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
};
use windows_sys::Win32::Storage::FileSystem::*;

pub fn scan(root: &Path, cancel: impl Fn() -> bool) -> io::Result<Usage> {
    walk(root, cancel, &mut HashSet::new())
}
fn walk(root: &Path, cancel: impl Fn() -> bool, ids: &mut HashSet<i64>) -> io::Result<Usage> {
    if !plain(root) || root.components().count() < 4 || !root.is_dir() {
        return Err(io::Error::other("Unverified folder"));
    }
    let mut dirs = vec![root.to_owned()];

    let mut u = Usage::default();
    let mut buf = vec![0u64; 8192];
    while let Some(dir) = dirs.pop() {
        if cancel() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let Ok(f) = fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&dir)
        else {
            u.skipped += 1;
            continue;
        };
        use std::os::windows::fs::MetadataExt;
        if f.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            u.skipped += 1;
            continue;
        }
        ids.insert(disk::info(&f)?.0.1 as i64);
        let folder = disk::folder_category(dir.strip_prefix(root).map_err(io::Error::other)?);
        loop {
            if cancel() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if unsafe {
                GetFileInformationByHandleEx(
                    f.as_raw_handle(),
                    FileIdBothDirectoryInfo,
                    buf.as_mut_ptr().cast(),
                    65536,
                )
            } == 0
            {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(18) {
                    break;
                }
                return Err(e);
            }
            let mut offset = 0usize;
            loop {
                if offset + size_of::<FILE_ID_BOTH_DIR_INFO>() > 65536 || !offset.is_multiple_of(8)
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let r = unsafe { &*buf.as_ptr().add(offset / 8).cast::<FILE_ID_BOTH_DIR_INFO>() };
                let n = r.FileNameLength as usize;
                if offset + std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName) + n > 65536
                    || !n.is_multiple_of(2)
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let s = unsafe {
                    std::slice::from_raw_parts(std::ptr::addr_of!(r.FileName).cast::<u16>(), n / 2)
                };
                if s != [46] && s != [46, 46] {
                    if r.FileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE)
                        != 0
                    {
                        u.skipped += 1
                    } else {
                        let name = std::ffi::OsString::from_wide(s);
                        if r.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                            dirs.push(dir.join(name))
                        } else {
                            if r.FileId == 0 || r.AllocationSize < 0 || r.EndOfFile < 0 {
                                return Err(io::ErrorKind::Unsupported.into());
                            }
                            if ids.insert(r.FileId) {
                                let cat = folder.unwrap_or_else(|| {
                                    disk::extension_category(
                                        Path::new(&name).extension().unwrap_or_default(),
                                    )
                                });
                                u.logical += r.EndOfFile as u64;
                                u.allocated += r.AllocationSize as u64;
                                u.categories[cat] += r.AllocationSize as u64;
                                u.files += 1
                            }
                        }
                    }
                }
                if r.NextEntryOffset == 0 {
                    break;
                }
                offset += r.NextEntryOffset as usize
            }
        }
    }
    Ok(u)
}
pub fn quick(root: &Path, cancel: impl Fn() -> bool) -> io::Result<Usage> {
    if !local(root) || root.components().count() < 4 {
        return Err(io::Error::other("Unavailable or broad folder"));
    }
    let mut system = [0u16; 32];
    let drive = [root.as_os_str().as_encoded_bytes()[0] as u16, 58, 92, 0];
    if unsafe {
        GetVolumeInformationW(
            drive.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            system.as_mut_ptr(),
            32,
        )
    } != 0
        && system.starts_with(&[78, 84, 70, 83, 0])
    {
        match scan(root, &cancel) {
            Ok(u) => return Ok(u),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            _ => (),
        }
    }
    disk::measure(root, cancel)
}
/// A read-only capability check. Never create or resize a journal.
use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::*};
fn checkpoint(root: &Path) -> io::Result<(fs::File, USN_JOURNAL_DATA_V0)> {
    use windows_sys::Win32::System::{
        IO::DeviceIoControl,
        Ioctl::{FSCTL_QUERY_USN_JOURNAL, USN_JOURNAL_DATA_V0},
    };
    if !local(root) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let volume = format!(r"{}:\", root.as_os_str().as_encoded_bytes()[0] as char);
    use std::os::windows::io::FromRawHandle;
    let raw = unsafe {
        CreateFileW(
            wide(&volume).as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if raw == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let f = unsafe { fs::File::from_raw_handle(raw) };
    let mut buf = [0u64; 64];
    let mut n = 0;
    if unsafe {
        DeviceIoControl(
            f.as_raw_handle(),
            FSCTL_QUERY_USN_JOURNAL,
            std::ptr::null(),
            0,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut n,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if n < size_of::<USN_JOURNAL_DATA_V0>() as u32 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let j = unsafe { &*buf.as_ptr().cast::<USN_JOURNAL_DATA_V0>() };
    Ok((f, *j))
}
pub fn journal(root: &Path) -> io::Result<String> {
    let (_, j) = checkpoint(root)?;
    Ok(format!(
        "Journal {}   First {}   Next {}",
        j.UsnJournalID, j.FirstUsn, j.NextUsn
    ))
}

fn unchanged(
    f: &fs::File,
    start: i64,
    end: &USN_JOURNAL_DATA_V0,
    ids: &HashSet<i64>,
) -> io::Result<bool> {
    let mut req = READ_USN_JOURNAL_DATA_V1 {
        StartUsn: start,
        ReasonMask: u32::MAX,
        UsnJournalID: end.UsnJournalID,
        MinMajorVersion: 2,
        MaxMajorVersion: 2,
        ..Default::default()
    };
    let mut buf = vec![0u64; 8192];
    for _ in 0..64 {
        if req.StartUsn == end.NextUsn {
            return Ok(true);
        }
        let mut n = 0;
        if unsafe {
            DeviceIoControl(
                f.as_raw_handle(),
                FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                (&req as *const READ_USN_JOURNAL_DATA_V1).cast(),
                size_of_val(&req) as u32,
                buf.as_mut_ptr().cast(),
                65536,
                &mut n,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if !(8..=65536).contains(&n) || buf[0] as i64 <= req.StartUsn {
            return Ok(false);
        }
        let mut off = 8;
        while off < n {
            if n - off < 60 {
                return Ok(false);
            }
            let b = &buf[off as usize / 8..];
            let len = b[0] as u32;
            if len < 60
                || !len.is_multiple_of(8)
                || len > n - off
                || (b[0] >> 32) as u16 != 2
                || ids.contains(&(b[1] as i64))
                || ids.contains(&(b[2] as i64))
            {
                return Ok(false);
            }
            off += len;
        }
        req.StartUsn = buf[0] as i64;
        if req.StartUsn >= end.NextUsn {
            return Ok(true);
        }
    }
    Ok(false)
}
struct Entry {
    journal: u64,
    next: i64,
    ids: HashSet<i64>,
    usage: Usage,
}
#[derive(Default)]
pub struct Index {
    entries: std::collections::HashMap<PathBuf, Entry>,
    pub hits: usize,
}
impl Index {
    pub fn measure(&mut self, root: &Path, cancel: impl Fn() -> bool) -> io::Result<Usage> {
        if !plain(root) || root.components().count() < 4 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let Ok((file, j)) = checkpoint(root) else {
            return quick(root, cancel);
        };
        if cancel() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if let Some(e) = self.entries.get_mut(root)
            && e.journal == j.UsnJournalID
            && e.next >= j.FirstUsn.max(j.LowestValidUsn)
            && e.next <= j.NextUsn
            && unchanged(&file, e.next, &j, &e.ids).unwrap_or(false)
        {
            self.hits += 1;
            e.next = j.NextUsn;
            return Ok(e.usage.clone());
        }
        let mut ids = HashSet::new();
        let usage = match walk(root, &cancel, &mut ids) {
            Ok(u) => u,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            Err(_) => return disk::measure(root, cancel),
        };
        if usage.skipped == 0 && ids.len() < 100000 {
            if self.entries.values().map(|e| e.ids.len()).sum::<usize>() + ids.len() > 200000 {
                self.entries.clear()
            }
            self.entries.insert(
                root.into(),
                Entry {
                    journal: j.UsnJournalID,
                    next: j.NextUsn,
                    ids,
                    usage: usage.clone(),
                },
            );
        }
        Ok(usage)
    }
}
#[test]
fn live_changes() -> io::Result<()> {
    let d = tempfile::tempdir()?;
    let p = d.path().join("bin");
    fs::create_dir(&p)?;
    let file = p.join("tool");
    fs::write(&file, [0; 8000])?;
    let mut index = Index::default();
    let t = Instant::now();
    assert_eq!(index.measure(&p, || false)?.logical, 8000);
    let first = t.elapsed();
    fs::write(d.path().join("other"), "change")?;
    let t = Instant::now();
    assert_eq!(index.measure(&p, || false)?.logical, 8000);
    println!(
        "USN first {first:?} repeat {:?} hits {}",
        t.elapsed(),
        index.hits
    );
    assert_eq!(index.hits, 1);
    fs::write(file, [0; 15000])?;
    assert_eq!(index.measure(&p, || false)?.logical, 15000);
    assert_eq!(index.hits, 1);
    let nested = p.join("sub");
    fs::create_dir(&nested)?;
    fs::write(nested.join("aux"), "added")?;
    assert_eq!(index.measure(&p, || false)?.logical, 15005);
    fs::rename(nested, d.path().join("moved"))?;
    assert_eq!(index.measure(&p, || false)?.logical, 15000);
    index.entries.get_mut(&p).unwrap().journal ^= 1;
    assert_eq!(index.measure(&p, || false)?.logical, 15000);
    assert_eq!(index.hits, 1);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parity() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let p = root.path().join("資料");
        fs::create_dir(&p)?;
        for i in 0..550 {
            fs::write(p.join(format!("{i}.bin")), [1u8; 5000])?
        }
        fs::hard_link(p.join("0.bin"), p.join("link"))?;
        let t = Instant::now();
        let mut index = Index::default();
        let a = index.measure(root.path(), || false)?;
        let fast = t.elapsed();
        let repeat = Instant::now();
        assert_eq!(index.measure(root.path(), || false)?.allocated, a.allocated);
        println!(
            "550-file repeat {:?} journal hits {}",
            repeat.elapsed(),
            index.hits
        );
        let t = Instant::now();
        let b = disk::measure(root.path(), || false)?;
        println!("NTFS batch {fast:?}, handles {:?}", t.elapsed());
        assert_eq!(
            (a.logical, a.allocated, a.files),
            (b.logical, b.allocated, b.files)
        );
        assert_eq!(a.files, 550);
        assert!(scan(root.path(), || true).is_err());
        Ok(())
    }
}
