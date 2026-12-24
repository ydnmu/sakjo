use super::*;
use std::{
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
};
use windows_sys::Win32::Storage::FileSystem::*;
pub const LABELS: [&str; 10] = [
    "Binaries",
    "Resources",
    "Cache",
    "GPU cache",
    "Logs",
    "Temporary",
    "Old versions",
    "Updates",
    "Personal",
    "Shared links",
];
#[derive(Default, Clone, Debug, Serialize)]
pub struct Usage {
    pub logical: u64,
    pub allocated: u64,
    pub categories: [u64; 10],
    pub skipped: u64,
    pub files: u64,
}
pub fn size(n: u64) -> String {
    let mut x = n as f64;
    let mut i = 0;
    while x >= 1024. && i < 4 {
        x /= 1024.;
        i += 1
    }
    format!("{x:.1} {}", ["B", "KiB", "MiB", "GiB", "TiB"][i])
}
pub fn category(p: &Path) -> usize {
    if let Some(cat) = folder_category(p) {
        return cat;
    }
    extension_category(p.extension().unwrap_or_default())
}
pub(crate) fn folder_category(p: &Path) -> Option<usize> {
    for (i, words) in [
        (
            8,
            &[
                "documents",
                "saves",
                "userdata",
                "user data",
                "profiles",
                "backups",
                "projects",
            ][..],
        ),
        (3, &["gpucache", "shadercache"]),
        (2, &["cache", "caches", "code cache"]),
        (4, &["logs"]),
        (5, &["temp", "tmp"]),
        (6, &["old", "previous"]),
        (7, &["updates", "packages"]),
    ] {
        if p.iter()
            .any(|part| words.iter().any(|w| part.eq_ignore_ascii_case(w)))
        {
            return Some(i);
        }
    }
    None
}
pub(crate) fn extension_category(ext: &std::ffi::OsStr) -> usize {
    if ["exe", "dll", "pyd", "node"]
        .iter()
        .any(|s| ext.eq_ignore_ascii_case(s))
    {
        0
    } else if ext.eq_ignore_ascii_case("log") {
        4
    } else if ext.eq_ignore_ascii_case("tmp") {
        5
    } else {
        1
    }
}
pub type Identity = (u32, u64);
pub fn info(f: &fs::File) -> io::Result<(Identity, FILE_STANDARD_INFO)> {
    unsafe {
        let mut i = BY_HANDLE_FILE_INFORMATION::default();
        let mut s = FILE_STANDARD_INFO::default();
        if GetFileInformationByHandle(f.as_raw_handle(), &mut i) == 0
            || GetFileInformationByHandleEx(
                f.as_raw_handle(),
                FileStandardInfo,
                (&mut s as *mut FILE_STANDARD_INFO).cast(),
                size_of_val(&s) as u32,
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok((
            (
                i.dwVolumeSerialNumber,
                ((i.nFileIndexHigh as u64) << 32) | i.nFileIndexLow as u64,
            ),
            s,
        ))
    }
}
pub fn plain(p: &Path) -> bool {
    local(p)
        && p.ancestors().all(|x| {
            fs::symlink_metadata(x)
                .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
        })
}
pub fn measure(root: &Path, stop: impl Fn() -> bool) -> io::Result<Usage> {
    if !plain(root) || root.components().count() < 3 || !root.is_dir() {
        return Err(io::Error::other("Unavailable, redirected or too broad"));
    }
    let mut u = Usage::default();
    let mut ids = HashSet::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(d) = dirs.pop() {
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let Ok(entries) = fs::read_dir(d) else {
            u.skipped += 1;
            continue;
        };
        for e in entries {
            if stop() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let Ok(e) = e else {
                u.skipped += 1;
                continue;
            };
            let Ok(m) = e.metadata() else {
                u.skipped += 1;
                continue;
            };
            if m.file_attributes() & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE) != 0 {
                u.skipped += 1;
                continue;
            }
            if m.is_dir() {
                dirs.push(e.path());
                continue;
            }
            let Ok((id, s)) = fs::OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(e.path())
                .and_then(|f| info(&f))
            else {
                u.skipped += 1;
                continue;
            };
            if s.NumberOfLinks > 1 && !ids.insert(id) {
                continue;
            }
            let i = if s.NumberOfLinks > 1 {
                9
            } else {
                category(e.path().strip_prefix(root).unwrap())
            };
            u.files += 1;
            u.logical += s.EndOfFile as u64;
            u.allocated += s.AllocationSize as u64;
            u.categories[i] += s.AllocationSize as u64;
        }
    }
    Ok(u)
}
pub fn overlap(a: &App, all: &[App]) -> bool {
    let p = PathBuf::from(a.dir.to_lowercase());
    all.iter().any(|b| {
        b.id != a.id && !b.dir.is_empty() && {
            let q = PathBuf::from(b.dir.to_lowercase());
            p.starts_with(&q) || q.starts_with(&p)
        }
    })
}
pub fn remnants(a: &App, deep: bool) -> Vec<(PathBuf, String)> {
    let mut v = vec![];
    if local(a.path()) && a.path().is_dir() {
        v.push((a.path().to_owned(), "Registered installation path".into()))
    }
    if a.name.len() < 3 || a.name.contains(['\\', '/', ':']) || a.name == ".." {
        return v;
    }
    for base in [
        r"%LOCALAPPDATA%",
        r"%APPDATA%",
        r"%PROGRAMDATA%",
        r"%USERPROFILE%\AppData\LocalLow",
        r"%TEMP%",
        r"%USERPROFILE%\Documents",
        r"%ProgramFiles%",
        r"%ProgramFiles(x86)%",
    ] {
        let dir = PathBuf::from(expand(base));
        if !local(&dir) {
            continue;
        }
        let p = dir.join(&a.name);
        if plain(&p) && p.is_dir() {
            v.push((p, "Name match only • preserve".into()))
        }
        if deep
            && !a.publisher.is_empty()
            && !a.publisher.contains(['\\', '/', ':'])
            && !matches!(a.publisher.as_str(), "." | "..")
        {
            let p = dir.join(&a.publisher).join(&a.name);
            if plain(&p) && p.is_dir() {
                v.push((p, "Publisher + product names • preserve".into()))
            }
        }
        let simplified = metadata::display(a);
        if simplified != a.name && simplified.len() >= 3 && simplified != ".." {
            let p = dir.join(simplified);
            if plain(&p) && p.is_dir() {
                v.push((p, "Version-free name match only • preserve".into()))
            }
        }
    }
    v
}
