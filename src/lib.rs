use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    time::Instant,
};
use windows::{Management::Deployment::PackageManager, core::HSTRING};
use winreg::{RegKey, enums::*};
pub mod bindings;
pub mod broker;
pub mod detect;
pub mod disk;
pub mod engine;
pub mod evidence;
pub mod history;
pub mod installers;
pub mod locks;
pub mod metadata;
pub mod ownership;
pub mod reg;
pub mod registration;
pub mod removal;
pub mod scope;
pub mod system;
pub mod trace;
pub mod vault;
#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub date: String,
    pub dir: String,
    pub icon: String,
    pub command: String,
    pub quiet: String,
    pub kind: String,
    pub estimate: u64,
    pub protected: bool,
    pub issue: String,
    #[serde(skip)]
    pub search: String,
}
impl App {
    pub fn index(&mut self) {
        self.search = format!(
            "{} {} {} {} {} {}",
            self.name, self.publisher, self.kind, self.version, self.id, self.dir
        )
        .to_lowercase()
    }
    pub fn path(&self) -> &Path {
        Path::new(&self.dir)
    }
    pub fn assess(&mut self) {
        self.issue = String::new();
        if self.kind == "EXE" || self.kind == "Steam" {
            if self.command.is_empty() {
                self.issue = "Missing uninstall command".into()
            } else if let Ok((p, _)) = removal::parse(&self.command) {
                if let Err(e) = fs::metadata(p) {
                    self.issue = if e.kind() == std::io::ErrorKind::NotFound {
                        "Missing uninstaller"
                    } else {
                        "Uninstaller inaccessible"
                    }
                    .into()
                }
            } else {
                self.issue = "Unsupported uninstall command".into()
            }
        }
        if self.issue.is_empty()
            && local(self.path())
            && matches!(self.path().try_exists(), Ok(false))
        {
            self.issue = "Missing installation directory".into()
        }
    }
}
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn local(p: &Path) -> bool {
    let s = p.as_os_str().as_encoded_bytes();
    s.len() > 3
        && s[0].is_ascii_alphabetic()
        && &s[1..3] == b":\\"
        && !s[3..].contains(&b':')
        && !s.contains(&0)
        && unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(
                [s[0] as u16, 58, 92, 0].as_ptr(),
            ) == 3
        }
}
pub fn expand(s: &str) -> String {
    let mut b = vec![0; 32768];
    let n = unsafe {
        windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW(
            wide(s).as_ptr(),
            b.as_mut_ptr(),
            32768,
        )
    };
    if n > 0 && n <= 32768 {
        String::from_utf16_lossy(&b[..n as usize - 1])
    } else {
        s.to_owned()
    }
}
pub fn desktop() -> Vec<App> {
    let mut out = vec![];
    for (h, scope) in [(HKEY_CURRENT_USER, "User"), (HKEY_LOCAL_MACHINE, "Machine")] {
        for (flag, bits) in [(KEY_WOW64_64KEY, "64"), (KEY_WOW64_32KEY, "32")] {
            let Ok(base) = RegKey::predef(h).open_subkey_with_flags(
                r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
                KEY_READ | flag,
            ) else {
                continue;
            };
            out.extend(registrations(&base, scope, bits, flag));
        }
    }
    dedup(out)
}
fn registrations(base: &RegKey, scope: &str, bits: &str, flag: u32) -> Vec<App> {
    let mut out = vec![];
    for key in base.enum_keys().flatten() {
        let Ok(k) = base.open_subkey_with_flags(&key, KEY_READ | flag) else {
            continue;
        };
        let get = |s: &str| {
            k.get_value::<String, _>(s)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let num = |s: &str| k.get_value::<u32, _>(s).unwrap_or_default();
        let name = get("DisplayName");
        if name.is_empty() {
            continue;
        }
        let command = get("UninstallString");
        let kind = if num("WindowsInstaller") == 1 || command.to_lowercase().starts_with("msiexec")
        {
            "MSI"
        } else if key.starts_with("Steam App ") {
            "Steam"
        } else {
            "EXE"
        };
        let mut a = App {
            id: format!("{scope} {bits}\\{key}"),
            name,
            publisher: get("Publisher"),
            version: get("DisplayVersion"),
            date: metadata::date(&get("InstallDate")),
            dir: expand(get("InstallLocation").trim_matches('"')),
            icon: expand(&get("DisplayIcon")),
            command,
            quiet: get("QuietUninstallString"),
            kind: kind.into(),
            estimate: num("EstimatedSize") as u64 * 1024,
            protected: num("SystemComponent") != 0
                || num("NoRemove") != 0
                || !get("ParentKeyName").is_empty(),
            ..Default::default()
        };
        metadata::repair_location(&mut a);
        a.index();
        out.push(a)
    }
    out
}
pub fn dedup(apps: Vec<App>) -> Vec<App> {
    let mut seen = HashSet::new();
    apps.into_iter()
        .filter(|a| {
            let mut x = a.clone();
            if a.kind == "MSI"
                && let Some((scope, k)) = a.id.split_once('\\')
                && removal::guid(k)
            {
                x.id = format!(
                    "{} {}",
                    scope.split_whitespace().next().unwrap_or_default(),
                    k.to_uppercase()
                )
            } else if let Some(k) = a.id.strip_prefix("User 32\\") {
                x.id = format!("User 64\\{k}")
            }
            seen.insert(serde_json::to_string(&x).unwrap())
        })
        .collect()
}
thread_local! {static INITIALIZED:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
pub(crate) fn init_runtime() -> windows::core::Result<()> {
    if !INITIALIZED.get() {
        unsafe {
            windows::Win32::System::WinRT::RoInitialize(
                windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
            )?
        };
        INITIALIZED.set(true)
    }
    Ok(())
}
pub fn packages() -> windows::core::Result<Vec<App>> {
    init_runtime()?;
    let mut v = vec![];
    for p in PackageManager::new()?.FindPackagesByUserSecurityId(&HSTRING::new())? {
        if p.IsResourcePackage().unwrap_or(true) {
            continue;
        }
        let Ok(id) = p.Id() else { continue };
        let Ok(full) = id.FullName() else { continue };
        let mut name = p.DisplayName().unwrap_or_default().to_string();
        if name.is_empty() {
            name = id.Name()?.to_string()
        }
        let raw = id.Name()?.to_string();
        let entry = p.GetAppListEntries().and_then(|items| items.GetAt(0)).ok();
        if metadata::unresolved(&name) || name == raw {
            name = entry
                .as_ref()
                .and_then(|e| e.DisplayInfo().ok()?.DisplayName().ok())
                .map(|s| s.to_string())
                .filter(|s| !metadata::unresolved(s))
                .unwrap_or_else(|| metadata::friendly(&raw));
        }
        let icon = entry
            .and_then(|e| e.AppUserModelId().ok())
            .map(|s| format!("shell:AppsFolder\\{s}"))
            .unwrap_or_default();
        let icon = if icon.is_empty() {
            p.Logo()
                .and_then(|u| u.Path())
                .map(|s| {
                    s.to_string()
                        .trim_start_matches('/')
                        .replace("%20", " ")
                        .replace('/', r"\")
                })
                .unwrap_or_default()
        } else {
            icon
        };
        let date = p
            .InstalledDate()
            .map(|d| metadata::file_date(d.UniversalTime))
            .unwrap_or_default();
        let dir = p.InstalledPath().unwrap_or_default().to_string();
        let mut a = App {
            id: full.to_string(),
            date,
            icon,
            name,
            dir,
            publisher: p.PublisherDisplayName().unwrap_or_default().to_string(),
            kind: "MSIX".into(),
            version: id
                .Version()
                .map(|v| format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision))
                .unwrap_or_default(),
            protected: p.IsFramework().unwrap_or(true) || p.IsBundle().unwrap_or(true),
            ..Default::default()
        };
        a.index();
        v.push(a)
    }
    Ok(v)
}
pub fn extras(known: &[App]) -> Vec<App> {
    let mut v = vec![];
    v.extend(evidence::steam(known));
    let manifests = PathBuf::from(expand(
        r"%ProgramData%\Epic\EpicGamesLauncher\Data\Manifests",
    ));
    if disk::plain(&manifests) {
        for e in fs::read_dir(manifests).into_iter().flatten().flatten() {
            let path = e.path();
            if !path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("item"))
                || !disk::plain(&path)
                || !e.metadata().is_ok_and(|m| m.len() < 2_000_000)
            {
                continue;
            }
            let Some(m) = fs::read(path)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            else {
                continue;
            };
            let (Some(dir), Some(name), Some(bin)) = (
                m["InstallLocation"].as_str(),
                m["DisplayName"].as_str(),
                m["LaunchExecutable"].as_str(),
            ) else {
                continue;
            };
            let root = Path::new(dir);
            let exe = root.join(bin);
            if !exe.starts_with(root)
                || exe
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                || !disk::plain(&exe)
                || !exe.is_file()
                || known
                    .iter()
                    .chain(&v)
                    .any(|x| x.dir.eq_ignore_ascii_case(dir))
            {
                continue;
            }
            let mut app = App {
                id: format!("Epic {dir}"),
                name: name.into(),
                dir: dir.into(),
                icon: exe.display().to_string(),
                kind: "Epic".into(),
                protected: true,
                ..Default::default()
            };
            app.index();
            v.push(app)
        }
    }
    let mut roots = vec![
        (expand(r"%USERPROFILE%\scoop\apps"), "Scoop"),
        (
            expand(r"%LOCALAPPDATA%\Microsoft\WinGet\Packages"),
            "WinGet",
        ),
        (expand(r"%USERPROFILE%\PortableApps"), "Portable"),
    ];
    if let Ok(r) = fs::read_to_string(data().join("roots.txt")) {
        roots.extend(r.lines().map(|l| (l.to_string(), "Portable")))
    }
    for (root, kind) in roots {
        if !local(Path::new(&root)) {
            continue;
        }
        for e in fs::read_dir(root).into_iter().flatten().flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let bin = if kind == "Scoop" {
                p.join("current")
            } else {
                p.clone()
            };
            let Some(exe) = [bin.clone(), bin.join("bin"), bin.join("x64")]
                .into_iter()
                .filter(|d| kind == "Scoop" || disk::plain(d))
                .flat_map(fs::read_dir)
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|s| s.eq_ignore_ascii_case("exe")))
                .filter(|p| {
                    !p.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase()
                        .starts_with("unins")
                })
                .max_by_key(|path| {
                    path.file_stem()
                        .is_some_and(|s| s.eq_ignore_ascii_case(e.file_name()))
                })
            else {
                continue;
            };
            if known.iter().chain(&v).any(|a| {
                !a.dir.is_empty()
                    && (exe.starts_with(a.path())
                        || bin.as_os_str().eq_ignore_ascii_case(a.path().as_os_str()))
            }) {
                continue;
            }
            let mut a = App {
                id: p.display().to_string(),
                dir: bin.display().to_string(),
                icon: exe.display().to_string(),
                kind: kind.into(),
                name: e.file_name().to_string_lossy().into(),
                protected: true,
                ..Default::default()
            };
            a.index();
            v.push(a)
        }
    }
    v
}
pub fn data() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA")).join("SakjoUninstaller")
}
pub fn operation_guard() -> std::io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::create_dir_all(data())?;
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(data().join("operation.lock"))
}
pub fn save(name: &str, a: &[App]) -> std::io::Result<()> {
    fs::create_dir_all(data())?;
    let tmp = data().join(format!("{}.{}.tmp", name, std::process::id()));
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)?;
    serde_json::to_writer(&mut f, a)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, data().join(name))
}
pub fn read(name: &str) -> std::io::Result<Vec<App>> {
    let mut a: Vec<App> = serde_json::from_slice(&fs::read(data().join(name))?)?;
    for x in &mut a {
        x.index()
    }
    Ok(a)
}
pub fn inventory() -> Result<Vec<App>, String> {
    let mut a = desktop();
    a.extend(packages().map_err(|e| e.to_string())?);
    a.extend(extras(&a));
    for x in &mut a {
        x.assess()
    }
    Ok(a)
}
pub fn bench() -> Result<String, String> {
    let t = Instant::now();
    let mut a = desktop();
    let reg = t.elapsed();
    let n = a.len();
    let t = Instant::now();
    a.extend(packages().map_err(|e| e.to_string())?);
    let pkg = t.elapsed();
    let b = serde_json::to_vec(&a).unwrap();
    let t = Instant::now();
    let mut c: Vec<App> = serde_json::from_slice(&b).unwrap();
    for x in &mut c {
        x.index()
    }
    let decode = t.elapsed();
    let t = Instant::now();
    for i in 0..1000 {
        let q = ["micro", "code", "x86", "abcxyz"][i % 4];
        std::hint::black_box(c.iter().filter(|a| a.search.contains(q)).count());
    }
    Ok(format!(
        "{n} desktop {reg:?}, {} packages {pkg:?}, memory JSON + index {decode:?}, search mean {:?} (1000 queries)",
        a.len() - n,
        t.elapsed() / 1000
    ))
}

pub mod index;
#[cfg(test)]
mod lab;
