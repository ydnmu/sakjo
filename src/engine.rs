//! Journaled, reversible operations.
//!
//! The complete intent is flushed to disk before the first change. Recovery never trusts the
//! journal about progress: it looks at each resource and decides from what is really there.
//! Kernel registry transactions are not used, because they are unavailable on virtualised
//! or redirected user profiles (ERROR_RM_NOT_ACTIVE).
use super::*;
use scope::{Loc, Scope};
use std::{
    io::{self, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
};
use system::{Process, Service, Task, reboot};
use windows_sys::Win32::Storage::FileSystem::*;

fn fail(s: impl Into<String>) -> io::Error {
    io::Error::other(s.into())
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    pub path: PathBuf,
    pub id: disk::Identity,
    pub len: u64,
    pub modified: u64,
    pub allocated: u64,
    /// Number of names of this file, all of which belong to the same plan.
    pub links: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Stop(Process),
    Service(Box<Service>),
    Task(Task),
    Value(Loc, String, reg::Raw),
    /// Removes one entry from a semicolon-separated variable. Keeps the full old value.
    Segment(Loc, String, String, reg::Raw),
    Key(Loc, reg::Tree),
    File(Moved),
    /// Removed only while empty. Holds the attributes for restoration.
    Dir(PathBuf, u32),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    Applied,
    /// The resource is neither in its original nor in its removed form.
    Conflict,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transaction {
    pub version: u32,
    pub id: String,
    pub time: u64,
    pub name: String,
    pub app: App,
    pub mode: String,
    pub machine: bool,
    pub ops: Vec<Op>,
}
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub id: String,
    pub done: usize,
    pub failed: Vec<(String, String)>,
    pub reboot: Vec<String>,
    pub irreversible: usize,
    pub bytes: u64,
}
impl Report {
    pub fn text(&self) -> String {
        let mut s = format!("{} operations completed.", self.done);
        if self.irreversible > 0 {
            s.push_str(&format!(
                " {} closed processes cannot be restored.",
                self.irreversible
            ))
        }
        if !self.reboot.is_empty() {
            s.push_str(&format!(
                "\n{} finish after Windows restarts:",
                self.reboot.len()
            ));
            for r in self.reboot.iter().take(20) {
                s.push_str(&format!("\n  {r}"))
            }
        }
        if !self.failed.is_empty() {
            s.push_str(&format!("\n{} not completed:", self.failed.len()));
            for (r, e) in self.failed.iter().take(40) {
                s.push_str(&format!("\n  {r}\n     {e}"))
            }
        }
        s
    }
    pub fn absorb(&mut self, o: Report) {
        self.done += o.done;
        self.failed.extend(o.failed);
        self.reboot.extend(o.reboot);
        self.irreversible += o.irreversible;
        self.bytes += o.bytes
    }
}
impl Op {
    pub fn label(&self) -> String {
        match self {
            Op::Stop(p) => format!("Close {} (PID {})", p.image.display(), p.pid),
            Op::Service(s) => format!("Service {}", s.name),
            Op::Task(t) => format!("Scheduled task {}", t.path),
            Op::Value(l, n, _) => format!("{} → {n}", l.label()),
            Op::Segment(l, n, s, _) => format!("{} → {n}: {s}", l.label()),
            Op::Key(l, _) => l.label(),
            Op::File(f) => f.path.display().to_string(),
            Op::Dir(p, _) => format!("{} (when empty)", p.display()),
        }
    }
    pub fn machine(&self, scope: &Scope) -> bool {
        match self {
            Op::Stop(p) => scope.is_machine(&p.image),
            Op::Service(_) => true,
            // The security descriptor decides who may delete. Machine-owned tasks need elevation.
            Op::Task(t) => {
                !t.xml.contains("<LogonType>InteractiveToken</LogonType>")
                    || t.xml.contains("<RunLevel>HighestAvailable</RunLevel>")
            }
            Op::Value(l, ..) | Op::Segment(l, ..) | Op::Key(l, _) => l.hive == scope::Hive::Machine,
            Op::File(f) => scope.is_machine(&f.path),
            Op::Dir(p, _) => scope.is_machine(p),
        }
    }
    pub fn bytes(&self) -> u64 {
        if let Op::File(f) = self {
            f.allocated
        } else {
            0
        }
    }
}
fn open(p: &Path, access: u32, share: u32) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(p)
}
const ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
/// Identity of a regular file. Links, offline placeholders and system files are refused.
pub fn identify(f: &fs::File, p: &Path) -> io::Result<Moved> {
    let m = f.metadata()?;
    if m.is_dir()
        || m.file_attributes()
            & (FILE_ATTRIBUTE_REPARSE_POINT
                | FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
    {
        return Err(fail("Link, cloud placeholder or special file"));
    }
    let (id, s) = disk::info(f)?;
    Ok(Moved {
        path: p.to_owned(),
        id,
        len: m.len(),
        modified: m.last_write_time(),
        allocated: s.AllocationSize.max(0) as u64,
        links: s.NumberOfLinks,
    })
}
pub fn inspect(p: &Path) -> io::Result<Moved> {
    identify(&open(p, FILE_READ_ATTRIBUTES, ALL)?, p)
}
impl Moved {
    fn same(&self, o: &Moved) -> bool {
        self.id == o.id && self.len == o.len && self.modified == o.modified
    }
}
/// Pins every parent so none can be swapped for a link while the path is in use.
fn pin(p: &Path) -> io::Result<Vec<fs::File>> {
    let mut dirs: Vec<_> = p.ancestors().skip(1).collect();
    dirs.pop(); // The drive root cannot be replaced.
    dirs.into_iter()
        .rev()
        .map(|d| {
            // Sharing is only enforced for handles with data access, hence the list right.
            let f = open(
                d,
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
            )
            .or_else(|e| {
                // Unlistable, or another program already holds it with delete access.
                if matches!(e.raw_os_error(), Some(5 | 32)) {
                    open(d, FILE_READ_ATTRIBUTES, ALL)
                } else {
                    Err(e)
                }
            })?;
            let m = f.metadata()?;
            if !m.is_dir() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(fail("A parent folder is a link"));
            }
            Ok(f)
        })
        .collect()
}
/// Parents pinned for the previous file. Neighbouring files share them.
#[derive(Default)]
struct Pins([(PathBuf, Vec<fs::File>); 2]);
impl Pins {
    fn hold(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        for (slot, p) in self.0.iter_mut().zip([from, to]) {
            let d = p.parent().unwrap_or(p);
            if slot.1.is_empty() || slot.0 != d {
                *slot = Default::default();
                *slot = (d.to_owned(), pin(p)?)
            }
        }
        Ok(())
    }
}
fn rename(f: &fs::File, to: &Path) -> io::Result<()> {
    let name = wide(to.to_str().ok_or_else(|| fail("Unsupported path"))?);
    let bytes = (name.len() - 1) * 2;
    let len = size_of::<FILE_RENAME_INFO>() + bytes;
    let mut buf = vec![0u64; len.div_ceil(8)];
    unsafe {
        let r = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        (*r).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*r).FileName).cast::<u16>(),
            name.len(),
        );
        // ReplaceIfExists stays zero: an existing destination is an error.
        if SetFileInformationByHandle(f.as_raw_handle(), FileRenameInfo, r.cast(), len as u32) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
