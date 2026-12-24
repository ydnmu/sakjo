//! Services, scheduled tasks, processes and operations queued for the next restart.
//! Every mutation goes through the documented manager, never through its registry storage.
use super::*;
use std::{
    io,
    os::windows::ffi::OsStringExt,
    ptr::{null, null_mut},
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Diagnostics::ToolHelp::*, Services::*, Threading::*},
    UI::WindowsAndMessaging::*,
};
fn os(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}
fn last() -> io::Error {
    io::Error::last_os_error()
}
fn fail(s: impl Into<String>) -> io::Error {
    io::Error::other(s.into())
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    pub name: String,
    pub display: String,
    pub image: String,
    pub kind: u32,
    pub start: u32,
    pub error: u32,
    pub account: String,
    pub group: String,
    pub tag: u32,
    pub depends: Vec<String>,
    pub description: String,
    pub delayed: bool,
    pub sid: u32,
    pub failure: Option<Failure>,
    pub running: bool,
    /// Services that need this one.
    pub dependents: Vec<String>,
}
impl Service {
    /// Drivers, shared hosts and accounts with stored passwords cannot be recreated faithfully.
    pub fn restorable(&self) -> Result<(), &'static str> {
        if self.kind & 0x10 == 0 || self.kind & !0x110 != 0 {
            return Err("Driver, shared-process or per-user service");
        }
        let a = self.account.to_lowercase();
        if !(a.is_empty()
            || a == "localsystem"
            || a.starts_with(r"nt authority\")
            || a.starts_with(r"nt service\"))
        {
            return Err("Runs under an account whose password cannot be restored");
        }
        Ok(())
    }
}
/// Reset period, reboot message, command and (type, delay) actions.
pub type Failure = (u32, String, String, Vec<(i32, u32)>);
#[derive(Clone)]
pub struct ServiceRef {
    pub name: String,
    pub image: String,
    pub kind: u32,
    pub library: String,
}
pub trait Services: Send + Sync {
    fn list(&self) -> Vec<ServiceRef>;
    fn snapshot(&self, name: &str) -> io::Result<Service>;
    fn exists(&self, name: &str) -> io::Result<bool>;
    /// Stops and deletes. Ok(true) means Windows completes the deletion after open handles close.
    fn remove(&self, s: &Service) -> io::Result<bool>;
    fn create(&self, s: &Service) -> io::Result<()>;
}
struct Sc(SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}
unsafe fn string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    unsafe {
        while *p.add(n) != 0 {
            n += 1
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}
unsafe fn list(p: *const u16) -> Vec<String> {
    let mut v = vec![];
    let mut at = p;
    unsafe {
        while !at.is_null() && *at != 0 {
            let s = string(at);
            at = at.add(s.encode_utf16().count() + 1);
            v.push(s)
        }
    }
    v
}
pub struct Scm;
impl Scm {
    fn manager(access: u32) -> io::Result<Sc> {
        let h = unsafe { OpenSCManagerW(null(), null(), access) };
        if h.is_null() { Err(last()) } else { Ok(Sc(h)) }
    }
    fn service(name: &str, access: u32) -> io::Result<Sc> {
        let m = Self::manager(SC_MANAGER_CONNECT)?;
        let h = unsafe { OpenServiceW(m.0, wide(name).as_ptr(), access) };
        if h.is_null() { Err(last()) } else { Ok(Sc(h)) }
    }
    fn config2(h: &Sc, level: u32) -> io::Result<Vec<u64>> {
        let mut n = 0;
        unsafe {
            QueryServiceConfig2W(h.0, level, null_mut(), 0, &mut n);
            let mut b = vec![0u64; (n as usize).div_ceil(8).max(8)];
            if QueryServiceConfig2W(
                h.0,
                level,
                b.as_mut_ptr().cast(),
                (b.len() * 8) as u32,
                &mut n,
            ) == 0
            {
                return Err(last());
            }
            Ok(b)
        }
    }
    fn status(h: &Sc) -> io::Result<u32> {
        let mut s = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(h.0, &mut s) } == 0 {
            return Err(last());
        }
        Ok(s.dwCurrentState)
    }
}
impl Services for Scm {
    fn list(&self) -> Vec<ServiceRef> {
        let Ok(k) =
            RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Services")
        else {
            return vec![];
        };
        k.enum_keys()
            .flatten()
            .filter_map(|name| {
                let s = k.open_subkey(&name).ok()?;
                Some(ServiceRef {
                    image: s.get_value("ImagePath").ok()?,
                    kind: s.get_value("Type").unwrap_or_default(),
                    library: s
                        .open_subkey("Parameters")
                        .and_then(|p| p.get_value("ServiceDll"))
                        .unwrap_or_default(),
                    name,
                })
            })
            .collect()
    }
    fn exists(&self, name: &str) -> io::Result<bool> {
        match Self::service(name, SERVICE_QUERY_CONFIG) {
            Ok(_) => Ok(true),
            Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) => Ok(false),
            Err(e) => Err(e),
        }
    }
    fn snapshot(&self, name: &str) -> io::Result<Service> {
        let h = Self::service(
            name,
            SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS,
        )?;
        unsafe {
            let mut n = 0;
            QueryServiceConfigW(h.0, null_mut(), 0, &mut n);
            let mut b = vec![0u64; (n as usize).div_ceil(8).max(8)];
            let c = b.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
            if QueryServiceConfigW(h.0, c, (b.len() * 8) as u32, &mut n) == 0 {
                return Err(last());
            }
            let c = &*c;
            let mut s = Service {
                name: name.into(),
                display: string(c.lpDisplayName),
                image: string(c.lpBinaryPathName),
                kind: c.dwServiceType,
                start: c.dwStartType,
                error: c.dwErrorControl,
                account: string(c.lpServiceStartName),
                group: string(c.lpLoadOrderGroup),
                tag: c.dwTagId,
                depends: list(c.lpDependencies),
                running: Self::status(&h)? != SERVICE_STOPPED,
                ..Default::default()
            };
            if let Ok(b) = Self::config2(&h, SERVICE_CONFIG_DESCRIPTION) {
                s.description = string((*b.as_ptr().cast::<SERVICE_DESCRIPTIONW>()).lpDescription)
            }
            if let Ok(b) = Self::config2(&h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO) {
                s.delayed =
                    (*b.as_ptr().cast::<SERVICE_DELAYED_AUTO_START_INFO>()).fDelayedAutostart != 0
            }
            if let Ok(b) = Self::config2(&h, SERVICE_CONFIG_SERVICE_SID_INFO) {
                s.sid = (*b.as_ptr().cast::<SERVICE_SID_INFO>()).dwServiceSidType
            }
            if let Ok(b) = Self::config2(&h, SERVICE_CONFIG_FAILURE_ACTIONS) {
                let f = &*b.as_ptr().cast::<SERVICE_FAILURE_ACTIONSW>();
                if f.cActions > 0 && !f.lpsaActions.is_null() {
                    s.failure = Some((
                        f.dwResetPeriod,
                        string(f.lpRebootMsg),
                        string(f.lpCommand),
                        std::slice::from_raw_parts(f.lpsaActions, f.cActions as usize)
                            .iter()
                            .map(|a| (a.Type, a.Delay))
                            .collect(),
                    ))
                }
            }
            let (mut need, mut count) = (0, 0);
            EnumDependentServicesW(h.0, SERVICE_STATE_ALL, null_mut(), 0, &mut need, &mut count);
            if need > 0 {
                let mut b = vec![0u64; (need as usize).div_ceil(8)];
                let rows = b.as_mut_ptr().cast::<ENUM_SERVICE_STATUSW>();
                if EnumDependentServicesW(h.0, SERVICE_STATE_ALL, rows, need, &mut need, &mut count)
                    == 0
                {
                    return Err(last());
                }
                for r in std::slice::from_raw_parts(rows, count as usize) {
                    s.dependents.push(string(r.lpServiceName))
                }
            }
            Ok(s)
        }
    }
    fn remove(&self, s: &Service) -> io::Result<bool> {
        let now = match self.snapshot(&s.name) {
            Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) => {
                return Ok(false);
            }
            v => v?,
        };
        if now.image != s.image || now.kind != s.kind || now.account != s.account {
            return Err(fail("Service configuration changed after review"));
        }
        let h = Self::service(
            &s.name,
            SERVICE_QUERY_STATUS | SERVICE_STOP | windows_sys::Win32::Storage::FileSystem::DELETE,
        )?;
        unsafe {
            if Self::status(&h)? != SERVICE_STOPPED {
                let mut st = SERVICE_STATUS::default();
                if ControlService(h.0, SERVICE_CONTROL_STOP, &mut st) == 0
                    && GetLastError() != ERROR_SERVICE_NOT_ACTIVE
                {
                    return Err(last());
                }
                let mut waits = 0;
                while Self::status(&h)? != SERVICE_STOPPED {
                    waits += 1;
                    if waits > 100 {
                        return Err(fail("Service did not stop within 20 seconds"));
                    }
                    thread::sleep(Duration::from_millis(200))
                }
            }
            if DeleteService(h.0) == 0 && GetLastError() != ERROR_SERVICE_MARKED_FOR_DELETE {
                return Err(last());
            }
        }
        drop(h);
        for _ in 0..10 {
            if !self.exists(&s.name)? {
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(100))
        }
        Ok(true)
    }
    fn create(&self, s: &Service) -> io::Result<()> {
        s.restorable().map_err(fail)?;
        let m = Self::manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
        let mut deps: Vec<u16> = s.depends.iter().flat_map(|d| wide(d)).collect();
        deps.push(0);
        let (group, account) = (wide(&s.group), wide(&s.account));
        unsafe {
            let h = CreateServiceW(
                m.0,
                wide(&s.name).as_ptr(),
                wide(&s.display).as_ptr(),
                SERVICE_ALL_ACCESS,
                s.kind,
                s.start,
                s.error,
                wide(&s.image).as_ptr(),
                if s.group.is_empty() {
                    null()
                } else {
                    group.as_ptr()
                },
                null_mut(),
                if s.depends.is_empty() {
                    null()
                } else {
                    deps.as_ptr()
                },
                if s.account.is_empty() {
                    null()
                } else {
                    account.as_ptr()
                },
                null(),
            );
            if h.is_null() {
                return Err(last());
            }
            let h = Sc(h);
            let set = |level, p: *const core::ffi::c_void| {
                if ChangeServiceConfig2W(h.0, level, p) == 0 {
                    Err(last())
                } else {
                    Ok(())
                }
            };
            if !s.description.is_empty() {
                let mut d = wide(&s.description);
                set(
                    SERVICE_CONFIG_DESCRIPTION,
                    (&SERVICE_DESCRIPTIONW {
                        lpDescription: d.as_mut_ptr(),
                    } as *const SERVICE_DESCRIPTIONW)
                        .cast(),
                )?
            }
            if s.delayed {
                set(
                    SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                    (&SERVICE_DELAYED_AUTO_START_INFO {
                        fDelayedAutostart: 1,
                    } as *const SERVICE_DELAYED_AUTO_START_INFO)
                        .cast(),
                )?
            }
            if s.sid != 0 {
                set(
                    SERVICE_CONFIG_SERVICE_SID_INFO,
                    (&SERVICE_SID_INFO {
                        dwServiceSidType: s.sid,
                    } as *const SERVICE_SID_INFO)
                        .cast(),
                )?
            }
            if let Some((reset, message, command, actions)) = &s.failure {
                let (mut msg, mut cmd) = (wide(message), wide(command));
                let mut rows: Vec<_> = actions
                    .iter()
                    .map(|a| SC_ACTION {
                        Type: a.0,
                        Delay: a.1,
                    })
                    .collect();
                set(
                    SERVICE_CONFIG_FAILURE_ACTIONS,
                    (&SERVICE_FAILURE_ACTIONSW {
                        dwResetPeriod: *reset,
                        lpRebootMsg: msg.as_mut_ptr(),
                        lpCommand: cmd.as_mut_ptr(),
                        cActions: rows.len() as u32,
                        lpsaActions: rows.as_mut_ptr(),
                    } as *const SERVICE_FAILURE_ACTIONSW)
                        .cast(),
                )?
            }
            if s.running {
                StartServiceW(h.0, 0, null());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub path: String,
    pub xml: String,
    pub sddl: String,
    pub logon: i32,
    pub commands: Vec<String>,
}
impl Task {
    pub fn restorable(&self) -> Result<(), &'static str> {
        // 1 is TASK_LOGON_PASSWORD, 6 is TASK_LOGON_INTERACTIVE_TOKEN_OR_PASSWORD.
        if matches!(self.logon, 1 | 6) {
            Err("Task stores a password that cannot be restored")
        } else {
            Ok(())
        }
    }
}
pub trait Tasks: Send + Sync {
    fn list(&self) -> io::Result<Vec<Task>>;
    fn exists(&self, path: &str) -> io::Result<bool>;
    fn remove(&self, t: &Task) -> io::Result<()>;
    fn create(&self, t: &Task) -> io::Result<()>;
}
pub struct Scheduler;
mod com {
    pub use windows::{
        Win32::System::{Com::*, TaskScheduler::*, Variant::VARIANT},
        core::{BSTR, Interface},
    };
}
fn hr(e: windows::core::Error) -> io::Error {
    let code = e.code().0 as u32;
    if code >> 16 == 0x8007 {
        os(code & 0xffff)
    } else {
        fail(e.to_string())
    }
}
/// Windows embeds the descriptor given at registration. It is kept separately in `sddl`.
fn plain(xml: &str) -> String {
    let (open, close) = ("<SecurityDescriptor>", "</SecurityDescriptor>");
    match (xml.find(open), xml.find(close)) {
        (Some(a), Some(b)) if a < b => {
            let head = xml[..a].trim_end();
            format!("{head}{}", &xml[b + close.len()..])
        }
        _ => xml.into(),
    }
}
impl Scheduler {
    fn connect() -> io::Result<com::ITaskService> {
        use com::*;
        init_runtime().map_err(hr)?;
        unsafe {
            let s: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).map_err(hr)?;
            let v = VARIANT::default();
            s.Connect(&v, &v, &v, &v).map_err(hr)?;
            Ok(s)
        }
    }
    fn describe(t: &com::IRegisteredTask) -> windows::core::Result<Task> {
        use com::*;
        unsafe {
            let d = t.Definition()?;
            let mut logon = TASK_LOGON_TYPE::default();
            d.Principal()?.LogonType(&mut logon)?;
            let actions = d.Actions()?;
            let mut n = 0;
            actions.Count(&mut n)?;
            let mut commands = vec![];
            for i in 1..=n {
                let a = actions.get_Item(i)?;
                if let Ok(e) = a.cast::<IExecAction>() {
                    let (mut p, mut args) = (BSTR::new(), BSTR::new());
                    e.Path(&mut p)?;
                    e.Arguments(&mut args)?;
                    let p = p.to_string();
                    commands.push(format!("\"{}\" {args}", p.trim_matches('"')))
                } else {
                    // COM handlers and other action types have no attributable image.
                    commands.push(String::new())
                }
            }
            Ok(Task {
                path: t.Path()?.to_string(),
                xml: plain(&t.Xml()?.to_string()),
                sddl: t.GetSecurityDescriptor(4).unwrap_or_default().to_string(),
                logon: logon.0,
                commands,
            })
        }
    }
}
impl Tasks for Scheduler {
    fn list(&self) -> io::Result<Vec<Task>> {
        use com::*;
        let mut out = vec![];
        unsafe {
            let mut folders = vec![Self::connect()?.GetFolder(&BSTR::from("\\")).map_err(hr)?];
            while let Some(f) = folders.pop() {
                // Windows' own tasks are never candidates.
                if f.Path()
                    .is_ok_and(|p| p.to_string().eq_ignore_ascii_case(r"\Microsoft\Windows"))
                {
                    continue;
                }
                if let Ok(ts) = f.GetTasks(1) {
                    for i in 1..=ts.Count().map_err(hr)? {
                        if let Ok(t) = ts.get_Item(&VARIANT::from(i))
                            && let Ok(t) = Self::describe(&t)
                        {
                            out.push(t)
                        }
                    }
                }
                if let Ok(sub) = f.GetFolders(0) {
                    for i in 1..=sub.Count().map_err(hr)? {
                        if let Ok(c) = sub.get_Item(&VARIANT::from(i)) {
                            folders.push(c)
                        }
                    }
                }
            }
        }
        Ok(out)
    }
    fn exists(&self, path: &str) -> io::Result<bool> {
        use com::*;
        unsafe {
            let root = Self::connect()?.GetFolder(&BSTR::from("\\")).map_err(hr)?;
            match root.GetTask(&BSTR::from(path)).map_err(hr) {
                Ok(_) => Ok(true),
                Err(e) if matches!(e.raw_os_error(), Some(2 | 3)) => Ok(false),
                Err(e) => Err(e),
            }
        }
    }
    fn remove(&self, t: &Task) -> io::Result<()> {
        use com::*;
        unsafe {
            let root = Self::connect()?.GetFolder(&BSTR::from("\\")).map_err(hr)?;
            let now = match root.GetTask(&BSTR::from(&t.path)).map_err(hr) {
                Err(e) if matches!(e.raw_os_error(), Some(2 | 3)) => return Ok(()),
                v => v?,
            };
            if Self::describe(&now).map_err(hr)?.commands != t.commands {
                return Err(fail("Scheduled task changed after review"));
            }
            let _ = now.Stop(0);
            root.DeleteTask(&BSTR::from(&t.path), 0).map_err(hr)
        }
    }
    fn create(&self, t: &Task) -> io::Result<()> {
        use com::*;
        t.restorable().map_err(fail)?;
        unsafe {
            let root = Self::connect()?.GetFolder(&BSTR::from("\\")).map_err(hr)?;
            let none = VARIANT::default();
            // TASK_CREATE fails when a task already uses the path, so nothing is overwritten.
            let put = |sddl: &VARIANT| {
                root.RegisterTask(
                    &BSTR::from(&t.path),
                    &BSTR::from(&t.xml),
                    2,
                    &none,
                    &none,
                    TASK_LOGON_TYPE(t.logon),
                    sddl,
                )
            };
            if put(&VARIANT::from(BSTR::from(&t.sddl))).is_err() {
                put(&none).map_err(hr)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub created: u64,
    pub image: PathBuf,
}
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn detail(pid: u32) -> Option<(u64, PathBuf)> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let h = Handle(h);
        let mut t = [FILETIME::default(); 4];
        let [a, b, c, d] = &mut t;
        if GetProcessTimes(h.0, a, b, c, d) == 0 {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        let mut n = buf.len() as u32;
        if QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut n) == 0 {
            return None;
        }
        Some((
            (t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64,
            std::ffi::OsString::from_wide(&buf[..n as usize]).into(),
        ))
    }
}
/// (pid, parent) for every process, including those whose image cannot be read.
pub fn pids() -> Vec<(u32, u32)> {
    let mut v = vec![];
    unsafe {
        let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if h == INVALID_HANDLE_VALUE {
            return v;
        }
        let h = Handle(h);
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(h.0, &mut e);
        while more != 0 {
            v.push((e.th32ProcessID, e.th32ParentProcessID));
            more = Process32NextW(h.0, &mut e)
        }
    }
    v
}
pub fn processes() -> Vec<Process> {
    pids()
        .into_iter()
        .filter_map(|(pid, parent)| {
            let (created, image) = detail(pid)?;
            Some(Process {
                pid,
                parent,
                created,
                image,
            })
        })
        .collect()
}
pub fn image_of(pid: u32) -> Option<PathBuf> {
    detail(pid).map(|d| d.1)
}
impl Process {
    /// Guards against a recycled process ID.
    pub fn alive(&self) -> bool {
        detail(self.pid).is_some_and(|(c, p)| c == self.created && p == self.image)
    }
    /// Asks windows to close first. Ends the exact reviewed process only if it ignores that.
    pub fn stop(&self) -> io::Result<()> {
        if !self.alive() {
            return Ok(());
        }
        if self.pid == std::process::id() {
            return Err(fail(concat!(env!("PRODUCT_NAME"), " cannot stop itself")));
        }
        unsafe extern "system" fn close(h: HWND, state: LPARAM) -> i32 {
            unsafe {
                let s = &mut *(state as *mut (u32, bool));
                let mut pid = 0;
                GetWindowThreadProcessId(h, &mut pid);
                if pid == s.0 {
                    s.1 = true;
                    PostMessageW(h, WM_CLOSE, 0, 0);
                }
            }
            1
        }
        let mut state = (self.pid, false);
        unsafe {
            EnumWindows(Some(close), (&mut state as *mut (u32, bool)) as isize);
            let h = OpenProcess(
                PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                self.pid,
            );
            if h.is_null() {
                return Err(last());
            }
            let h = Handle(h);
            if state.1 && WaitForSingleObject(h.0, 4000) == WAIT_OBJECT_0 {
                return Ok(());
            }
            // The open handle now pins the ID, so this check cannot race a reuse.
            if !self.alive() {
                return Ok(());
            }
            if TerminateProcess(h.0, 1) == 0 {
                return Err(last());
            }
            if WaitForSingleObject(h.0, 5000) != WAIT_OBJECT_0 {
                return Err(fail("Process is still ending"));
            }
        }
        Ok(())
    }
}

/// PendingFileRenameOperations is a flat list of (source, target) pairs in NT path form.
pub mod reboot {
    use super::*;
    use scope::{Hive, Loc, Scope};
    use windows_sys::Win32::Storage::FileSystem::*;
    const NAME: &str = "PendingFileRenameOperations";
    fn key() -> Loc {
        Loc::new(
            Hive::Machine,
            64,
            r"SYSTEM\CurrentControlSet\Control\Session Manager",
        )
    }
    pub fn decode(b: &[u8]) -> Vec<(String, String)> {
        let units: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        // Empty targets mean "delete", so empty strings are data and not terminators.
        let rows: Vec<String> = units
            .split(|c| *c == 0)
            .map(String::from_utf16_lossy)
            .collect();
        rows.chunks(2)
            .filter(|c| c.len() == 2 && !c[0].is_empty())
            .map(|c| (c[0].clone(), c[1].clone()))
            .collect()
    }
    pub fn encode(v: &[(String, String)]) -> Vec<u8> {
        let mut b: Vec<u8> = v
            .iter()
            .flat_map(|(a, b)| [reg::encode(a), reg::encode(b)])
            .flatten()
            .collect();
        b.extend([0, 0]);
        b
    }
    pub fn list(scope: &Scope) -> Vec<(String, String)> {
        scope
            .open(&key(), KEY_READ)
            .and_then(|k| reg::get(&k, NAME))
            .map(|r| decode(&r.1))
            .unwrap_or_default()
    }
    fn nt(p: &Path) -> String {
        format!(r"\??\{}", p.display())
    }
    fn same(pair: &(String, String), from: &Path, to: &Path) -> bool {
        // Windows 11 26100 also emits *1 before both NT paths.
        let source = pair.0.strip_prefix("*1").unwrap_or(&pair.0);
        let target = pair.1.strip_prefix("*1").unwrap_or(&pair.1);
        source.eq_ignore_ascii_case(&nt(from))
            && target
                .strip_prefix('!')
                .unwrap_or(target)
                .eq_ignore_ascii_case(&nt(to))
    }
    pub fn queued(scope: &Scope, from: &Path, to: &Path) -> bool {
        list(scope).iter().any(|p| same(p, from, to))
    }
    /// Queues a move into quarantine, which keeps the file recoverable after the restart.
    pub fn schedule(scope: &Scope, from: &Path, to: &Path) -> io::Result<()> {
        if scope.is_fixture() {
            let mut v = list(scope);
            v.push((nt(from), nt(to)));
            return reg::put(&scope.create(&key())?, NAME, &(7, encode(&v)));
        }
        if unsafe {
            MoveFileExW(
                wide(&from.to_string_lossy()).as_ptr(),
                wide(&to.to_string_lossy()).as_ptr(),
                MOVEFILE_DELAY_UNTIL_REBOOT,
            )
        } == 0
        {
            return Err(last());
        }
        if !queued(scope, from, to) {
            return Err(fail("Windows did not record the restart operation"));
        }
        Ok(())
    }
    /// Removes only the exact pair Sakjo queued and keeps every other entry in order.
    pub fn cancel(scope: &Scope, from: &Path, to: &Path) -> io::Result<()> {
        let k = scope.open(&key(), KEY_READ | KEY_SET_VALUE)?;
        let mut v = decode(&reg::get(&k, NAME)?.1);
        let Some(i) = v.iter().position(|p| same(p, from, to)) else {
            return Ok(());
        };
        v.remove(i);
        if v.is_empty() {
            k.delete_value(NAME)
        } else {
            reg::put(&k, NAME, &(7, encode(&v)))
        }
    }
    #[test]
    fn pairs() {
        let v = vec![
            (r"\??\C:\a".to_owned(), String::new()),
            (r"\??\C:\b".into(), r"!\??\C:\c".into()),
            (r"\??\C:\d".into(), String::new()),
        ];
        assert_eq!(decode(&encode(&v)), v);
        let tagged = (r"*1\??\C:\b".into(), r"*1\??\C:\c".into());
        assert!(same(&tagged, Path::new(r"C:\b"), Path::new(r"C:\c")));
        assert!(!same(&tagged, Path::new(r"C:\b"), Path::new(r"C:\d")));
        assert!(same(&v[1], Path::new(r"c:\B"), Path::new(r"C:\c")));
        assert!(!same(&v[0], Path::new(r"C:\a"), Path::new(r"C:\c")));
    }
}
/// Tells running programs that environment variables changed.
pub fn announce() {
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            wide("Environment").as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1000,
            null_mut(),
        );
    }
}

#[cfg(test)]
#[derive(Default)]
pub struct FakeServices {
    pub rows: std::sync::Mutex<Vec<Service>>,
    /// Names that refuse to stop.
    pub stuck: std::sync::Mutex<Vec<String>>,
}
#[cfg(test)]
impl Services for FakeServices {
    fn list(&self) -> Vec<ServiceRef> {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .map(|s| ServiceRef {
                name: s.name.clone(),
                image: s.image.clone(),
                kind: s.kind,
                library: String::new(),
            })
            .collect()
    }
    fn snapshot(&self, name: &str) -> io::Result<Service> {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.name == name)
            .cloned()
            .ok_or(io::ErrorKind::NotFound.into())
    }
    fn exists(&self, name: &str) -> io::Result<bool> {
        Ok(self.rows.lock().unwrap().iter().any(|s| s.name == name))
    }
    fn remove(&self, s: &Service) -> io::Result<bool> {
        if self.stuck.lock().unwrap().contains(&s.name) {
            return Err(fail("Service did not stop within 20 seconds"));
        }
        self.rows.lock().unwrap().retain(|x| x.name != s.name);
        Ok(false)
    }
    fn create(&self, s: &Service) -> io::Result<()> {
        if self.exists(&s.name)? {
            return Err(os(ERROR_SERVICE_EXISTS));
        }
        self.rows.lock().unwrap().push(s.clone());
        Ok(())
    }
}
#[cfg(test)]
#[derive(Default)]
pub struct FakeTasks {
    pub rows: std::sync::Mutex<Vec<Task>>,
}
#[cfg(test)]
impl Tasks for FakeTasks {
    fn list(&self) -> io::Result<Vec<Task>> {
        Ok(self.rows.lock().unwrap().clone())
    }
    fn exists(&self, path: &str) -> io::Result<bool> {
        Ok(self.rows.lock().unwrap().iter().any(|t| t.path == path))
    }
    fn remove(&self, t: &Task) -> io::Result<()> {
        self.rows.lock().unwrap().retain(|x| x.path != t.path);
        Ok(())
    }
    fn create(&self, t: &Task) -> io::Result<()> {
        self.rows.lock().unwrap().push(t.clone());
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// Read-only against the real service manager.
    #[test]
    fn service_configuration() -> io::Result<()> {
        let s = Scm.snapshot("Schedule")?;
        assert!(s.running && !s.image.is_empty() && !s.display.is_empty());
        assert!(!s.description.is_empty() && !s.depends.is_empty());
        assert!(s.restorable().is_err(), "shared svchost service");
        assert!(!Scm.exists("SakjoFixture-none")?);
        Ok(())
    }
    /// A real, disabled, per-user task that never runs.
    #[test]
    fn scheduler_round_trip() -> io::Result<()> {
        use com::*;
        let path = format!(
            r"\SakjoFixture-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        );
        let xml = r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task"><RegistrationInfo><Description>Sakjo disposable fixture</Description></RegistrationInfo><Principals><Principal id="A"><LogonType>InteractiveToken</LogonType></Principal></Principals><Settings><Enabled>false</Enabled></Settings><Actions Context="A"><Exec><Command>C:\SakjoFixture\none.exe</Command><Arguments>--never</Arguments></Exec></Actions></Task>"#;
        struct Clean(String);
        impl Drop for Clean {
            fn drop(&mut self) {
                if let Ok(s) = Scheduler::connect() {
                    unsafe {
                        if let Ok(f) = s.GetFolder(&BSTR::from("\\")) {
                            let _ = f.DeleteTask(&BSTR::from(&self.0), 0);
                        }
                    }
                }
            }
        }
        let _clean = Clean(path.clone());
        let none = VARIANT::default();
        unsafe {
            Scheduler::connect()?
                .GetFolder(&BSTR::from("\\"))
                .map_err(hr)?
                .RegisterTask(
                    &BSTR::from(&path),
                    &BSTR::from(xml),
                    2,
                    &none,
                    &none,
                    TASK_LOGON_INTERACTIVE_TOKEN,
                    &none,
                )
                .map_err(hr)?;
        }
        let find = || -> io::Result<Task> {
            Scheduler
                .list()?
                .into_iter()
                .find(|t| t.path == path)
                .ok_or(io::ErrorKind::NotFound.into())
        };
        let before = find()?;
        assert_eq!(before.commands, [r#""C:\SakjoFixture\none.exe" --never"#]);
        let mut stale = before.clone();
        stale.commands[0].push('x');
        assert!(Scheduler.remove(&stale).is_err());
        Scheduler.remove(&before)?;
        assert!(!Scheduler.exists(&path)?);
        Scheduler.create(&before)?;
        let after = find()?;
        assert_eq!(after.commands, before.commands);
        assert_eq!(after.xml, before.xml);
        assert!(
            Scheduler.create(&before).is_err(),
            "never replaces an existing task"
        );
        Ok(())
    }
}
