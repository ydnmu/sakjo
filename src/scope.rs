//! Where Sakjo may look and act. Fixtures substitute every root, so the same engine code
//! runs against disposable folders and registry branches.
use super::*;
use std::{collections::HashMap, io, sync::Arc};
use system::{Services, Tasks};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Hive {
    User,
    Machine,
}
/// A registry key below a hive, with an explicit WOW64 view.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Loc {
    pub hive: Hive,
    pub view: u8,
    pub path: String,
}
impl Loc {
    pub fn new(hive: Hive, view: u8, path: impl Into<String>) -> Self {
        Self {
            hive,
            view,
            path: path.into(),
        }
    }
    pub fn child(&self, name: &str) -> Self {
        Self::new(self.hive, self.view, format!(r"{}\{name}", self.path))
    }
    pub fn split(&self) -> Option<(Self, &str)> {
        let (parent, leaf) = self.path.rsplit_once('\\')?;
        Some((Self::new(self.hive, self.view, parent), leaf))
    }
    pub fn label(&self) -> String {
        format!(
            "{}{}\\{}",
            if self.hive == Hive::User {
                "HKCU"
            } else {
                "HKLM"
            },
            if self.view == 32 { " (32-bit)" } else { "" },
            self.path
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// Program folders. A child is an installation or a vendor folder.
    Programs,
    /// Application data. A child is a product or a vendor folder.
    Data,
}
#[derive(Clone)]
pub struct Folder {
    pub path: PathBuf,
    pub base: Base,
    pub machine: bool,
}
/// Slow system lists, read once while many products are compared. Never used for removal,
/// which always looks at the current state.
#[derive(Default)]
pub struct Memo {
    lists: std::sync::Mutex<HashMap<String, Arc<dyn std::any::Any + Send + Sync>>>,
}
#[derive(Clone)]
pub struct Scope {
    memo: Option<Arc<Memo>>,
    pub folders: Vec<Folder>,
    /// Start menu, desktop and startup folders that can hold shortcuts.
    pub links: Vec<Folder>,
    /// Folders that are never a removal target themselves, nor is any ancestor of them.
    pub guard: Vec<PathBuf>,
    /// Trees Sakjo never touches.
    pub deny: Vec<PathBuf>,
    pub personal: Vec<PathBuf>,
    pub dumps: PathBuf,
    /// Registry prefix for (user, machine 64, machine 32). Empty on the real system.
    prefix: [String; 3],
    fixture: bool,
    pub store: PathBuf,
    pub machine_store: PathBuf,
    pub services: Arc<dyn Services>,
    pub tasks: Arc<dyn Tasks>,
    pub elevated: bool,
}
pub fn lower(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}
/// Case-insensitive containment on whole components.
pub fn within(p: &Path, root: &Path) -> bool {
    !root.as_os_str().is_empty() && lower(p).starts_with(lower(root))
}
pub fn elevated() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}
impl Scope {
    pub fn system() -> Self {
        let at = |s: &str| PathBuf::from(expand(s));
        let folder = |s: &str, base, machine| Folder {
            path: at(s),
            base,
            machine,
        };
        let shell = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders");
        let named = |name: &str, fallback: &str| {
            shell
                .as_ref()
                .ok()
                .and_then(|k| k.get_value::<String, _>(name).ok())
                .map(|s| at(&s))
                .filter(|p| local(p))
                .unwrap_or_else(|| at(fallback))
        };
        let mut personal: Vec<PathBuf> = [
            ("Personal", r"%USERPROFILE%\Documents"),
            ("My Pictures", r"%USERPROFILE%\Pictures"),
            ("My Music", r"%USERPROFILE%\Music"),
            ("My Video", r"%USERPROFILE%\Videos"),
            (
                "{374DE290-123F-4565-9164-39C4925E467B}",
                r"%USERPROFILE%\Downloads",
            ),
        ]
        .iter()
        .map(|(n, f)| named(n, f))
        .collect();
        personal.push(at(r"%USERPROFILE%\Documents"));
        personal.push(at(r"%USERPROFILE%\Saved Games"));
        let desktop = named("Desktop", r"%USERPROFILE%\Desktop");
        let mut folders = vec![
            folder(r"%LOCALAPPDATA%\Programs", Base::Programs, false),
            folder(r"%ProgramFiles%", Base::Programs, true),
            folder(r"%ProgramFiles(x86)%", Base::Programs, true),
            folder(r"%LOCALAPPDATA%", Base::Data, false),
            folder(r"%APPDATA%", Base::Data, false),
            folder(r"%USERPROFILE%\AppData\LocalLow", Base::Data, false),
            folder(r"%ProgramData%", Base::Data, true),
        ];
        folders.retain(|f| local(&f.path));
        let links = vec![
            folder(
                r"%APPDATA%\Microsoft\Windows\Start Menu\Programs",
                Base::Data,
                false,
            ),
            folder(
                r"%APPDATA%\Microsoft\Internet Explorer\Quick Launch",
                Base::Data,
                false,
            ),
            Folder {
                path: desktop.clone(),
                base: Base::Data,
                machine: false,
            },
            folder(
                r"%ProgramData%\Microsoft\Windows\Start Menu\Programs",
                Base::Data,
                true,
            ),
            folder(r"%PUBLIC%\Desktop", Base::Data, true),
        ];
        let mut guard: Vec<PathBuf> = folders
            .iter()
            .chain(&links)
            .map(|f| f.path.clone())
            .collect();
        guard.extend(personal.iter().cloned());
        guard.extend(
            [
                "%USERPROFILE%",
                r"%USERPROFILE%\AppData",
                "%SystemRoot%",
                "%PUBLIC%",
                "%TEMP%",
                r"%CommonProgramFiles%",
                r"%CommonProgramFiles(x86)%",
                r"%ProgramData%\Package Cache",
                r"%ProgramFiles(x86)%\InstallShield Installation Information",
                r"%LOCALAPPDATA%\Packages",
                r"%USERPROFILE%\PortableApps",
                r"%USERPROFILE%\scoop\apps",
            ]
            .iter()
            .map(|s| at(s)),
        );
        guard.push(desktop);
        let deny = [
            "%SystemRoot%",
            r"%ProgramFiles%\WindowsApps",
            r"%ProgramFiles%\Windows Defender",
            r"%ProgramFiles%\Common Files",
            r"%ProgramFiles(x86)%\Common Files",
            r"%ProgramData%\Microsoft",
            r"%LOCALAPPDATA%\Microsoft",
            r"%APPDATA%\Microsoft",
            r"%LOCALAPPDATA%\Packages",
            r"%LOCALAPPDATA%\SakjoUninstaller",
            r"%ProgramData%\SakjoUninstaller",
        ]
        .iter()
        .map(|s| at(s))
        .collect();
        Self {
            folders,
            links,
            guard,
            deny,
            personal,
            dumps: at(r"%LOCALAPPDATA%\CrashDumps"),
            memo: None,
            prefix: Default::default(),
            fixture: false,
            store: data().join("transactions"),
            machine_store: at(r"%ProgramData%\SakjoUninstaller").join("transactions"),
            services: Arc::new(system::Scm),
            tasks: Arc::new(system::Scheduler),
            elevated: elevated(),
        }
    }
    /// The same scope with system lists kept in memory. Only for read-only comparisons.
    pub fn caching(mut self) -> Self {
        self.memo = Some(Default::default());
        self
    }
    pub(crate) fn is_batch(&self) -> bool {
        self.memo.is_some()
    }
    /// Distinguishes entries that are only shared while batching.
    pub(crate) fn batch<'a>(&self, own: &'a str) -> &'a str {
        if self.is_batch() { "" } else { own }
    }
    pub(crate) fn once<T: Send + Sync + 'static>(
        &self,
        key: &str,
        read: impl FnOnce() -> T,
    ) -> Arc<T> {
        let Some(m) = &self.memo else {
            return Arc::new(read());
        };
        // Held while reading, so parallel comparisons do not repeat the work.
        let mut lists = m.lists.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = lists.get(key) {
            return v.clone().downcast().expect("one type per key");
        }
        let v = Arc::new(read());
        lists.insert(key.into(), v.clone());
        v
    }
    fn address(&self, loc: &Loc) -> (winreg::HKEY, String, u32) {
        let index = match (loc.hive, loc.view) {
            (Hive::User, _) => 0,
            (_, 32) => 2,
            _ => 1,
        };
        let path = if self.prefix[index].is_empty() {
            loc.path.clone()
        } else {
            format!(r"{}\{}", self.prefix[index], loc.path)
        };
        let hive = if self.fixture || loc.hive == Hive::User {
            HKEY_CURRENT_USER
        } else {
            HKEY_LOCAL_MACHINE
        };
        let view = if self.fixture || loc.view != 32 {
            KEY_WOW64_64KEY
        } else {
            KEY_WOW64_32KEY
        };
        (hive, path, view)
    }
    /// Opens the key itself, never the target of a registry link.
    pub fn open(&self, loc: &Loc, access: u32) -> io::Result<RegKey> {
        let (hive, path, view) = self.address(loc);
        RegKey::predef(hive).open_subkey_with_options_flags(
            path,
            REG_OPTION_OPEN_LINK,
            access | view,
        )
    }
    pub fn create(&self, loc: &Loc) -> io::Result<RegKey> {
        let (hive, path, view) = self.address(loc);
        RegKey::predef(hive)
            .create_subkey_with_flags(path, KEY_READ | KEY_WRITE | view)
            .map(|x| x.0)
    }
    pub fn erase(&self, loc: &Loc) -> io::Result<()> {
        let (hive, path, view) = self.address(loc);
        RegKey::predef(hive).delete_subkey_with_flags(path, view)
    }
    pub fn views(&self) -> [(Hive, u8); 3] {
        [(Hive::User, 64), (Hive::Machine, 64), (Hive::Machine, 32)]
    }
    pub fn is_machine(&self, p: &Path) -> bool {
        self.folders
            .iter()
            .chain(&self.links)
            .filter(|f| within(p, &f.path))
            .max_by_key(|f| f.path.components().count())
            // An unknown location, for example another drive, is probed for write access.
            .map_or_else(|| !writable(p), |f| f.machine)
    }
    /// Why a folder can never be removed as a whole, whatever the evidence says.
    pub fn refuse(&self, p: &Path) -> Option<&'static str> {
        if !local(p)
            || p.components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Some("Not a local absolute path");
        }
        if p.components().count() < 4 && !self.fixture {
            return Some("Too close to the drive root");
        }
        if self.guard.iter().any(|g| within(g, p)) {
            return Some("Shared system or profile folder");
        }
        if self.deny.iter().any(|d| within(p, d)) {
            return Some("Protected Windows location");
        }
        if self.personal.iter().any(|d| within(p, d)) {
            return Some("Personal folder");
        }
        if !disk::plain(p) {
            return Some("Redirected through a link or unavailable");
        }
        None
    }
    pub fn store_for(&self, machine: bool) -> &Path {
        if machine {
            &self.machine_store
        } else {
            &self.store
        }
    }
}
fn writable(p: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::*;
    let mut at = Some(p);
    while let Some(d) = at {
        if d.is_dir() {
            return fs::OpenOptions::new()
                .access_mode(FILE_ADD_FILE | FILE_DELETE_CHILD)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(d)
                .is_ok();
        }
        at = d.parent()
    }
    false
}
#[cfg(test)]
impl Scope {
    /// Every root below one temporary folder and one HKCU\Software\SakjoFixture-* branch.
    pub fn fixture(root: &Path, branch: &str) -> Self {
        assert!(branch.starts_with(r"Software\SakjoFixture-"));
        let folder = |s: &str, base, machine| Folder {
            path: root.join(s),
            base,
            machine,
        };
        let folders = vec![
            folder(r"Local\Programs", Base::Programs, false),
            folder("Program Files", Base::Programs, true),
            folder("Local", Base::Data, false),
            folder("Roaming", Base::Data, false),
            folder("ProgramData", Base::Data, true),
        ];
        let links = vec![
            folder("Start", Base::Data, false),
            folder("Desktop", Base::Data, false),
        ];
        let personal = vec![root.join("Documents")];
        for p in folders
            .iter()
            .chain(&links)
            .map(|f| &f.path)
            .chain(&personal)
        {
            fs::create_dir_all(p).unwrap()
        }
        let mut guard: Vec<_> = folders
            .iter()
            .chain(&links)
            .map(|f| f.path.clone())
            .collect();
        guard.extend(personal.iter().cloned());
        guard.push(root.join(r"Program Files\Common Files"));
        Self {
            folders,
            links,
            guard,
            deny: vec![
                root.join("Windows"),
                root.join(r"Program Files\Common Files"),
                root.join("Store"),
            ],
            personal,
            dumps: root.join(r"Local\CrashDumps"),
            memo: None,
            prefix: ["HKCU", "HKLM64", "HKLM32"].map(|s| format!(r"{branch}\{s}")),
            fixture: true,
            store: root.join(r"Store\user"),
            machine_store: root.join(r"Store\machine"),
            services: Arc::new(system::FakeServices::default()),
            tasks: Arc::new(system::FakeTasks::default()),
            elevated: false,
        }
    }
    pub fn is_fixture(&self) -> bool {
        self.fixture
    }
}
#[cfg(not(test))]
impl Scope {
    pub fn is_fixture(&self) -> bool {
        false
    }
}
#[test]
fn containment() {
    assert!(within(
        Path::new(r"C:\Apps\Acme\a.exe"),
        Path::new(r"c:\apps\ACME")
    ));
    assert!(!within(
        Path::new(r"C:\Apps\Acme2\a.exe"),
        Path::new(r"C:\Apps\Acme")
    ));
    let s = Scope::system();
    for p in [
        "%ProgramFiles%",
        "%USERPROFILE%",
        "%LOCALAPPDATA%",
        "%SystemRoot%",
        r"%SystemRoot%\System32",
        r"%ProgramFiles%\Common Files\System",
        r"%USERPROFILE%\Documents",
        "C:\\",
        r"C:\Users",
    ] {
        assert!(s.refuse(Path::new(&expand(p))).is_some(), "{p}")
    }
}