/// Moves one verified file. Never copies and never overwrites.
fn shift(item: &Moved, from: &Path, to: &Path, pins: &mut Pins) -> io::Result<()> {
    pins.hold(from, to)?;
    let f = open(from, DELETE | FILE_READ_ATTRIBUTES, ALL)?;
    if !identify(&f, from)?.same(item) {
        return Err(fail("File changed after review"));
    }
    rename(&f, to)
}
fn volume(p: &Path) -> io::Result<u32> {
    Ok(disk::info(&open(p, FILE_READ_ATTRIBUTES, ALL)?)?.0.0)
}
/// Creates a private folder. Machine stores accept changes from administrators only.
pub(crate) fn private(p: &Path, machine: bool) -> io::Result<()> {
    if !machine {
        return fs::create_dir_all(p);
    }
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{Authorization::*, *},
    };
    let parent = p.parent().ok_or_else(|| fail("Invalid store"))?;
    if !parent.is_dir() {
        private(parent, true)?
    }
    unsafe {
        let mut sd = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide("O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)").as_ptr(),
            1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attr = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let ok = CreateDirectoryW(wide(&p.to_string_lossy()).as_ptr(), &attr);
        let e = io::Error::last_os_error();
        LocalFree(sd);
        if ok == 0 && e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e);
        }
    }
    trusted(p)
}
/// A machine store counts only if administrators own it. Anyone may create folders in ProgramData.
pub(crate) fn trusted(p: &Path) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{Authorization::*, *},
    };
    if !disk::plain(p) {
        return Err(fail("Recovery store is redirected"));
    }
    unsafe {
        let (mut owner, mut sd) = (std::ptr::null_mut(), std::ptr::null_mut());
        let code = GetNamedSecurityInfoW(
            wide(&p.to_string_lossy()).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        let ok = IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(owner, WinLocalSystemSid) != 0;
        LocalFree(sd);
        if ok {
            Ok(())
        } else {
            Err(fail("Recovery store is not owned by administrators"))
        }
    }
}
impl Transaction {
    pub fn new(scope: &Scope, app: &App, mode: &str, machine: bool, ops: Vec<Op>) -> Self {
        static SERIAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let now = std::time::UNIX_EPOCH.elapsed().unwrap();
        let _ = scope;
        Self {
            version: 1,
            id: format!(
                "{:x}-{:x}-{:x}",
                now.as_nanos(),
                std::process::id(),
                SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
            time: now.as_secs(),
            name: app.name.clone(),
            app: app.clone(),
            mode: mode.into(),
            machine,
            ops,
        }
    }
    pub fn dir(&self, scope: &Scope) -> PathBuf {
        scope.store_for(self.machine).join(&self.id)
    }
    /// Quarantine lives on the volume of the file, so every move is a rename.
    fn held(&self, scope: &Scope, i: usize) -> io::Result<PathBuf> {
        let Op::File(f) = &self.ops[i] else {
            return Err(fail("Not a file"));
        };
        let store = self.dir(scope);
        let anchor = scope.store_for(self.machine);
        let mut near = anchor;
        while !near.exists() {
            near = near.parent().ok_or_else(|| fail("Invalid store"))?
        }
        Ok(if volume(near)? == f.id.0 {
            store.join("files").join(i.to_string())
        } else {
            let drive: PathBuf = f.path.components().take(2).collect();
            drive
                .join(if self.machine {
                    "SakjoQuarantine-machine"
                } else {
                    "SakjoQuarantine"
                })
                .join(&self.id)
                .join(i.to_string())
        })
    }
    pub fn state(&self, scope: &Scope, i: usize) -> io::Result<State> {
        let gone = |r: io::Result<RegKey>| match r {
            Ok(k) => Ok(Some(k)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
        Ok(match &self.ops[i] {
            Op::Stop(p) => {
                if p.alive() {
                    State::Pending
                } else {
                    State::Applied
                }
            }
            Op::Service(s) => {
                if scope.services.exists(&s.name)? {
                    State::Pending
                } else {
                    State::Applied
                }
            }
            Op::Task(t) => {
                if scope.tasks.exists(&t.path)? {
                    State::Pending
                } else {
                    State::Applied
                }
            }
            Op::Value(l, n, raw) => match gone(scope.open(l, KEY_READ))? {
                None => State::Applied,
                Some(k) => match reg::get(&k, n) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => State::Applied,
                    Err(e) => return Err(e),
                    Ok(v) if v == *raw => State::Pending,
                    Ok(_) => State::Conflict,
                },
            },
            Op::Segment(l, n, s, _) => match gone(scope.open(l, KEY_READ))? {
                None => State::Conflict,
                Some(k) => {
                    let now = reg::text(&reg::get(&k, n)?);
                    if now.split(';').any(|x| x == s) {
                        State::Pending
                    } else {
                        State::Applied
                    }
                }
            },
            Op::Key(l, t) => match gone(scope.open(l, KEY_READ))? {
                None => State::Applied,
                Some(_) if t.matches(scope, l) => State::Pending,
                Some(_) => State::Conflict,
            },
            Op::File(f) => {
                let held = self.held(scope, i)?;
                let kept = inspect(&held).is_ok_and(|x| x.same(f));
                match (inspect(&f.path), kept) {
                    (Ok(x), false) if x.same(f) => State::Pending,
                    (Err(e), true) if e.kind() == io::ErrorKind::NotFound => State::Applied,
                    _ => State::Conflict,
                }
            }
            Op::Dir(p, _) => match p.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => State::Applied,
                Err(e) => return Err(e),
                Ok(_) => State::Pending,
            },
        })
    }
    fn apply_one(&self, scope: &Scope, i: usize, pins: &mut Pins) -> io::Result<bool> {
        if !matches!(self.ops[i], Op::File(_)) {
            *pins = Default::default()
        }
        match &self.ops[i] {
            Op::Stop(p) => p.stop()?,
            Op::Service(s) => {
                s.restorable().map_err(fail)?;
                return scope.services.remove(s);
            }
            Op::Task(t) => {
                t.restorable().map_err(fail)?;
                scope.tasks.remove(t)?
            }
            Op::Value(l, n, raw) => match self.state(scope, i)? {
                State::Applied => (),
                State::Pending => {
                    let k = scope.open(l, KEY_READ | KEY_SET_VALUE)?;
                    if reg::get(&k, n)? != *raw {
                        return Err(fail("Registry value changed after review"));
                    }
                    k.delete_value(n)?
                }
                State::Conflict => return Err(fail("Registry value changed after review")),
            },
            Op::Segment(l, n, s, before) => {
                let k = scope.open(l, KEY_READ | KEY_SET_VALUE)?;
                let now = reg::get(&k, n)?;
                if now != *before {
                    return Err(fail("Environment variable changed after review"));
                }
                let kept: Vec<_> = reg::text(&now)
                    .split(';')
                    .filter(|x| x != s)
                    .map(String::from)
                    .collect();
                reg::put(&k, n, &(now.0, reg::encode(&kept.join(";"))))?;
                if !scope.is_fixture() {
                    system::announce()
                }
            }
            Op::Key(l, t) => t.remove(scope, l)?,
            Op::File(f) => {
                let to = self.held(scope, i)?;
                match shift(f, &f.path, &to, pins) {
                    Err(e) if e.raw_os_error() == Some(32) => {
                        // Only protected program folders qualify: the path must not be
                        // replaceable by an ordinary user before the restart.
                        if self.machine
                            && scope.folders.iter().any(|d| {
                                d.machine
                                    && d.base == scope::Base::Programs
                                    && scope::within(&f.path, &d.path)
                            })
                        {
                            reboot::schedule(scope, &f.path, &to)?;
                            return Ok(true);
                        }
                        return Err(locks::explain(&f.path, e));
                    }
                    r => r?,
                }
            }
            Op::Dir(p, attributes) => {
                if attributes & FILE_ATTRIBUTE_READONLY != 0 && fs::read_dir(p)?.next().is_none() {
                    unsafe {
                        SetFileAttributesW(
                            wide(&p.to_string_lossy()).as_ptr(),
                            FILE_ATTRIBUTE_NORMAL,
                        );
                    }
                }
                match fs::remove_dir(p) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) if e.raw_os_error() == Some(145) => {
                        return Err(fail("Kept because it still has content"));
                    }
                    r => r?,
                }
            }
        }
        Ok(false)
    }
    fn undo_one(&self, scope: &Scope, i: usize, pins: &mut Pins) -> io::Result<()> {
        if !matches!(self.ops[i], Op::File(_)) {
            *pins = Default::default()
        }
        // The registry form of a queued move must go first, whatever the file state is.
        if let Op::File(f) = &self.ops[i]
            && self.machine
        {
            let to = self.held(scope, i)?;
            if reboot::queued(scope, &f.path, &to) {
                reboot::cancel(scope, &f.path, &to)?
            }
        }
        match &self.ops[i] {
            Op::Stop(_) => return Ok(()),
            // Restoring a tree merges, so it also completes a half-finished removal.
            Op::Key(l, t) => return t.restore(scope, l),
            _ => (),
        }
        match self.state(scope, i)? {
            State::Pending => return Ok(()),
            State::Conflict => {
                return Err(match &self.ops[i] {
                    Op::File(_) => fail("Destination is occupied or the quarantined file changed"),
                    _ => fail("A newer value exists and was kept"),
                });
            }
            State::Applied => (),
        }
        match &self.ops[i] {
            Op::Service(s) => scope.services.create(s),
            Op::Task(t) => scope.tasks.create(t),
            Op::Value(l, n, raw) => reg::put(&scope.create(l)?, n, raw),
            Op::Segment(l, n, s, before) => {
                let k = scope.open(l, KEY_READ | KEY_SET_VALUE)?;
                let now = reg::get(&k, n)?;
                let old = reg::text(before);
                let without: Vec<_> = old.split(';').filter(|x| x != s).collect();
                let now_text = reg::text(&now);
                // Untouched since removal: put the exact old value back. Otherwise append.
                if now_text == without.join(";") {
                    reg::put(&k, n, before)?
                } else {
                    let sep = if now_text.is_empty() || now_text.ends_with(';') {
                        ""
                    } else {
                        ";"
                    };
                    reg::put(&k, n, &(now.0, reg::encode(&format!("{now_text}{sep}{s}"))))?
                }
                if !scope.is_fixture() {
                    system::announce()
                }
                Ok(())
            }
            Op::File(f) => {
                if let Some(d) = f.path.parent() {
                    fs::create_dir_all(d)?
                }
                shift(f, &self.held(scope, i)?, &f.path, pins)
            }
            Op::Dir(p, attributes) => {
                fs::create_dir_all(p)?;
                let keep = attributes
                    & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM);
                if keep != 0 {
                    unsafe {
                        SetFileAttributesW(wide(&p.to_string_lossy()).as_ptr(), keep);
                    }
                }
                Ok(())
            }
            Op::Stop(_) | Op::Key(..) => unreachable!(),
        }
    }
    fn journal(&self, scope: &Scope) -> io::Result<fs::File> {
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.dir(scope).join("journal.log"))
    }
    /// Applies every operation. A failed item is reported and skipped. The registration in
    /// `last` operations is kept when anything before it failed, so the user can retry.
    pub fn apply(&self, scope: &Scope) -> io::Result<Report> {
        self.apply_until(scope, usize::MAX)
    }
    pub(crate) fn apply_until(&self, scope: &Scope, stop: usize) -> io::Result<Report> {
        if self.ops.is_empty() {
            return Err(fail("Nothing selected"));
        }
        let dir = self.dir(scope);
        let guarded = self.machine && !scope.is_fixture();
        private(scope.store_for(self.machine), guarded)?;
        private(&dir, guarded)?;
        private(&dir.join("files"), guarded)?;
        for i in 0..self.ops.len() {
            if matches!(self.ops[i], Op::File(_)) {
                let d = self.held(scope, i)?.parent().unwrap().to_owned();
                if !d.is_dir() {
                    private(&d, guarded)?
                }
            }
        }
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(dir.join("manifest.tmp"))?;
        {
            let mut w = io::BufWriter::new(&mut f);
            serde_json::to_writer(&mut w, self)?;
            w.flush()?
        }
        f.sync_all()?;
        drop(f);
        fs::rename(dir.join("manifest.tmp"), dir.join("manifest.json"))?;
        let mut log = self.journal(scope)?;
        writeln!(log, "begin")?;
        log.sync_all()?;
        let mut report = Report {
            id: self.id.clone(),
            ..Default::default()
        };
        // Files that are only waiting for a restart keep their folders for now.
        let own = own_key(&self.app);
        let mut pins = Pins::default();
        for (i, op) in self.ops.iter().enumerate() {
            if i >= stop {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if let (Op::Key(l, _), Some(own)) = (op, &own)
                && l == own
                && !report.failed.is_empty()
            {
                report.failed.push((
                    op.label(),
                    "Kept so the removal can be retried after fixing the items above".into(),
                ));
                continue;
            }
            if let Op::Dir(p, _) = op
                && report.reboot.iter().any(|r| scope::within(Path::new(r), p))
            {
                report
                    .reboot
                    .push(format!("{} stays until it is empty", p.display()));
                continue;
            }
            let r = self.apply_one(scope, i, &mut pins);
            let line = match &r {
                Ok(false) => format!("done {i}"),
                Ok(true) => format!("queued {i}"),
                Err(e) => format!("failed {i} {e}"),
            };
            writeln!(log, "{}", line.replace(['\r', '\n'], " "))?;
            match r {
                Ok(queued) => {
                    if queued {
                        report.reboot.push(op.label())
                    } else {
                        report.done += 1;
                        report.bytes += op.bytes();
                        if matches!(op, Op::Stop(_)) {
                            report.irreversible += 1
                        }
                    }
                }
                Err(_) if matches!(op, Op::Dir(..)) && self.kept(p_of(op)) => (),
                Err(e) => report.failed.push((op.label(), e.to_string())),
            }
        }
        writeln!(log, "end")?;
        log.sync_all()?;
        Ok(report)
    }
    /// A folder with preserved content is expected to stay.
    fn kept(&self, p: &Path) -> bool {
        fs::read_dir(p).is_ok_and(|mut d| d.next().is_some())
            && !self.ops.iter().any(|o| match o {
                Op::File(f) => scope::within(&f.path, p) && f.path.exists(),
                _ => false,
            })
    }
    /// Items whose removal the journal records as failed.
    fn refused(&self, scope: &Scope) -> HashSet<usize> {
        fs::read_to_string(self.dir(scope).join("journal.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.strip_prefix("failed ")?.split(' ').next()?.parse().ok())
            .collect()
    }
    pub fn undo(&self, scope: &Scope) -> io::Result<Report> {
        if self.machine && !scope.is_fixture() {
            trusted(&self.dir(scope))?
        }
        let mut log = self.journal(scope)?;
        writeln!(log, "restoring")?;
        log.sync_all()?;
        let mut report = Report {
            id: self.id.clone(),
            ..Default::default()
        };
        let refused = self.refused(scope);
        let mut pins = Pins::default();
        for i in (0..self.ops.len()).rev() {
            if matches!(self.ops[i], Op::Stop(_)) {
                report.irreversible += 1;
                continue;
            }
            // Removal refused this item, so whatever is there now was never touched.
            if refused.contains(&i)
                && matches!(self.ops[i], Op::File(_) | Op::Value(..) | Op::Segment(..))
                && !matches!(self.state(scope, i), Ok(State::Applied))
            {
                // Older versions could report a scheduled move as failed.
                // Cancel only this transaction's exact pair before marking it restored.
                if self.machine
                    && let Op::File(f) = &self.ops[i]
                {
                    let to = self.held(scope, i)?;
                    if reboot::queued(scope, &f.path, &to) {
                        reboot::cancel(scope, &f.path, &to)?;
                    }
                }
                continue;
            }
            match self.undo_one(scope, i, &mut pins) {
                Ok(()) => report.done += 1,
                Err(e) => report.failed.push((self.ops[i].label(), e.to_string())),
            }
        }
        if report.failed.is_empty() {
            writeln!(log, "restored")?;
            log.sync_all()?;
        }
        Ok(report)
    }
    /// Permanently deletes the quarantined files of this transaction. Cannot be undone.
    pub fn purge(&self, scope: &Scope) -> io::Result<u64> {
        if self.machine && !scope.is_fixture() {
            trusted(&self.dir(scope))?
        }
        let mut log = self.journal(scope)?;
        writeln!(log, "purging")?;
        log.sync_all()?;
        let mut freed = 0;
        let mut dirs = HashSet::new();
        for (i, op) in self.ops.iter().enumerate() {
            let Op::File(f) = op else { continue };
            let held = self.held(scope, i)?;
            let Ok(now) = inspect(&held) else { continue };
            if !now.same(f) {
                return Err(fail(
                    "A quarantined file changed. Nothing else was deleted.",
                ));
            }
            let mut m = fs::symlink_metadata(&held)?.permissions();
            if m.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                m.set_readonly(false);
                fs::set_permissions(&held, m)?
            }
            fs::remove_file(&held)?;
            freed += f.allocated;
            dirs.insert(held.parent().unwrap().to_owned());
        }
        for d in dirs {
            let _ = fs::remove_dir(d);
        }
        writeln!(log, "purged")?;
        log.sync_all()?;
        Ok(freed)
    }
}
fn p_of(op: &Op) -> &Path {
    match op {
        Op::Dir(p, _) => p,
        Op::File(f) => &f.path,
        _ => Path::new(""),
    }
}
/// The uninstall registration of an inventory entry.
pub fn own_key(a: &App) -> Option<Loc> {
    use scope::Hive::*;
    let (scope, key) = a.id.split_once('\\')?;
    let (hive, view) = match scope {
        "User 64" | "User 32" => (User, 64),
        "Machine 64" => (Machine, 64),
        "Machine 32" => (Machine, 32),
        _ => return None,
    };
    (!key.is_empty() && !key.contains('\\')).then(|| {
        Loc::new(
            hive,
            view,
            format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}"),
        )
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Complete,
    Interrupted,
    Restored,
    /// Restoration started but some items could not be put back.
    Partial,
    Purged,
}
pub struct Entry {
    pub tx: Transaction,
    pub status: Status,
}
/// All recorded transactions, newest first. Damaged manifests are skipped.
pub fn history(scope: &Scope) -> Vec<Entry> {
    let mut v = vec![];
    for machine in [false, true] {
        let root = scope.store_for(machine);
        if machine && !scope.is_fixture() && trusted(root).is_err() {
            continue;
        }
        for e in fs::read_dir(root).into_iter().flatten().flatten() {
            let Some(tx) = fs::read(e.path().join("manifest.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Transaction>(&b).ok())
            else {
                continue;
            };
            if tx.version != 1 || tx.machine != machine || e.file_name() != *tx.id {
                continue;
            }
            let log = fs::read(e.path().join("journal.log")).unwrap_or_default();
            let log = String::from_utf8_lossy(&log);
            let status = log
                .lines()
                .rev()
                .find_map(|l| match l {
                    "purged" | "purging" => Some(Status::Purged),
                    "restored" => Some(Status::Restored),
                    "restoring" => Some(Status::Partial),
                    "end" => Some(Status::Complete),
                    _ => None,
                })
                .unwrap_or(Status::Interrupted);
            v.push(Entry { tx, status })
        }
    }
    v.sort_by(|a, b| (b.tx.time, &b.tx.id).cmp(&(a.tx.time, &a.tx.id)));
    v
}
pub fn find(scope: &Scope, id: &str) -> io::Result<Entry> {
    history(scope)
        .into_iter()
        .find(|e| e.tx.id == id)
        .ok_or_else(|| fail("Unknown transaction"))
}
pub fn sha256(b: &[u8]) -> String {
    use windows_sys::Win32::Security::Cryptography::*;
    let mut out = [0u8; 32];
    let code = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            b.as_ptr(),
            b.len() as u32,
            out.as_mut_ptr(),
            32,
        )
    };
    assert_eq!(code, 0, "SHA-256 unavailable");
    out.iter().map(|x| format!("{x:02x}")).collect()
}
#[test]
fn hash() {
    assert_eq!(
        sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    )
}
