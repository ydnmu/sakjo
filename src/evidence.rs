use super::*;
/// Read-only evidence. A reference to a directory is never a removal grant.
pub fn pending_reboot(a: &App) -> bool {
    if !local(a.path()) {
        return false;
    }
    let prefix = format!("{}\\", a.dir.trim_end_matches('\\').to_lowercase());
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager")
        .and_then(|k| k.get_raw_value("PendingFileRenameOperations"))
        .is_ok_and(|raw| {
            let chars = raw
                .bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<_>>();
            String::from_utf16_lossy(&chars)
                .to_lowercase()
                .contains(&prefix)
        })
}
pub fn references(a: &App) -> Vec<String> {
    let mut out = vec![];
    if !local(a.path()) {
        return out;
    }
    let root = format!("{}\\", a.dir.trim_end_matches('\\').to_lowercase());
    let refers = |s: &str| expand(s).to_lowercase().contains(&root);
    for (h, label) in [(HKEY_CURRENT_USER, "User"), (HKEY_LOCAL_MACHINE, "Machine")] {
        for flag in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
            for suffix in ["Run", "RunOnce"] {
                if let Ok(k) = RegKey::predef(h).open_subkey_with_flags(
                    format!(r"Software\Microsoft\Windows\CurrentVersion\{suffix}"),
                    KEY_READ | flag,
                ) {
                    for (name, _) in k.enum_values().flatten() {
                        if k.get_value::<String, _>(&name).is_ok_and(|v| refers(&v)) {
                            out.push(format!("{label} {suffix} • {name}"))
                        }
                    }
                }
            }
        }
    }
    if let Ok(k) =
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Services")
    {
        for name in k.enum_keys().flatten() {
            if let Ok(s) = k.open_subkey(&name)
                && s.get_value::<String, _>("ImagePath")
                    .is_ok_and(|v| refers(&v))
            {
                out.push(format!("Service or driver • {name}"))
            }
        }
    }
    if pending_reboot(a) {
        out.push("Pending reboot file operation".into())
    }
    shell_refs(&root, &mut out);
    if tasks(&root, &mut out).is_err() {
        out.push("Task visibility incomplete".into())
    }
    out.sort();
    out.dedup();
    out
}
pub fn historical(apps: &[App]) -> Vec<App> {
    let mut v = vec![];
    let mut seen = HashSet::new();
    for old in [read("missing.json"), read("before.json")]
        .into_iter()
        .flatten()
    {
        for mut a in old {
            if !seen.insert(a.id.clone()) || apps.iter().any(|b| b.id == a.id) {
                continue;
            }
            for (p, reason) in disk::remnants(&a, true) {
                let candidate = PathBuf::from(p.to_string_lossy().to_lowercase());
                if apps.iter().any(|b| {
                    !b.dir.is_empty() && {
                        let live = PathBuf::from(b.dir.to_lowercase());
                        candidate.starts_with(&live) || live.starts_with(&candidate)
                    }
                }) {
                    continue;
                }
                let path = p.display().to_string();
                a.kind = "Historical".into();
                a.protected = true;
                a.issue = format!("Previously installed • {reason}");
                a.command.clear();
                a.quiet.clear();
                a.icon.clear();
                let mut item = a.clone();
                item.id = format!("Previous {} | {path}", a.id);
                item.dir = path;
                item.index();
                v.push(item)
            }
        }
    }
    v
}
pub fn orphan_scan(apps: &[App]) -> Vec<App> {
    let mut v = vec![];
    for base in [
        r"%LOCALAPPDATA%",
        r"%LOCALAPPDATA%\Programs",
        r"%ProgramFiles%",
        r"%ProgramFiles(x86)%",
        r"%PROGRAMDATA%",
        r"%APPDATA%",
    ] {
        let base = PathBuf::from(expand(base));
        if !disk::plain(&base) {
            continue;
        }
        for e in fs::read_dir(base).into_iter().flatten().flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let p = e.path();
            if !disk::plain(&p) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let prefix = format!("{}\\", p.display()).to_lowercase();
            if apps.iter().any(|a| {
                a.name.eq_ignore_ascii_case(&name)
                    || format!("{}\\", a.dir.to_lowercase()).starts_with(&prefix)
                    || a.command.to_lowercase().contains(&prefix)
                    || a.icon.to_lowercase().contains(&prefix)
            }) {
                continue;
            }
            let evidence = if p.join("packages").join("RELEASES").is_file()
                && !p.join("Update.exe").exists()
            {
                "Update manifest without updater"
            } else if p.join("unins000.dat").is_file() && !p.join("unins000.exe").exists() {
                "Installer data without uninstaller"
            } else if p.join("GPUCache").is_dir() && p.join("Cache").is_dir() {
                "Cache pair • owner unknown"
            } else {
                continue;
            };
            let mut a = App {
                name,
                id: format!("Candidate {}", p.display()),
                dir: p.display().to_string(),
                kind: "Candidate".into(),
                issue: evidence.into(),
                protected: true,
                ..Default::default()
            };
            a.index();
            v.push(a)
        }
    }
    v
}
fn pair(line: &str) -> Option<(&str, &str)> {
    let mut i = line.trim().split('"');
    i.next()?;
    let key = i.next()?;
    i.next()?;
    Some((key, i.next()?))
}
pub fn steam(apps: &[App]) -> Vec<App> {
    let mut out = vec![];
    let Ok(path) = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Valve\Steam")
        .and_then(|k| k.get_value::<String, _>("SteamPath"))
    else {
        return out;
    };
    let mut libs = vec![PathBuf::from(path.replace('/', r"\"))];
    if !local(&libs[0]) {
        return out;
    }
    if let Ok(text) = fs::read_to_string(libs[0].join(r"steamapps\libraryfolders.vdf")) {
        for line in text.lines() {
            if let Some(("path", s)) = pair(line) {
                libs.push(s.replace(r"\\", r"\").into())
            }
        }
    }
    for lib in libs {
        let base = lib.join("steamapps");
        if !disk::plain(&base) {
            continue;
        }
        for e in fs::read_dir(&base).into_iter().flatten().flatten() {
            if !e.file_name().to_string_lossy().starts_with("appmanifest_")
                || !e.metadata().is_ok_and(|m| m.len() < 2_000_000)
            {
                continue;
            }
            let Ok(s) = fs::read_to_string(e.path()) else {
                continue;
            };
            let fields: std::collections::HashMap<_, _> = s.lines().filter_map(pair).collect();
            let (Some(id), Some(name), Some(dir)) = (
                fields.get("appid"),
                fields.get("name"),
                fields.get("installdir"),
            ) else {
                continue;
            };
            if dir.contains(['\\', '/', ':'])
                || dir.starts_with('.')
                || !id.bytes().all(|x| x.is_ascii_digit())
            {
                continue;
            }
            let root = base.join("common").join(dir);
            if apps.iter().chain(out.iter()).any(|a: &App| {
                a.dir
                    .trim_end_matches('\\')
                    .eq_ignore_ascii_case(&root.to_string_lossy())
            }) {
                continue;
            }
            let mut a = App {
                id: format!("Steam {id} {}", root.display()),
                name: name.to_string(),
                kind: "Steam library".into(),
                dir: root.display().to_string(),
                version: fields.get("buildid").unwrap_or(&"").to_string(),
                protected: true,
                ..Default::default()
            };
            a.index();
            out.push(a)
        }
    }
    out
}

/// Offline embedded Authenticode evaluation. This does not establish ownership.
pub fn signature(path: &Path) -> String {
    let _inspection = locks::NATIVE_INSPECTION
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    use windows_sys::Win32::Security::WinTrust::*;
    if !disk::plain(path) || !path.is_file() {
        return "No accessible local file".into();
    }
    let path = wide(&path.to_string_lossy());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.as_ptr(),
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    let check = |d: &mut WINTRUST_DATA, action: &mut windows_sys::core::GUID| unsafe {
        WinVerifyTrust(
            windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
            action,
            (d as *mut WINTRUST_DATA).cast(),
        )
    };
    let result = check(&mut data, &mut action);
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    check(&mut data, &mut action);
    match result as u32 {
        0 => "Signature accepted offline (no revocation check)".into(),
        0x800b0100 => "No embedded signature found".into(),
        code => format!("Signature not verified (0x{code:08X})"),
    }
}
pub fn describe(a: &App) -> String {
    let icon = metadata::image(a);
    let mut report = format!(
        "{}\n{}   {}   {}\n{}\n\nLocation\n{}\n\nDisplay file\n{}\n{}\n\nRegistered command\n{}\n\nQuiet command\n{}\n\nEstimated size   {}\n{}",
        a.name,
        a.publisher,
        a.kind,
        a.version,
        a.id,
        a.dir,
        icon.display(),
        signature(&icon),
        a.command,
        a.quiet,
        disk::size(a.estimate),
        a.issue
    );
    for (p, reason) in disk::remnants(a, true) {
        report.push_str(&format!("\n\n{}   •   preserved\n{}", reason, p.display()));
    }
    if local(&icon)
        && icon.is_file()
        && let Ok(holders) = locks::holders(&icon)
        && !holders.is_empty()
    {
        report.push_str(&format!("\n\nUsing display file\n{}", holders.join("\n")));
    }
    let refs = references(a);
    if !refs.is_empty() {
        report.push_str(&format!("\n\nAssociated components\n{}", refs.join("\n")))
    }
    report
}
fn tasks(needle: &str, out: &mut Vec<String>) -> windows::core::Result<()> {
    use windows::{
        Win32::System::{Com::*, TaskScheduler::*, Variant::VARIANT},
        core::BSTR,
    };
    init_runtime()?;
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let v = VARIANT::default();
        service.Connect(&v, &v, &v, &v)?;
        let mut folders = vec![service.GetFolder(&BSTR::from("\\"))?];
        while let Some(folder) = folders.pop() {
            if let Ok(ts) = folder.GetTasks(1) {
                for i in 1..=ts.Count()? {
                    if let Ok(task) = ts.get_Item(&VARIANT::from(i))
                        && let Ok(xml) = task.Xml()
                        && xml.to_string().to_lowercase().contains(needle)
                    {
                        out.push(format!("Task • {}", task.Path()?))
                    }
                }
            }
            if let Ok(sub) = folder.GetFolders(0) {
                for i in 1..=sub.Count()? {
                    if let Ok(child) = sub.get_Item(&VARIANT::from(i)) {
                        folders.push(child)
                    }
                }
            }
        }
    }
    Ok(())
}
fn shell_refs(needle: &str, out: &mut Vec<String>) {
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let scope = if hive == HKEY_CURRENT_USER {
            "User"
        } else {
            "Machine"
        };
        for root in [
            r"Software\Classes\*\shell",
            r"Software\Classes\Directory\shell",
            r"Software\Classes\Directory\Background\shell",
            r"Software\Microsoft\Windows\CurrentVersion\App Paths",
        ] {
            if let Ok(k) = RegKey::predef(hive).open_subkey(root) {
                for sub in k.enum_keys().flatten() {
                    let key = if root.ends_with("shell") {
                        format!(r"{sub}\command")
                    } else {
                        sub.clone()
                    };
                    if let Ok(s) = k
                        .open_subkey(&key)
                        .and_then(|k| k.get_value::<String, _>(""))
                        && expand(&s).to_lowercase().contains(needle)
                    {
                        out.push(format!(r"{scope} Shell • {root}\{sub}"))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manifests() {
        assert_eq!(
            pair("\t\"name\"\t\"Game Edition\""),
            Some(("name", "Game Edition"))
        );
        assert!(pair("{").is_none())
    }
    #[test]
    fn trust() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("blank.exe");
        fs::write(&p, b"not a PE").unwrap();
        assert!(!signature(&p).starts_with("Signature accepted"))
    }
}
