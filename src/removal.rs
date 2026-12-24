use super::*;
use std::{io, ptr::null_mut, thread, time::Duration};
use windows_sys::Win32::{
    Foundation::*,
    System::{JobObjects::*, Threading::*},
};
pub fn parse(s: &str) -> Result<(PathBuf, String), String> {
    let s = s.trim();
    if s.chars().any(char::is_control) {
        return Err("Invalid command".into());
    }
    let (p, args) = if let Some(rest) = s.strip_prefix('"') {
        let (p, args) = rest.split_once('"').ok_or("Bad quoting")?;
        if !args.is_empty() && !args.starts_with(' ') {
            return Err("Invalid command".into());
        }
        (p, args)
    } else {
        unquoted(s)
    };
    let p = PathBuf::from(p);
    if !local(&p)
        || !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe"))
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Requires a local absolute EXE with quoted spaces".into());
    }
    Ok((p, args.trim().into()))
}
/// Many registrations omit the quotes. Accept a spaced path only when the program exists,
/// or when the whole text is one program path.
fn unquoted(s: &str) -> (&str, &str) {
    let l = s.to_ascii_lowercase();
    let cuts = l.match_indices(".exe").map(|(i, _)| i + 4);
    for i in cuts {
        if i == s.len() && l.matches(".exe").count() == 1 {
            return (s, "");
        }
        if s[i..].starts_with(' ') && Path::new(&s[..i]).is_file() {
            return (&s[..i], &s[i..]);
        }
    }
    s.split_once(' ').unwrap_or((s, ""))
}
pub fn guid(s: &str) -> bool {
    s.len() == 38
        && s.bytes().enumerate().all(|(i, b)| match i {
            0 => b == b'{',
            37 => b == b'}',
            9 | 14 | 19 | 24 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
pub fn blocked(a: &App) -> bool {
    let dir = format!("{}\\", a.dir.trim_end_matches('\\')).to_lowercase();
    // Whole words only: "eset" must not match "Preset", nor "driver" match "Screwdriver".
    let words = format!("{} {}", a.name, a.publisher).to_lowercase();
    let words: Vec<_> = words
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let s = format!(" {} ", words.join(" "));
    a.protected
        || dir.starts_with(&format!("{}\\", expand("%SystemRoot%").to_lowercase()))
        || [
            "defender",
            "security",
            "antivirus",
            "antimalware",
            "endpoint",
            "crowdstrike",
            "sentinel",
            "eset",
            "malwarebytes",
            "avast",
            "kaspersky",
            "norton",
            "mcafee",
            "bitdefender",
            "driver",
            "drivers",
            "runtime",
            "redistributable",
            "framework",
            "webview",
            "windows system",
            "windows update",
            "webview2",
            "runtimes",
        ]
        .iter()
        .any(|w| s.contains(&format!(" {w} ")))
}
pub fn technology(a: &App) -> &str {
    if a.kind != "EXE" {
        return &a.kind;
    }
    let Ok((p, _)) = parse(&a.command) else {
        return "Unknown";
    };
    let s = p.to_string_lossy().to_lowercase();
    if s.contains(r"\installshield installation information\") {
        return "InstallShield";
    }
    let name = p
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if name
        .strip_prefix("unins")
        .and_then(|s| s.strip_suffix(".exe"))
        .is_some_and(|s| s.len() == 3 && s.bytes().all(|c| c.is_ascii_digit()))
    {
        "Inno Setup pattern"
    } else if name == "uninstall.exe" {
        "NSIS or vendor EXE"
    } else {
        "Vendor EXE"
    }
}
fn installshield(a: &App, p: &Path, args: &str) -> bool {
    let Some((scope, key)) = a.id.split_once('\\') else {
        return false;
    };
    if !scope.starts_with("Machine ")
        || !guid(key)
        || !args.split_whitespace().any(|x| {
            ["-removeonly", "-uninst"]
                .iter()
                .any(|k| x.eq_ignore_ascii_case(k))
        })
        || !args.split_whitespace().all(|x| {
            let x = x.to_lowercase();
            ["-removeonly", "-uninst", "-runfromtemp"].contains(&x.as_str())
                || x.strip_prefix("-l")
                    .map(|n| n.trim_start_matches("0x"))
                    .is_some_and(|n| {
                        (1..=5).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_hexdigit())
                    })
        })
        || a.publisher.is_empty()
    {
        return false;
    }
    [r"%ProgramFiles%", r"%ProgramFiles(x86)%"]
        .iter()
        .any(|base| {
            let dest = PathBuf::from(expand(base))
                .join("InstallShield Installation Information")
                .join(key)
                .join("setup.exe");
            p.as_os_str().eq_ignore_ascii_case(dest.as_os_str())
        })
}
pub fn command(a: &App) -> Result<(PathBuf, String), String> {
    if blocked(a) {
        return Err("Protected component".into());
    }
    if a.kind == "MSI" {
        let id = a.id.split_once('\\').ok_or("Missing key")?.1;
        if !guid(id) {
            return Err("Missing MSI product code".into());
        }
        let mut b = [0; 512];
        let n = unsafe { GetSystemDirectoryW(b.as_mut_ptr(), 512) } as usize;
        if n == 0 || n >= 512 {
            return Err("System directory unavailable".into());
        }
        return Ok((
            PathBuf::from(String::from_utf16_lossy(&b[..n])).join("msiexec.exe"),
            format!("/x {id} /norestart"),
        ));
    }
    let (p, args) = parse(&a.command)?;
    if a.kind == "Steam" {
        return steam(a, &p, &args)
            .then_some((p, args))
            .ok_or("Unsupported Steam registration".into());
    }
    if !disk::plain(&p) || !p.is_file() {
        return Err("Missing or redirected uninstaller".into());
    }
    if installshield(a, &p, &args) {
        return Ok((p, args));
    }
    // The registered command of the selected product is what Windows Settings would run.
    // Sakjo additionally requires it to live with the product, not in a shared tool folder.
    let inferred = metadata::inferred(a);
    let root = inferred.as_deref().unwrap_or_else(|| a.path());
    let with_product = local(root)
        && root.components().count() >= 4
        && disk::plain(root)
        && scope::within(&p, root);
    let installed = [
        "%ProgramFiles%",
        "%ProgramFiles(x86)%",
        r"%LOCALAPPDATA%\Programs",
        r"%ProgramData%\Package Cache",
        "%LOCALAPPDATA%",
        "%APPDATA%",
    ]
    .iter()
    .any(|b| {
        p.parent()
            .is_some_and(|d| scope::within(d, Path::new(&expand(b))) && d != Path::new(&expand(b)))
    }) && !scope::within(&p, &env::temp_dir());
    if scope::within(&p, Path::new(&expand("%SystemRoot%"))) || !(with_product || installed) {
        return Err("Unsupported uninstaller or installation path".into());
    }
    Ok((p, args))
}
fn steam(a: &App, p: &Path, args: &str) -> bool {
    let Some(n) = a.id.split_once("\\Steam App ").map(|x| x.1) else {
        return false;
    };
    !n.is_empty()
        && n.bytes().all(|c| c.is_ascii_digit())
        && args == format!("steam://uninstall/{n}")
        && p.file_name()
            .is_some_and(|f| f.eq_ignore_ascii_case("steam.exe"))
        && RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Valve\Steam")
            .and_then(|k| k.get_value::<String, _>("SteamPath"))
            .is_ok_and(|d| {
                p.parent().is_some_and(|x| {
                    scope::lower(x) == scope::lower(Path::new(&d.replace('/', "\\")))
                })
            })
}
/// A command that runs without questions, only for installers whose switches are documented.
pub fn quiet(a: &App) -> Option<(PathBuf, String)> {
    let (p, args) = command(a).ok()?;
    if a.kind == "MSI" {
        return Some((p, format!("{args} /qn")));
    }
    if a.kind != "EXE" {
        return None;
    }
    if let Ok((q, args)) = parse(&a.quiet)
        && scope::lower(&q) == scope::lower(&p)
    {
        return Some((p, args));
    }
    let extra = match installers::technology(&p) {
        installers::Tech::Inno => "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART",
        installers::Tech::Nsis if !args.contains("_?=") => "/S",
        installers::Tech::Squirrel => "-s",
        // InstallShield needs a recorded response file. Others have no known switch.
        _ => return None,
    };
    Some((p, format!("{args} {extra}").trim().into()))
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
}
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
/// Runs an uninstaller and waits for everything it starts.
///
/// NSIS and Inno Setup copy themselves to the temporary folder and exit at once, and some
/// vendors restart elevated outside the job. Both are followed. Unrelated programs that an
/// uninstaller opens, such as a browser with a survey, do not hold up completion.
pub(crate) fn wait_tree(p: &Path, args: &str, root: &Path) -> io::Result<u32> {
    use std::os::windows::fs::OpenOptionsExt;
    let image = fs::OpenOptions::new()
        .read(true)
        .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
        .open(p)?;
    let exe = p.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let mut cmd = wide(&format!("\"{exe}\" {args}"));
    let temp = env::temp_dir();
    let related = |i: &Path| {
        scope::within(i, p.parent().unwrap())
            || scope::within(i, root)
            || scope::within(i, &temp)
            || scope::within(i, Path::new(&expand(r"%SystemRoot%\Temp")))
            || i.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("msiexec.exe"))
    };
    unsafe {
        let job = Handle(CreateJobObjectW(null_mut(), null_mut()));
        if job.0.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut pi = PROCESS_INFORMATION::default();
        let si = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        if CreateProcessW(
            wide(exe).as_ptr(),
            cmd.as_mut_ptr(),
            null_mut(),
            null_mut(),
            0,
            CREATE_SUSPENDED,
            null_mut(),
            wide(p.parent().unwrap().to_str().unwrap()).as_ptr(),
            &si,
            &mut pi,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        drop(image);
        let proc = Handle(pi.hProcess);
        let th = Handle(pi.hThread);
        if AssignProcessToJobObject(job.0, proc.0) == 0 || ResumeThread(th.0) == u32::MAX {
            let e = io::Error::last_os_error();
            TerminateProcess(proc.0, 1);
            return Err(e);
        }
        let mut family = HashSet::from([pi.dwProcessId]);
        loop {
            // Process descendants cover elevated children that Windows starts outside the job.
            let running = system::pids();
            loop {
                let before = family.len();
                for (pid, parent) in &running {
                    if *pid != 0 && family.contains(parent) {
                        family.insert(*pid);
                    }
                }
                if family.len() == before {
                    break;
                }
            }
            let mut ids = [0usize; 258];
            if QueryInformationJobObject(
                job.0,
                JobObjectBasicProcessIdList,
                ids.as_mut_ptr().cast(),
                size_of_val(&ids) as u32,
                null_mut(),
            ) != 0
            {
                // Two u32 counters precede the ID array.
                let n = (ids[0] >> 32).min(256);
                family.extend(ids[1..=n].iter().map(|x| *x as u32))
            }
            let main = WaitForSingleObject(proc.0, 0) != WAIT_OBJECT_0;
            let busy = main
                || running.iter().any(|(pid, _)| {
                    *pid != pi.dwProcessId
                        && family.contains(pid)
                        // An image that cannot be read belongs to an elevated child.
                        && system::image_of(*pid).is_none_or(|i| related(&i))
                });
            if !busy {
                break;
            }
            thread::sleep(Duration::from_millis(150))
        }
        let mut code = 0;
        if GetExitCodeProcess(proc.0, &mut code) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }
}
/// Steam stays open after it accepts the request, so only the registration tells the outcome.
fn hand_over(p: &Path, args: &str, gone: impl Fn() -> bool) -> io::Result<u32> {
    std::process::Command::new(p).arg(args).spawn()?;
    for _ in 0..600 {
        if gone() {
            return Ok(0);
        }
        thread::sleep(Duration::from_millis(500))
    }
    Ok(1602)
}
#[link(name = "msi")]
unsafe extern "system" {
    fn MsiQueryProductStateW(product: *const u16) -> i32;
}
fn installer_state(a: &App) -> Option<i32> {
    let (_, id) = a.id.split_once('\\')?;
    (a.kind == "MSI" && guid(id)).then(|| unsafe { MsiQueryProductStateW(wide(id).as_ptr()) })
}
/// Windows Installer still knows this product, installed or advertised.
pub fn installer_known(a: &App) -> bool {
    installer_state(a).is_some_and(|s| s != -1)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    /// The product is gone although the vendor reported a problem.
    CompletedWithCode,
    Cancelled,
    Reboot,
    Failed,
    /// Reported success, but the product is still registered.
    NotRemoved,
}
/// Combines the exit code with the observed installation state. Vendor codes alone mislead:
/// the first NSIS process always reports success, and Inno Setup only promises "not zero".
pub fn outcome(tech: installers::Tech, msi: bool, code: u32, gone: bool) -> Outcome {
    use installers::Tech::*;
    match code {
        3010 | 1641 => Outcome::Reboot,
        0 if gone => Outcome::Completed,
        0 => Outcome::NotRemoved,
        1602 | 1223 if !gone => Outcome::Cancelled,
        1605 if msi && gone => Outcome::Completed,
        _ if gone => Outcome::CompletedWithCode,
        1 if tech == Nsis => Outcome::Cancelled,
        0xc000013a => Outcome::Cancelled,
        _ => Outcome::Failed,
    }
}
impl Outcome {
    pub fn text(self, code: u32) -> String {
        match self {
            Self::Completed => "Product removed".into(),
            Self::CompletedWithCode => {
                format!("Product removed, but its uninstaller reported code {code}")
            }
            Self::Cancelled => format!("Cancelled in the uninstaller ({code})"),
            Self::Reboot => format!("Windows must restart to finish ({code})"),
            Self::NotRemoved => {
                "The uninstaller closed without removing the product. It was probably cancelled.".into()
            }
            Self::Failed => match code {
                1618 => "Another installation is running. Try again afterwards (1618)".into(),
                1612 => "Windows Installer cannot find the original package. Repair the product from its installer first (1612)".into(),
                1603 => "Windows Installer reported a fatal error (1603)".into(),
                _ => format!("The uninstaller reported a failure ({code})"),
            },
        }
    }
}
pub fn status(code: u32) -> &'static str {
    match code {
        0 => "Exited normally",
        1602 | 1223 => "Cancelled",
        3010 | 1641 => "Reboot requested",
        _ => "Nonzero exit • check vendor result",
    }
}
pub fn verify(a: &App) -> Result<(), String> {
    if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } != 0 {
        return Err(concat!(
            "Run ",
            env!("PRODUCT_NAME"),
            " without elevation to use vendor uninstallers"
        )
        .into());
    }
    if blocked(a) {
        return Err("Protected".into());
    }
    verify_in(a, &inventory()?)
}
pub fn verify_in(a: &App, all: &[App]) -> Result<(), String> {
    if blocked(a) || !all.contains(a) {
        return Err("Registration changed. Refresh first.".into());
    }
    if a.kind == "MSI" && installer_state(a) != Some(5) {
        return Err("Windows Installer could not confirm the installed product".into());
    }
    if a.kind == "MSIX" {
        if !a
            .dir
            .to_lowercase()
            .starts_with(&expand(r"%ProgramFiles%\WindowsApps\").to_lowercase())
            || a.id.starts_with("Microsoft.")
        {
            return Err("System or unsupported package".into());
        }
    } else {
        command(a)?;
    }
    Ok(())
}
pub fn log(s: &str) -> io::Result<()> {
    use std::io::Write;
    fs::create_dir_all(data())?;
    let mut f = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(data().join("history.log"))?;
    writeln!(
        f,
        "{}  {}",
        std::time::UNIX_EPOCH.elapsed().unwrap().as_secs(),
        s.replace(['\r', '\n'], " ")
    )?;
    f.sync_data()
}
fn key_gone(a: &App) -> bool {
    if a.kind == "MSIX" {
        return true;
    }
    let Some((scope, key)) = a.id.split_once('\\') else {
        return false;
    };
    let (hive, view) = match scope {
        "Machine 64" => (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        "Machine 32" => (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
        "User 64" => (HKEY_CURRENT_USER, KEY_WOW64_64KEY),
        "User 32" => (HKEY_CURRENT_USER, KEY_WOW64_32KEY),
        _ => return false,
    };
    RegKey::predef(hive)
        .open_subkey_with_options_flags(
            format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}"),
            REG_OPTION_OPEN_LINK,
            KEY_READ | view,
        )
        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}
pub fn machine_msi(a: &App) -> bool {
    a.kind == "MSI"
        && matches!(a.id.split_once('\\'),Some(("Machine 64"|"Machine 32",k)) if guid(k))
}
fn elevated_msi(a: &App, args: &str) -> io::Result<u32> {
    use windows_sys::Win32::UI::Shell::*;
    if !machine_msi(a) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let (p, _) = command(a).map_err(io::Error::other)?;
    let path = wide(p.to_str().ok_or(io::ErrorKind::InvalidInput)?);
    let dir = wide(
        p.parent()
            .and_then(Path::to_str)
            .ok_or(io::ErrorKind::InvalidInput)?,
    );
    let params = wide(args);
    let verb = wide("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: verb.as_ptr(),
        lpFile: path.as_ptr(),
        lpParameters: params.as_ptr(),
        lpDirectory: dir.as_ptr(),
        nShow: 1,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return Err(io::Error::last_os_error());
        }
        let proc = Handle(info.hProcess);
        let mut code = 0;
        if WaitForSingleObject(proc.0, INFINITE) != WAIT_OBJECT_0
            || GetExitCodeProcess(proc.0, &mut code) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }
}
#[test]
fn elevation_scope() {
    let mut a = App {
        kind: "MSI".into(),
        id: r"Machine 64\{A23C1234-ABCD-1234-5678-AABBCCDDEEFF}".into(),
        command: "ignored.exe".into(),
        ..Default::default()
    };
    assert!(machine_msi(&a));
    assert!(command(&a).unwrap().0.ends_with("msiexec.exe"));
    a.id.push_str(" /q");
    assert!(!machine_msi(&a));
    assert!(elevated_msi(&a, "").is_err())
}
pub struct Finished {
    pub text: String,
    pub memory: detect::Memory,
}
fn restart_queued(scope: &scope::Scope, roots: &[PathBuf]) -> bool {
    system::reboot::list(scope).iter().any(|(from, _)| {
        let from = from.strip_prefix("*1").unwrap_or(from);
        let p = PathBuf::from(from.trim_start_matches(r"\??\"));
        roots.iter().any(|r| scope::within(&p, r))
    })
}
/// Runs the vendor's own removal and verifies the result. Ok only when the product is gone.
pub fn run(a: &App, silent: bool) -> Result<Finished, String> {
    let _guard = operation_guard().map_err(|e| format!("Removal lock unavailable: {e}"))?;
    let scope = scope::Scope::system();
    let all = inventory()?;
    if scope.elevated {
        return Err(concat!(
            "Run ",
            env!("PRODUCT_NAME"),
            " without elevation to use vendor uninstallers"
        )
        .into());
    }
    verify_in(a, &all)?;
    let memory = detect::remember(&scope, a, &all);
    history::keep(&scope, a, &memory)
        .map_err(|e| format!("Could not save the product record: {e}"))?;
    let mut roots = memory.roots.clone();
    if !a.dir.is_empty() {
        roots.push(a.path().to_owned())
    }
    let related = evidence::references(a);
    let snapshot = backup(a).map_err(|e| format!("Could not save registration: {e}"))?;
    log(&format!(
        "Starting {} | {} | quiet={silent} | {} | {related:?}",
        a.name,
        a.id,
        snapshot.display()
    ))
    .map_err(|e| e.to_string())?;
    let mut tech = installers::Tech::Other;
    let result: Result<u32, String> = if a.kind == "MSIX" {
        PackageManager::new()
            .and_then(|m| m.RemovePackageAsync(&HSTRING::from(&a.id)))
            .and_then(|op| op.join())
            .and_then(|r| r.ExtendedErrorCode())
            .and_then(|c| c.ok())
            .map(|_| 0)
            .map_err(|e| e.to_string())
    } else {
        let (p, args) = silent
            .then(|| quiet(a))
            .flatten()
            .map_or_else(|| command(a), Ok)?;
        if a.kind == "EXE" {
            tech = installers::technology(&p)
        }
        if machine_msi(a) {
            elevated_msi(a, &args)
        } else if a.kind == "Steam" {
            hand_over(&p, &args, || key_gone(a))
        } else {
            match wait_tree(&p, &args, a.path()) {
                // ERROR_ELEVATION_REQUIRED
                Err(e) if e.raw_os_error() == Some(740) && a.id.starts_with("Machine ") => {
                    let r = broker::Request {
                        task: broker::Task::Uninstall,
                        app: a.clone(),
                        mode: detect::Mode::Force,
                        deep: false,
                        quiet: silent && quiet(a).is_some(),
                        targets: vec![],
                        transaction: String::new(),
                    };
                    broker::call(&scope, &r).and_then(|r| match r {
                        broker::Response::Exit(c) => Ok(c),
                        broker::Response::Refused(e) => Err(io::Error::other(e)),
                        _ => Err(io::Error::other("Unexpected helper response")),
                    })
                }
                Err(e) if e.raw_os_error() == Some(740) => Err(io::Error::other(
                    "This per-user uninstaller asks for administrator rights. Programs that ordinary users can replace cannot be elevated here. Run it from Windows Settings.",
                )),
                r => r,
            }
        }
        .map_err(|e| e.to_string())
    };
    if result.is_ok() && a.kind != "MSIX" {
        for _ in 0..12 {
            if key_gone(a) {
                break;
            }
            thread::sleep(Duration::from_millis(250))
        }
    }
    let post = inventory().map_err(|error| {
        let note = format!(
            "{} | Post-removal inventory failed: {error}. Cleanup withheld.",
            a.name
        );
        let _ = log(&note);
        note
    })?;
    let gone = !post.iter().any(|b| b.id == a.id) && key_gone(a) && !installer_known(a);
    let waiting = restart_queued(&scope, &roots);
    let (state, ok) = match result {
        Err(e) => (e, false),
        Ok(code) => {
            let mut o = outcome(tech, a.kind == "MSI", code, gone);
            if gone && waiting {
                o = Outcome::Reboot
            }
            (
                o.text(code),
                matches!(o, Outcome::Completed | Outcome::CompletedWithCode),
            )
        }
    };
    let mut text = state;
    if !ok && gone {
        text.push_str("\nThe product is no longer registered. Scan Leftovers after restarting.")
    }
    let remaining = evidence::references(a);
    let removed = related.iter().filter(|r| !remaining.contains(r)).count();
    if removed > 0 {
        text.push_str(&format!("\n{removed} integrations removed by the vendor"))
    }
    log(&format!("{} | {text}", a.name)).map_err(|e| format!("{text}\nHistory error {e}"))?;
    if ok {
        Ok(Finished { text, memory })
    } else {
        Err(text)
    }
}

/// Capture exact raw registry values including their Windows types; never replay automatically.
fn backup(a: &App) -> io::Result<PathBuf> {
    let folder = data().join("backups");
    fs::create_dir_all(&folder)?;
    let path = folder.join(format!(
        "{}-{}.json",
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos(),
        std::process::id()
    ));
    let mut entries = None;
    if a.kind != "MSIX" {
        let (scope, key) = a.id.split_once('\\').ok_or(io::ErrorKind::InvalidInput)?;
        let hive = if scope.starts_with("Machine ") {
            HKEY_LOCAL_MACHINE
        } else {
            HKEY_CURRENT_USER
        };
        let flags = KEY_READ
            | if scope.ends_with("64") {
                KEY_WOW64_64KEY
            } else {
                KEY_WOW64_32KEY
            };
        let k = RegKey::predef(hive).open_subkey_with_options_flags(
            format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}"),
            REG_OPTION_OPEN_LINK,
            flags,
        )?;
        entries = Some(registration::Snapshot::read(key, &k, 0, &mut 256)?);
    }
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    serde_json::to_writer(&mut f, &(a, entries))?;
    f.sync_all()?;
    Ok(path)
}

#[cfg(test)]
mod fixtures {
    use super::*;
    #[test]
    fn outcomes() {
        use installers::Tech::*;
        for (tech, msi, code, gone, want) in [
            (Nsis, false, 0, true, Outcome::Completed),
            (Nsis, false, 0, false, Outcome::NotRemoved),
            (Nsis, false, 1, false, Outcome::Cancelled),
            (Nsis, false, 2, false, Outcome::Failed),
            (Inno, false, 1, false, Outcome::Failed),
            (Inno, false, 1, true, Outcome::CompletedWithCode),
            (Other, true, 1602, false, Outcome::Cancelled),
            (Other, true, 1603, false, Outcome::Failed),
            (Other, true, 1605, true, Outcome::Completed),
            (Other, true, 3010, true, Outcome::Reboot),
            (Other, true, 1641, false, Outcome::Reboot),
            (Other, false, 1223, false, Outcome::Cancelled),
            (Other, false, 0xc000013a, false, Outcome::Cancelled),
            (Other, false, 0xc0000005, false, Outcome::Failed),
        ] {
            assert_eq!(
                outcome(tech, msi, code, gone),
                want,
                "{tech:?} {code} {gone}"
            )
        }
    }
    #[test]
    fn installer_routes() {
        let guid = "{A23C1234-ABCD-1234-5678-AABBCCDDEEFF}";
        let mut app = App {
            kind: "EXE".into(),
            id: format!(r"Machine 64\{guid}"),
            publisher: "Example".into(),
            command: r"C:\Sample\unins000.exe".into(),
            ..Default::default()
        };
        assert_eq!(technology(&app), "Inno Setup pattern");
        app.command = r"C:\Sample\uninstall.exe".into();
        assert_eq!(technology(&app), "NSIS or vendor EXE");
        let setup = PathBuf::from(expand("%ProgramFiles%"))
            .join("InstallShield Installation Information")
            .join(guid)
            .join("setup.exe");
        assert!(installshield(&app, &setup, "-removeonly"));
        assert!(!installshield(&app, &setup, "-removeonly extra"));
        assert!(!installshield(
            &app,
            Path::new(r"C:\Sample\setup.exe"),
            "-removeonly"
        ));
    }
    #[test]
    fn disposable_uninstaller() -> io::Result<()> {
        let d = tempfile::Builder::new()
            .prefix("sakjo-disposable-")
            .tempdir()?;
        let exe = d.path().join("uninstall.exe");
        fs::copy(std::env::current_exe()?, &exe)?;
        let payload = d.path().join("test-payload.bin");
        fs::write(&payload, b"sakjo test payload")?;
        fs::create_dir(d.path().join("Cache"))?;
        let cache = d.path().join("Cache/test.cache");
        fs::write(&cache, b"retained cache")?;
        let a = App {
            name: "Disposable".into(),
            dir: d.path().display().to_string(),
            kind: "EXE".into(),
            command: format!(
                "\"{}\" --exact removal::fixtures::fixture_uninstall --ignored",
                exe.display()
            ),
            ..Default::default()
        };
        let (image, args) = command(&a).map_err(io::Error::other)?;
        assert_eq!(wait_tree(&image, &args, d.path())?, 0);
        assert!(!payload.exists());
        assert_eq!(fs::read(cache)?, b"retained cache");
        assert!(disk::remnants(&a, true).iter().any(|(p, _)| p == d.path()));
        Ok(())
    }
    #[test]
    #[ignore = "subprocess fixture"]
    fn fixture_uninstall() -> io::Result<()> {
        let exe = std::env::current_exe()?;
        let root = exe.parent().unwrap();
        assert_eq!(exe.file_name().unwrap(), "uninstall.exe");
        assert!(
            root.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("sakjo-disposable-")
        );
        assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
        let p = root.join("test-payload.bin");
        assert_eq!(fs::read(&p)?, b"sakjo test payload");
        fs::remove_file(p)
    }
    #[test]
    fn job_tracks_child_and_codes() {
        let p = std::env::current_exe().unwrap();
        let now = Instant::now();
        assert_eq!(
            wait_tree(
                &p,
                "--exact removal::fixtures::child_launcher --ignored",
                &p
            )
            .unwrap(),
            0
        );
        assert!(now.elapsed() >= Duration::from_millis(220));
        assert_eq!(
            wait_tree(&p, "--exact removal::fixtures::cancel --ignored", &p).unwrap(),
            1602
        );
        assert_eq!(
            wait_tree(&p, "--exact removal::fixtures::failure --ignored", &p).unwrap(),
            1603
        );
    }
    #[allow(clippy::zombie_processes)] // Intentionally outlive launcher to test job accounting.
    #[test]
    #[ignore = "subprocess fixture"]
    fn child_launcher() {
        let _child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "removal::fixtures::child", "--ignored"])
            .spawn()
            .unwrap();
    }
    #[test]
    #[ignore = "subprocess fixture"]
    fn child() {
        thread::sleep(Duration::from_millis(220))
    }
    #[test]
    #[ignore = "subprocess fixture"]
    fn cancel() {
        std::process::exit(1602)
    }
    #[test]
    #[ignore = "subprocess fixture"]
    fn failure() {
        std::process::exit(1603)
    }
}
