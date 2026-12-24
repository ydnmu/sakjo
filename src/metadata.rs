use super::*;
use windows_sys::Win32::{
    Foundation::*,
    System::{Com::*, Time::*},
    UI::{Shell::*, WindowsAndMessaging::HICON},
};
pub fn date(s: &str) -> String {
    let t = s.trim().replace('-', "");
    if t.len() != 8 || !t.bytes().all(|x| x.is_ascii_digit()) {
        return String::new();
    }
    let d = SYSTEMTIME {
        wYear: t[..4].parse().unwrap_or_default(),
        wMonth: t[4..6].parse().unwrap_or_default(),
        wDay: t[6..].parse().unwrap_or_default(),
        ..Default::default()
    };
    if unsafe { SystemTimeToFileTime(&d, &mut FILETIME::default()) } == 0 {
        return String::new();
    }
    format!("{}-{}-{}", &t[..4], &t[4..6], &t[6..])
}
pub fn file_date(time: i64) -> String {
    let f = FILETIME {
        dwLowDateTime: time as u32,
        dwHighDateTime: (time >> 32) as u32,
    };
    let mut d = SYSTEMTIME::default();
    if time <= 0 || unsafe { FileTimeToSystemTime(&f, &mut d) } == 0 {
        return String::new();
    }
    format!("{:04}-{:02}-{:02}", d.wYear, d.wMonth, d.wDay)
}
/// Recorded operations, newest first, with local time. A start is left out once its result follows.
pub fn journal(log: &str) -> Vec<String> {
    let lines: Vec<_> = log.lines().collect();
    let mut v: Vec<_> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let (time, text) = l.split_once("  ").unwrap_or(("", l));
            (i + 1 == lines.len() || !text.starts_with("Starting "))
                .then(|| format!("{}   {text}", local_time(time.parse().unwrap_or(0))))
        })
        .collect();
    v.reverse();
    v
}
fn local_time(seconds: i64) -> String {
    let t = (seconds + 11_644_473_600) * 10_000_000;
    let f = FILETIME {
        dwLowDateTime: t as u32,
        dwHighDateTime: (t >> 32) as u32,
    };
    let (mut utc, mut d) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    if seconds <= 0
        || unsafe {
            FileTimeToSystemTime(&f, &mut utc) == 0
                || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut d) == 0
        }
    {
        return "—".into();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        d.wYear, d.wMonth, d.wDay, d.wHour, d.wMinute
    )
}
#[test]
fn journal_lines() {
    let v = journal(
        "1766570400  Starting A | x\n1766570460  A | Product removed\n1766570500  Starting B | y\n",
    );
    assert_eq!(v.len(), 2, "{v:?}");
    assert!(v[0].starts_with("2025-12-24 ") && v[0].ends_with("Starting B | y"));
    assert!(v[1].ends_with("   A | Product removed"));
}
pub fn unresolved(s: &str) -> bool {
    s.is_empty()
        || s.starts_with("ms-resource:")
        || removal::guid(&format!("{{{}}}", s.trim_matches(['{', '}'])))
}
pub fn friendly(s: &str) -> String {
    let bare = s.rsplit('.').next().unwrap_or(s);
    let mut out = String::new();
    let mut last = false;
    for ch in bare.chars() {
        if last && ch.is_uppercase() {
            out.push(' ')
        }
        out.push(ch);
        last = ch.is_lowercase()
    }
    out
}
pub fn label(a: &App) -> std::borrow::Cow<'_, str> {
    for arch in [" (x64)", " (x86)", " (ARM64)", " (64-bit)", " (32-bit)"] {
        if let Some(name) = a.name.strip_suffix(arch) {
            let base = without_version(name, a.version.trim());
            if base != name {
                return format!("{base}{arch}").into();
            }
        }
    }
    display(a).into()
}
pub fn display(a: &App) -> &str {
    without_version(&a.name, a.version.trim())
}
fn without_version<'a>(name: &'a str, v: &str) -> &'a str {
    if v.contains('.')
        && v.split('.')
            .all(|x| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit()))
    {
        for suffix in [
            format!(" version {v}"),
            format!(" Version {v}"),
            format!(" {v}"),
            format!(" v{v}"),
            format!(" ({v})"),
        ] {
            if let Some(base) = name.strip_suffix(&suffix)
                && base.chars().any(char::is_alphabetic)
            {
                return base.trim_end();
            }
        }
    }
    name
}
#[test]
fn suffix() {
    let mut a = App {
        name: "Tool v2.1".into(),
        version: "2.1".into(),
        ..Default::default()
    };
    assert_eq!(display(&a), "Tool");
    a.name.push_str(" x64");
    assert_eq!(display(&a), "Tool v2.1 x64");
    a.name = "Tool 2.1 (x64)".into();
    assert_eq!(label(&a), "Tool (x64)");
    a.name = "Tool version 2.1".into();
    assert_eq!(display(&a), "Tool");
}
pub fn image(a: &App) -> PathBuf {
    let p = vault::icon(a);
    if local(&p) && p.is_file() {
        return p;
    }
    if !disk::plain(a.path()) || a.path().components().count() < 4 {
        return PathBuf::new();
    }
    let name = a.name.to_lowercase();
    [
        a.path().to_owned(),
        a.path().join("bin"),
        a.path().join("current"),
    ]
    .into_iter()
    .filter(|d| disk::plain(d))
    .flat_map(fs::read_dir)
    .flatten()
    .flatten()
    .map(|e| e.path())
    .filter(|p| p.extension().is_some_and(|s| s.eq_ignore_ascii_case("exe")))
    .filter(|p| {
        let s = p
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        s.len() > 2
            && !s.starts_with("unins")
            && (name.starts_with(&s)
                || s.starts_with(name.split_whitespace().next().unwrap_or("_"))
                || s == name.split_whitespace().next().unwrap_or(""))
    })
    .max_by_key(|p| p.as_os_str().len())
    .unwrap_or_default()
}
pub fn icon_index(a: &App) -> i32 {
    a.icon
        .rsplit_once(',')
        .and_then(|(_, i)| i.trim().parse().ok())
        .unwrap_or(0)
}
pub fn package_icon(a: &App) -> HICON {
    if a.kind != "MSIX"
        || !a.icon.starts_with("shell:AppsFolder\\")
        || a.icon[17..].contains(['\\', '/', ':'])
    {
        return std::ptr::null_mut();
    }
    unsafe {
        let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut id = std::ptr::null_mut();
        let mut info = SHFILEINFOW::default();
        if SHParseDisplayName(
            wide(&a.icon).as_ptr(),
            std::ptr::null_mut(),
            &mut id,
            0,
            std::ptr::null_mut(),
        ) >= 0
            && !id.is_null()
        {
            SHGetFileInfoW(
                id.cast(),
                0,
                &mut info,
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_PIDL | SHGFI_ICON | SHGFI_LARGEICON,
            );
            CoTaskMemFree(id.cast());
        }
        if hr >= 0 {
            CoUninitialize()
        }
        info.hIcon
    }
}
pub fn png_icon(a: &App) -> HICON {
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let p = Path::new(&a.icon);
    let mut result = std::ptr::null_mut();
    if a.kind != "MSIX"
        || !p.starts_with(a.path())
        || !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))
        || !disk::plain(p)
        || !p.metadata().is_ok_and(|m| m.len() < 4_000_000)
    {
        return result;
    }
    unsafe {
        let mut token = 0;
        let cfg = GdiplusStartupInput {
            GdiplusVersion: 1,
            SuppressExternalCodecs: 1,
            ..Default::default()
        };
        if GdiplusStartup(&mut token, &cfg, std::ptr::null_mut()) == 0 {
            let mut image = std::ptr::null_mut();
            if GdipCreateBitmapFromFile(wide(&a.icon).as_ptr(), &mut image) == 0 {
                GdipCreateHICONFromBitmap(image, &mut result);
                GdipDisposeImage(image.cast());
            }
            GdiplusShutdown(token)
        }
    }
    result
}
/// Fill a missing user install location only from an exact product directory and icon pair.
pub fn repair_location(a: &mut App) {
    if a.id.starts_with("User ")
        && !a.publisher.is_empty()
        && let Some(dir) = inferred(a)
        && dir.parent() == Some(Path::new(&expand(r"%LOCALAPPDATA%\Programs")))
        && dir
            .file_name()
            .is_some_and(|x| x.eq_ignore_ascii_case(display(a)))
    {
        a.dir = dir.display().to_string()
    }
}
pub fn inferred(a: &App) -> Option<PathBuf> {
    if !a.dir.is_empty() || a.kind != "EXE" {
        return None;
    }
    let icon = vault::icon(a);
    let dir = icon.parent()?;
    if !disk::plain(&icon)
        || !icon.is_file()
        || dir.components().count() < 4
        || !icon.extension()?.eq_ignore_ascii_case("exe")
    {
        return None;
    }
    let leaf = dir.file_name()?.to_string_lossy().to_lowercase();
    let exe = icon.file_stem()?.to_string_lossy().to_lowercase();
    if leaf.len() < 3 || leaf != exe || !a.name.to_lowercase().starts_with(&leaf) {
        return None;
    }
    Some(dir.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dates() {
        assert_eq!(date("20240229"), "2024-02-29");
        assert_eq!(date("20250229"), "");
        assert_eq!(date("αβ"), "");
    }
    #[test]
    fn labels() {
        assert!(unresolved("1527c705-839a-4832-9118-54d4Bd6a0c89"));
        assert_eq!(friendly("Microsoft.Windows.FilePicker"), "File Picker")
    }
}
