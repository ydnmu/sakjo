//! Disposable installations with known ground truth. Compiled only by cargo test.
//! Everything lives in one temporary folder and one HKCU\Software\SakjoFixture-* branch.
use super::*;
use detect::{Memory, Mode, Plan};
use engine::{Op, State, Status};
use installers::write_inno;
use scope::{Hive, Loc, Scope, lower};
use std::{collections::BTreeMap, sync::Arc};
use system::{FakeServices, FakeTasks, Service, Services, Task};

const CV: &str = r"Software\Microsoft\Windows\CurrentVersion";
struct Lab {
    _dir: tempfile::TempDir,
    root: PathBuf,
    branch: String,
    scope: Scope,
    services: Arc<FakeServices>,
    tasks: Arc<FakeTasks>,
    apps: Vec<App>,
    owned: HashSet<String>,
    foreign: HashSet<String>,
}
impl Drop for Lab {
    fn drop(&mut self) {
        assert!(self.branch.starts_with(r"Software\SakjoFixture-lab-"));
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&self.branch);
    }
}
fn file_id(p: &Path) -> String {
    lower(p).display().to_string()
}
impl Lab {
    fn new() -> Self {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = tempfile::Builder::new()
            .prefix("sakjo-lab-")
            .tempdir()
            .unwrap();
        // Temporary paths may use 8.3 names. The engine compares real ones.
        let root = PathBuf::from(
            dir.path()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .trim_start_matches(r"\\?\"),
        );
        let branch = format!(
            r"Software\SakjoFixture-lab-{}-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(&branch)
            .unwrap();
        let mut scope = Scope::fixture(&root, &branch);
        let (services, tasks) = (
            Arc::new(FakeServices::default()),
            Arc::new(FakeTasks::default()),
        );
        scope.services = services.clone();
        scope.tasks = tasks.clone();
        Self {
            _dir: dir,
            root,
            branch,
            scope,
            services,
            tasks,
            apps: vec![],
            owned: HashSet::new(),
            foreign: HashSet::new(),
        }
    }
    fn at(&self, s: &str) -> PathBuf {
        self.root.join(s)
    }
    fn write(&self, s: &str, b: &[u8]) -> PathBuf {
        let p = self.at(s);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b).unwrap();
        p
    }
    /// A file that belongs to the product under test.
    fn own(&mut self, s: &str) -> PathBuf {
        let p = self.write(s, s.as_bytes());
        self.owned.insert(file_id(&p));
        p
    }
    /// A file that must survive.
    fn other(&mut self, s: &str) -> PathBuf {
        let p = self.write(s, s.as_bytes());
        self.foreign.insert(file_id(&p));
        p
    }
    /// Existed long before the installation.
    fn ancient(&mut self, s: &str) -> PathBuf {
        let p = self.other(s);
        set_time(&p, 0);
        p
    }
    /// A real program with a version resource.
    fn image(&self, s: &str, product: &str, company: &str) -> PathBuf {
        let p = self.at(s);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::copy(expand(r"%SystemRoot%\System32\where.exe"), &p).unwrap();
        stamp(&p, product, company);
        p
    }
    fn own_image(&mut self, s: &str, product: &str, company: &str) -> PathBuf {
        let p = self.image(s, product, company);
        self.owned.insert(file_id(&p));
        p
    }
    fn value(&self, l: &Loc, name: &str, v: &str) -> String {
        self.scope.create(l).unwrap().set_value(name, &v).unwrap();
        format!("{} → {name}", l.label())
    }
    fn own_value(&mut self, l: &Loc, name: &str, v: &str) {
        let s = self.value(l, name, v);
        self.owned.insert(s);
    }
    fn other_value(&mut self, l: &Loc, name: &str, v: &str) {
        let s = self.value(l, name, v);
        self.foreign.insert(s);
    }
    fn own_key(&mut self, l: &Loc, sub: &str, v: &str) {
        let at = if sub.is_empty() {
            l.clone()
        } else {
            l.child(sub)
        };
        self.value(&at, "", v);
        self.owned.insert(l.label());
    }
    fn other_key(&mut self, l: &Loc, sub: &str, v: &str) {
        let at = if sub.is_empty() {
            l.clone()
        } else {
            l.child(sub)
        };
        self.value(&at, "", v);
        self.foreign.insert(l.label());
    }
    fn link(&self, s: &str, target: &Path) -> PathBuf {
        use windows::{
            Win32::{System::Com::*, UI::Shell::*},
            core::{HSTRING, Interface},
        };
        let p = self.at(s);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        init_runtime().unwrap();
        unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            l.SetPath(&HSTRING::from(target.as_os_str())).unwrap();
            l.cast::<IPersistFile>()
                .unwrap()
                .Save(&HSTRING::from(p.as_os_str()), true)
                .unwrap();
        }
        p
    }
    fn app(&mut self, id: &str, name: &str, publisher: &str, dir: &str, exe: &str) -> App {
        let mut a = App {
            id: id.into(),
            name: name.into(),
            publisher: publisher.into(),
            version: "1.0".into(),
            dir: if dir.is_empty() {
                String::new()
            } else {
                self.at(dir).display().to_string()
            },
            icon: self.at(exe).display().to_string(),
            command: format!(
                "\"{}\"",
                self.at(exe).with_file_name("uninstall.exe").display()
            ),
            kind: "EXE".into(),
            ..Default::default()
        };
        a.index();
        let k = self.scope.create(&engine::own_key(&a).unwrap()).unwrap();
        k.set_value("DisplayName", &a.name).unwrap();
        k.set_value("InstallLocation", &a.dir).unwrap();
        self.apps.push(a.clone());
        a
    }
    /// Removes the registration, as a vendor uninstaller would.
    fn unregister(&mut self, a: &App) {
        self.scope.erase(&engine::own_key(a).unwrap()).unwrap();
        self.apps.retain(|b| b.id != a.id)
    }
    fn service(&self, name: &str, image: &str) -> Service {
        let s = Service {
            name: name.into(),
            display: name.into(),
            image: image.into(),
            kind: 0x10,
            start: 2,
            account: "LocalSystem".into(),
            running: true,
            ..Default::default()
        };
        self.services.rows.lock().unwrap().push(s.clone());
        s
    }
    fn task(&self, path: &str, commands: &[String]) {
        self.tasks.rows.lock().unwrap().push(Task {
            path: path.into(),
            xml: "<LogonType>InteractiveToken</LogonType>".into(),
            logon: 3,
            commands: commands.to_vec(),
            ..Default::default()
        })
    }
    fn scan(&self, a: &App, m: &Memory, mode: Mode) -> Plan {
        detect::scan(&self.scope, a, &self.apps, m, mode, true).unwrap()
    }
    fn remember(&self, a: &App) -> Memory {
        detect::remember(&self.scope, a, &self.apps)
    }
    /// Complete observable state: files, attributes, registry, services and tasks.
    fn state(&self) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        let mut todo = vec![self.root.clone()];
        while let Some(d) = todo.pop() {
            for e in fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p == self.root.join("Store") {
                    continue;
                }
                let t = e.file_type().unwrap();
                if t.is_symlink() {
                    m.insert(file_id(&p), "link".into());
                } else if t.is_dir() {
                    m.insert(file_id(&p), "dir".into());
                    todo.push(p)
                } else {
                    m.insert(
                        file_id(&p),
                        engine::sha256(&fs::read(&p).unwrap_or_default()),
                    );
                }
            }
        }
        let k = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(&self.branch)
            .unwrap();
        fn dump(k: &RegKey, at: String, m: &mut BTreeMap<String, String>) {
            for (n, v) in k.enum_values().flatten() {
                m.insert(format!("{at}→{n}"), format!("{:?}{:?}", v.vtype, v.bytes));
            }
            for n in k.enum_keys().flatten() {
                m.insert(format!(r"{at}\{n}"), "key".into());
                dump(&k.open_subkey(&n).unwrap(), format!(r"{at}\{n}"), m)
            }
        }
        dump(&k, "REG".into(), &mut m);
        for s in self.services.rows.lock().unwrap().iter() {
            m.insert(format!("service {}", s.name), format!("{s:?}"));
        }
        for t in self.tasks.rows.lock().unwrap().iter() {
            m.insert(format!("task {}", t.path), format!("{t:?}"));
        }
        m
    }
}
/// Writes a minimal version resource.
fn stamp(p: &Path, product: &str, company: &str) {
    use windows_sys::Win32::System::LibraryLoader::*;
    fn block(key: &str, value: &[u8], value_len: u16, text: u16, children: &[Vec<u8>]) -> Vec<u8> {
        let pad = |b: &mut Vec<u8>| {
            while !b.len().is_multiple_of(4) {
                b.push(0)
            }
        };
        let mut b = vec![0u8; 6];
        b.extend(reg::encode(key));
        pad(&mut b);
        b.extend(value);
        for c in children {
            pad(&mut b);
            b.extend(c)
        }
        let n = b.len() as u16;
        b[0..2].copy_from_slice(&n.to_le_bytes());
        b[2..4].copy_from_slice(&value_len.to_le_bytes());
        b[4..6].copy_from_slice(&text.to_le_bytes());
        b
    }
    let s = |k: &str, v: &str| {
        block(
            k,
            &reg::encode(v),
            v.encode_utf16().count() as u16 + 1,
            1,
            &[],
        )
    };
    let mut fixed = vec![0u8; 52];
    fixed[0..4].copy_from_slice(&0xfeef04bdu32.to_le_bytes());
    fixed[4..8].copy_from_slice(&0x10000u32.to_le_bytes());
    let table = block(
        "040904b0",
        &[],
        0,
        1,
        &[s("CompanyName", company), s("ProductName", product)],
    );
    let data = block(
        "VS_VERSION_INFO",
        &fixed,
        52,
        0,
        &[
            block("StringFileInfo", &[], 0, 1, &[table]),
            block(
                "VarFileInfo",
                &[],
                0,
                1,
                &[block("Translation", &[9, 4, 0xb0, 4], 4, 0, &[])],
            ),
        ],
    );
    unsafe {
        let h = BeginUpdateResourceW(wide(&p.to_string_lossy()).as_ptr(), 1);
        assert!(!h.is_null());
        assert_ne!(
            UpdateResourceW(
                h,
                16 as *const u16,
                std::ptr::without_provenance(1),
                0x409,
                data.as_ptr().cast(),
                data.len() as u32
            ),
            0
        );
        assert_ne!(EndUpdateResourceW(h, 0), 0);
    }
    assert_eq!(installers::image(p).product, product);
}
fn ids(plan: &Plan, only: bool) -> HashSet<String> {
    plan.candidates
        .iter()
        .filter(|c| !only || c.recommended())
        .flat_map(|c| &c.ops)
        .filter_map(|o| match o {
            Op::File(f) => Some(file_id(&f.path)),
            Op::Dir(..) | Op::Stop(_) => None,
            o => Some(o.label()),
        })
        .collect()
}
#[derive(Default, Clone, Copy, Debug)]
struct Score {
    tp: usize,
    fp: usize,
    miss: usize,
    keep: usize,
}
impl Score {
    fn add(&mut self, o: Score) {
        self.tp += o.tp;
        self.fp += o.fp;
        self.miss += o.miss;
        self.keep += o.keep
    }
    fn text(&self) -> String {
        format!(
            "TP {:3} FP {:2} FN {:2} TN {:3} precision {:5.1}% recall {:5.1}%",
            self.tp,
            self.fp,
            self.miss,
            self.keep,
            100. * self.tp as f64 / (self.tp + self.fp).max(1) as f64,
            100. * self.tp as f64 / (self.tp + self.miss).max(1) as f64
        )
    }
}
impl Lab {
    /// Anything proposed that is not on the owned list counts as a false positive, including
    /// resources the fixture forgot to declare.
    fn score(&self, plan: &Plan, only: bool) -> (Score, Vec<String>, Vec<String>) {
        let have = ids(plan, only);
        let own = plan.app.clone();
        let registration = engine::own_key(&own).map(|l| l.label()).unwrap_or_default();
        let mut owned = self.owned.clone();
        if plan.mode == Mode::Force {
            owned.insert(registration);
        }
        let wrong: Vec<_> = have.difference(&owned).cloned().collect();
        let missed: Vec<_> = owned.difference(&have).cloned().collect();
        (
            Score {
                tp: have.intersection(&owned).count(),
                fp: wrong.len(),
                miss: missed.len(),
                keep: self.foreign.difference(&have).count(),
            },
            wrong,
            missed,
        )
    }
}
fn user(path: &str) -> Loc {
    Loc::new(Hive::User, 64, path)
}
fn machine(path: &str) -> Loc {
    Loc::new(Hive::Machine, 64, path)
}
type Case = (&'static str, Lab, App, Memory, Mode);

/// Per-user product without any installer record, already uninstalled by its vendor.
fn conventional() -> Case {
    let mut l = Lab::new();
    let exe = l.own_image(
        r"Local\Programs\Acme Editor\editor.exe",
        "Acme Editor",
        "Acme Inc.",
    );
    let a = l.app(
        r"User 64\AcmeEditor",
        "Acme Editor",
        "Acme Inc.",
        r"Local\Programs\Acme Editor",
        r"Local\Programs\Acme Editor\editor.exe",
    );
    l.own(r"Local\Programs\Acme Editor\codec.dll");
    l.own(r"Local\Programs\Acme Editor\Cache\index.cache");
    l.own(r"Local\Programs\Acme Editor\Cache\opaque.blob");
    l.own(r"Local\Programs\Acme Editor\resources\data.pak");
    let path = l.at(r"Local\Programs\Acme Editor").display().to_string();
    let config = l.write(
        r"Roaming\Acme Editor\settings.json",
        format!("{{\"home\":\"{}\"}}", path.replace('\\', r"\\")).as_bytes(),
    );
    l.owned.insert(file_id(&config));
    l.own(r"Roaming\Acme Editor\recent.dat");
    l.other(r"Roaming\Acme Editor\saves\work.dat");
    l.other(r"Documents\Acme Editor\novel.docx");
    l.other(r"Roaming\Acme Reader\settings.json");
    let e = exe.display().to_string();
    l.own_value(
        &user(&format!(r"{CV}\Run")),
        "Acme",
        &format!("\"{e}\" --tray"),
    );
    l.other_value(&user(&format!(r"{CV}\Run")), "Other", r"C:\Other\tool.exe");
    l.other_value(
        &user(&format!(r"{CV}\Run")),
        "Watcher",
        &format!("C:\\Other\\watch.exe \"{e}\""),
    );
    l.own_key(&user(&format!(r"{CV}\App Paths\editor.exe")), "", &e);
    let c = user(r"Software\Classes");
    l.own_key(
        &c.child("Acme.Document"),
        r"shell\open\command",
        &format!("\"{e}\" \"%1\""),
    );
    l.own_value(&c.child(".acme"), "", "Acme.Document");
    l.own_value(&c.child(r".txt\OpenWithProgids"), "Acme.Document", "");
    l.other_value(&c.child(".txt"), "", "txtfile");
    l.own_key(
        &c.child(r"*\shell\Acme"),
        "command",
        &format!("\"{e}\" \"%1\""),
    );
    l.other_key(&c.child(r"*\shell\Else"), "command", r"C:\Other\x.exe");
    // A type with one verb of another program must stay.
    l.value(
        &c.child(r"Mixed.Type\shell\open\command"),
        "",
        &format!("\"{e}\""),
    );
    l.other_key(
        &c.child("Mixed.Type"),
        r"shell\print\command",
        r"C:\Other\print.exe",
    );
    l.own_key(&user(r"Software\Acme\Acme Editor"), "", &path);
    l.other_key(&user(r"Software\Acme\Shared"), "", "keep");
    let s = l.link(r"Start\Acme\Acme Editor.lnk", &exe);
    l.owned.insert(file_id(&s));
    let s = l.link(
        r"Desktop\Notes.lnk",
        Path::new(&expand(r"%SystemRoot%\notepad.exe")),
    );
    l.foreign.insert(file_id(&s));
    l.own(r"Local\CrashDumps\editor.exe.4242.dmp");
    l.other(r"Local\CrashDumps\editor2.exe.1.dmp");
    let m = l.remember(&a);
    // The vendor removes its program and registration, and leaves the rest.
    fs::remove_file(&exe).unwrap();
    l.owned.remove(&file_id(&exe));
    l.unregister(&a);
    (
        "Conventional, after vendor uninstall",
        l,
        a,
        m,
        Mode::Leftover,
    )
}
/// Inno Setup log, broken uninstaller, files the user added.
fn recorded() -> Case {
    let mut l = Lab::new();
    let dir = r"Program Files\Orbit\Orbit Player";
    let exe = l.own_image(&format!(r"{dir}\player.exe"), "Orbit Player", "Orbit");
    let a = l.app(
        r"Machine 64\{ORBIT}_is1",
        "Orbit Player",
        "Orbit",
        dir,
        &format!(r"{dir}\player.exe"),
    );
    let files = [
        l.own(&format!(r"{dir}\zlib.dll")),
        l.own(&format!(r"{dir}\manual.pdf")),
        l.own(&format!(r"{dir}\plugins\eq.dll")),
        l.own(r"ProgramData\OrbitCodecs\codec.bin"),
        exe.clone(),
    ];
    let shared = l.other(r"Program Files\Common Files\Orbit\shared.dll");
    let mut rec: Vec<(u16, u32, Vec<&str>)> = files
        .iter()
        .map(|p| (0x82, 0, vec![p.to_str().unwrap()]))
        .collect();
    let old = l.ancient(&format!(r"{dir}\existing.ini"));
    rec.push((0x82, 8, vec![shared.to_str().unwrap()]));
    rec.push((0x82, 1, vec![old.to_str().unwrap()]));
    rec.push((0x86, 0x81000002, vec![r"Software\Orbit\Settings\Player"]));
    // A hostile or careless log must not reach broad keys.
    rec.push((0x86, 0x81000002, vec![r"Software\Microsoft"]));
    l.write(
        &format!(r"{dir}\unins000.dat"),
        &write_inno("{ORBIT}", "Orbit Player", &rec),
    );
    l.owned
        .insert(file_id(&l.at(&format!(r"{dir}\unins000.dat"))));
    l.own_key(&machine(r"Software\Orbit\Settings\Player"), "", "1");
    l.other_key(&machine(r"Software\Microsoft"), "", "keep");
    l.ancient(&format!(r"{dir}\plugins\third-party.dll"));
    l.other(&format!(r"{dir}\playlists.zip"));
    l.own(&format!(r"{dir}\logs\today.log"));
    let m = l.remember(&a);
    assert!(m.recorded);
    ("Recorded, broken uninstaller", l, a, m, Mode::Force)
}
/// Two products and a common folder below one publisher.
fn publisher() -> Case {
    let mut l = Lab::new();
    let dir = r"Program Files\Nova\Nova Paint";
    let exe = l.own_image(&format!(r"{dir}\paint.exe"), "Nova Paint", "Nova");
    let a = l.app(
        r"Machine 64\NovaPaint",
        "Nova Paint",
        "Nova",
        dir,
        &format!(r"{dir}\paint.exe"),
    );
    l.own(&format!(r"{dir}\bin\tool.dll"));
    l.image(
        r"Program Files\Nova\Nova Draw\draw.exe",
        "Nova Draw",
        "Nova",
    );
    l.app(
        r"Machine 64\NovaDraw",
        "Nova Draw",
        "Nova",
        r"Program Files\Nova\Nova Draw",
        r"Program Files\Nova\Nova Draw\draw.exe",
    );
    l.foreign
        .insert(file_id(&l.at(r"Program Files\Nova\Nova Draw\draw.exe")));
    l.other(r"Program Files\Nova\Common\engine.dll");
    l.other(r"ProgramData\Nova\licence.dat");
    l.own(r"ProgramData\Nova\Nova Paint\state.bin");
    l.other(r"ProgramData\Nova\Nova Draw\state.bin");
    l.own_key(
        &machine(r"Software\Nova\Nova Paint"),
        "",
        &exe.display().to_string(),
    );
    l.other_key(&machine(r"Software\Nova\Nova Draw"), "", "x");
    // Shared component counts.
    let shared = l.other(&format!(r"{dir}\nvshared.dll"));
    l.scope
        .create(&machine(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs",
        ))
        .unwrap()
        .set_value(shared.display().to_string(), &2u32)
        .unwrap();
    // Path entries of both products.
    let env = machine(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment");
    let bin = l.at(&format!(r"{dir}\bin")).display().to_string();
    let draw = l.at(r"Program Files\Nova\Nova Draw").display().to_string();
    l.value(&env, "Path", &format!(r"C:\Windows;{bin};{draw}"));
    l.owned.insert(format!("{} → Path: {bin}", env.label()));
    l.foreign.insert(format!("{} → Path: {draw}", env.label()));
    l.own_value(&env, "NOVA_HOME", &l.at(dir).display().to_string());
    let m = l.remember(&a);
    ("Shared publisher folder", l, a, m, Mode::Force)
}
fn background() -> Case {
    let mut l = Lab::new();
    let dir = r"Program Files\Sentry Sync";
    let exe = l.own_image(&format!(r"{dir}\sync.exe"), "Sentry Sync", "Sentry Labs");
    let a = l.app(
        r"Machine 64\Sync",
        "Sentry Sync",
        "Sentry Labs",
        dir,
        &format!(r"{dir}\sync.exe"),
    );
    let svc = l.own(&format!(r"{dir}\syncsvc.exe")).display().to_string();
    l.service("SyncService", &format!("\"{svc}\" --run"));
    l.owned.insert("Service SyncService".into());
    l.service("Unquoted", &format!("{svc} --other"));
    l.owned.insert("Service Unquoted".into());
    l.service("Foreign", r"C:\Other\svc.exe");
    let mut alter = |name: &str, f: &dyn Fn(&mut Service)| {
        l.service(name, &format!("\"{svc}\""));
        f(l.services.rows.lock().unwrap().last_mut().unwrap());
        l.foreign.insert(format!("Service {name}"));
    };
    alter("Driver", &|s| s.kind = 1);
    alter("Password", &|s| s.account = r".\worker".into());
    alter("Needed", &|s| s.dependents = vec!["Foreign".into()]);
    l.foreign.insert("Service Foreign".into());
    let e = format!("\"{}\" --update", exe.display());
    l.task(r"\Sentry\Update", std::slice::from_ref(&e));
    l.owned.insert(r"Scheduled task \Sentry\Update".into());
    l.task(r"\Mixed", &[e, r#""C:\Other\x.exe""#.into()]);
    l.task(r"\Else", &[r#""C:\Other\x.exe""#.into()]);
    l.foreign.insert(r"Scheduled task \Mixed".into());
    l.foreign.insert(r"Scheduled task \Else".into());
    let m = l.remember(&a);
    ("Services and tasks", l, a, m, Mode::Force)
}
/// Links in every direction.
fn links() -> Case {
    let mut l = Lab::new();
    let dir = r"Local\Programs\Tether";
    l.own_image(&format!(r"{dir}\Tether.exe"), "Tether", "Tether Ltd");
    let a = l.app(
        r"User 64\Tether",
        "Tether",
        "Tether Ltd",
        dir,
        &format!(r"{dir}\Tether.exe"),
    );
    let inner = l.own(&format!(r"{dir}\a.bin"));
    let twin = l.at(&format!(r"{dir}\b.bin"));
    fs::hard_link(inner, &twin).unwrap();
    l.owned.insert(file_id(&twin));
    let outside = l.other(r"Other\data.bin");
    let hard = l.at(&format!(r"{dir}\outside.bin"));
    fs::hard_link(&outside, &hard).unwrap();
    l.foreign.insert(file_id(&hard));
    junction(&l.at(&format!(r"{dir}\linked")), &l.at("Other"));
    // A data folder that is itself a junction to something valuable.
    l.other(r"Valuable\photo.raw");
    junction(&l.at(r"Roaming\Tether"), &l.at("Valuable"));
    let m = l.remember(&a);
    ("Links and junctions", l, a, m, Mode::Force)
}
fn junction(at: &Path, to: &Path) {
    let ok = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(at)
        .arg(to)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok)
}
/// An old version beside a different product with a similar name.
fn versions() -> Case {
    let mut l = Lab::new();
    let dir = r"Program Files\Quill 3.0";
    l.own_image(&format!(r"{dir}\quill.exe"), "Quill", "Quill Works");
    let a = l.app(
        r"Machine 64\Quill3",
        "Quill 3.0",
        "Quill Works",
        dir,
        &format!(r"{dir}\quill.exe"),
    );
    l.apps.last_mut().unwrap().version = "3.0".into();
    let a = App {
        version: "3.0".into(),
        ..a
    };
    l.own_image(r"Program Files\Quill 2.1\quill.exe", "Quill", "Quill Works");
    // Same name pattern, other publisher and no matching metadata.
    let p = l.image(
        r"Program Files\Quill 9\q.exe",
        "Quill Pen Driver",
        "Somebody",
    );
    l.foreign.insert(file_id(&p));
    l.other(r"Program Files\Quillt\x.dll");
    l.image(
        r"Program Files\Quill Studio\studio.exe",
        "Quill Studio",
        "Quill Works",
    );
    l.app(
        r"Machine 64\QuillStudio",
        "Quill Studio",
        "Quill Works",
        r"Program Files\Quill Studio",
        r"Program Files\Quill Studio\studio.exe",
    );
    l.foreign
        .insert(file_id(&l.at(r"Program Files\Quill Studio\studio.exe")));
    l.own(r"Roaming\Quill\prefs.bin");
    let m = l.remember(&a);
    ("Old versions and lookalikes", l, a, m, Mode::Force)
}
/// Nothing but the generic name matches.
fn generic() -> Case {
    let mut l = Lab::new();
    let dir = r"Local\Programs\zx81";
    l.own_image(&format!(r"{dir}\launcher.exe"), "Launcher", "Tiny");
    let a = l.app(
        r"User 64\Launcher",
        "Launcher",
        "Tiny",
        dir,
        &format!(r"{dir}\launcher.exe"),
    );
    l.other(r"Local\Launcher\data.bin");
    l.other(r"Roaming\launcher\profile.bin");
    l.other_key(&user(r"Software\Launcher"), "", "x");
    l.other(r"Local\Tiny\stuff.bin");
    let m = l.remember(&a);
    ("Generic product name", l, a, m, Mode::Force)
}
/// Two editions share a name and a data folder.
fn editions() -> Case {
    let mut l = Lab::new();
    let dir = r"Local\Programs\Glyph";
    l.own_image(&format!(r"{dir}\glyph.exe"), "Glyph", "Glyph Co");
    let a = l.app(
        r"User 64\Glyph",
        "Glyph",
        "Glyph Co",
        dir,
        &format!(r"{dir}\glyph.exe"),
    );
    let p = l.image(r"Program Files\Glyph\glyph.exe", "Glyph", "Glyph Co");
    l.foreign.insert(file_id(&p));
    l.app(
        r"Machine 64\Glyph",
        "Glyph",
        "Glyph Co",
        r"Program Files\Glyph",
        r"Program Files\Glyph\glyph.exe",
    );
    l.other(r"Roaming\Glyph\prefs.bin");
    // Mentions the folder of the edition under test, yet both editions use it.
    let text = l.at(dir).display().to_string();
    let p = l.write(r"Roaming\Glyph\app.log", text.as_bytes());
    l.foreign.insert(file_id(&p));
    l.other_key(&user(r"Software\Glyph Co\Glyph"), "", "x");
    let m = l.remember(&a);
    ("Two editions installed", l, a, m, Mode::Force)
}
/// Registered at a folder that is far too broad.
fn broad() -> Case {
    let mut l = Lab::new();
    let exe = l.image(r"Program Files\loose.exe", "Loose", "Loose");
    l.foreign.insert(file_id(&exe));
    let a = l.app(
        r"Machine 64\Loose",
        "Loose",
        "Loose",
        "Program Files",
        r"Program Files\loose.exe",
    );
    l.other(r"Program Files\Neighbour\n.dll");
    l.other(r"Documents\private.txt");
    let m = l.remember(&a);
    ("Registered at Program Files", l, a, m, Mode::Force)
}
/// Known only from a log that an earlier uninstall left behind.
fn historical() -> Case {
    let mut l = Lab::new();
    let dir = r"Local\Programs\Relic";
    let one = l.own(&format!(r"{dir}\relic.dll"));
    let log = write_inno(
        "{RELIC}",
        "Relic",
        &[(0x82, 0, vec![one.to_str().unwrap()])],
    );
    let p = l.write(&format!(r"{dir}\unins000.dat"), &log);
    l.owned.insert(file_id(&p));
    l.own(r"Roaming\Relic\state.bin");
    l.other(r"Roaming\Relics\state.bin");
    l.ancient(&format!(r"{dir}\added-by-user.dll"));
    l.image(r"Local\Programs\Living\living.exe", "Living", "Living");
    let live = l.write(
        r"Local\Programs\Living\unins000.dat",
        &write_inno("{LIVE}", "Living", &[]),
    );
    l.foreign.insert(file_id(&live));
    l.app(
        r"User 64\{LIVE}_is1",
        "Living",
        "Living",
        r"Local\Programs\Living",
        r"Local\Programs\Living\living.exe",
    );
    let mut found = history::orphans(&l.scope, &l.apps);
    assert_eq!(found.len(), 1, "registered products are not orphans");
    let r = found.remove(0);
    (
        "Historical, from a leftover log",
        l,
        r.app,
        r.memory,
        Mode::Leftover,
    )
}
/// The tracker saw a folder whose name says nothing.
fn tracked() -> Case {
    let mut l = Lab::new();
    let before = l.apps.clone();
    trace::observe(&l.scope, &before, &before).unwrap();
    let dir = r"Local\Programs\Helio";
    l.own_image(&format!(r"{dir}\Helio.exe"), "Helio", "Helio");
    let a = l.app(
        r"User 64\Helio",
        "Helio",
        "Helio",
        dir,
        &format!(r"{dir}\Helio.exe"),
    );
    l.own(r"Roaming\hx-store\db.bin");
    trace::observe(&l.scope, &before, &l.apps).unwrap();
    l.other(r"Roaming\later\db.bin");
    let m = l.remember(&a);
    ("Tracked installation", l, a, m, Mode::Force)
}
/// A context menu package registered from inside the product folder, as Zed and VS Code do.
fn companion() -> Case {
    let mut l = Lab::new();
    let dir = r"Local\Programs\Prism";
    l.own_image(&format!(r"{dir}\prism.exe"), "Prism", "Prism Labs");
    let a = l.app(
        r"User 64\Prism",
        "Prism",
        "Prism Labs",
        dir,
        &format!(r"{dir}\prism.exe"),
    );
    let logo = l.own(&format!(r"{dir}\appx\logo.png"));
    let mut package = |publisher: &str, name: &str, icon: &Path| {
        let mut p = App {
            id: format!("{name}_1.0_x64__abc"),
            name: name.into(),
            publisher: publisher.into(),
            dir: r"C:\Program Files\WindowsApps\x".into(),
            icon: icon.display().to_string(),
            kind: "MSIX".into(),
            ..Default::default()
        };
        p.index();
        l.apps.push(p)
    };
    package("Prism Labs", "Prism", &logo);
    l.own(r"Roaming\Prism\state.bin");
    // The user signed in minutes after installing. The file changed later.
    let p = l.other(&format!(r"{dir}\session.key"));
    age(&p, 0, 3600);
    let m = l.remember(&a);
    ("Companion package, session file", l, a, m, Mode::Force)
}
/// Long before every installation, with a distinct value per caller.
fn set_time(p: &Path, extra: u32) {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::{Foundation::FILETIME, Storage::FileSystem::*};
    let f = fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .open(p)
        .unwrap();
    let t = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 30_000_000 + extra,
    };
    assert_ne!(unsafe { SetFileTime(f.as_raw_handle(), &t, &t, &t) }, 0);
}
/// Moves creation and modification into the future by seconds.
fn age(p: &Path, created: u64, written: u64) {
    use std::os::windows::{fs::MetadataExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::{Foundation::FILETIME, Storage::FileSystem::*};
    let now = fs::metadata(p).unwrap().creation_time();
    let t = |s: u64| {
        let v = now + s * 10_000_000;
        FILETIME {
            dwLowDateTime: v as u32,
            dwHighDateTime: (v >> 32) as u32,
        }
    };
    let f = fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .open(p)
        .unwrap();
    let (c, w) = (t(created), t(written));
    assert_ne!(unsafe { SetFileTime(f.as_raw_handle(), &c, &w, &w) }, 0);
}
/// Like many NSIS packages: no record, and file times copied from the build machine. Old times must
/// not turn product files into someone else's.
fn timestamps() -> Case {
    let mut l = Lab::new();
    let dir = r"Local\Programs\Quarry";
    let exe = l.own_image(&format!(r"{dir}\quarry.exe"), "Quarry", "Quarry Works");
    let a = l.app(
        r"User 64\Quarry",
        "Quarry",
        "Quarry Works",
        dir,
        &format!(r"{dir}\quarry.exe"),
    );
    for f in ["core.dll", r"data\stone.pak", "cacert.pem"] {
        let p = l.ancient(&format!(r"{dir}\{f}"));
        l.foreign.remove(&file_id(&p));
        l.owned.insert(file_id(&p));
    }
    set_time(&exe, 0);
    // Certificates that the product ships with yet another build date are public.
    let c = l.write(
        &format!(r"{dir}\roots.pem"),
        b"-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n",
    );
    l.owned.insert(file_id(&c));
    set_time(&c, 500_000);
    // Added by the user much later.
    for f in ["signing.pfx", "api-token.txt.bak", "vault.kdbx"] {
        let p = l.other(&format!(r"{dir}\{f}"));
        age(&p, 90_000, 90_000);
    }
    let m = l.remember(&a);
    assert!(!m.recorded);
    ("Times from the build machine", l, a, m, Mode::Force)
}
/// An update replaced the recorded program. Files written since the first installation belong to
/// the product, while a file from before it does not.
fn updated() -> Case {
    let mut l = Lab::new();
    let dir = r"Program Files\Tide";
    let exe = l.own_image(&format!(r"{dir}\tide.exe"), "Tide", "Tide Co");
    let a = l.app(
        r"Machine 64\{TIDE}_is1",
        "Tide",
        "Tide Co",
        dir,
        &format!(r"{dir}\tide.exe"),
    );
    let old = l.own(&format!(r"{dir}\base.dll"));
    let log = write_inno(
        "{TIDE}",
        "Tide",
        &[
            (0x82, 0, vec![exe.to_str().unwrap()]),
            (0x82, 0, vec![old.to_str().unwrap()]),
        ],
    );
    let p = l.write(&format!(r"{dir}\unins000.dat"), &log);
    l.owned.insert(file_id(&p));
    l.own(&format!(r"{dir}\runtime.db"));
    l.ancient(&format!(r"{dir}\notes.bin"));
    l.ancient(&format!(r"{dir}\presets\mine.cfg"));
    const YEAR: u64 = 365 * 86_400;
    age(&exe, YEAR, YEAR);
    let m = l.remember(&a);
    ("Updated a year later", l, a, m, Mode::Force)
}
fn cases() -> Vec<fn() -> Case> {
    vec![
        companion,
        conventional,
        recorded,
        publisher,
        background,
        links,
        versions,
        generic,
        editions,
        broad,
        historical,
        tracked,
        timestamps,
        updated,
    ]
}
#[test]
fn precision_and_recall() {
    let (mut best, mut any) = (Score::default(), Score::default());
    let mut wrong = vec![];
    for case in cases() {
        let (name, l, a, m, mode) = case();
        let t = Instant::now();
        let plan = l.scan(&a, &m, mode);
        let time = t.elapsed();
        let (s, bad, _) = l.score(&plan, true);
        let (w, offered, missed) = l.score(&plan, false);
        println!("LAB {name:38} recommended {}", s.text());
        println!("LAB {:38} offered     {}  {time:?}", "", w.text());
        for b in &offered {
            println!("LAB   offered, not owned: {b}")
        }
        for b in &missed {
            println!("LAB   missed: {b}")
        }
        wrong.extend(bad.into_iter().map(|b| format!("{name}: {b}")));
        best.add(s);
        any.add(w);
        assert!(plan.candidates.iter().all(|c| !c.evidence.is_empty()));
    }
    println!("LAB TOTAL recommended {}", best.text());
    println!("LAB TOTAL offered     {}", any.text());
    assert!(
        wrong.is_empty(),
        "recommended something foreign: {wrong:#?}"
    );
    assert!(
        any.tp * 100 >= (any.tp + any.miss) * 90,
        "recall fell below 90%"
    );
}
/// Removes and restores twice: the recommended items, then everything offered.
#[test]
fn remove_and_restore() {
    for case in cases() {
        let (name, l, a, m, mode) = case();
        let before = l.state();
        let plan = l.scan(&a, &m, mode);
        let every = (0..plan.candidates.len()).collect();
        for chosen in [plan.recommended(), every] {
            let ops: HashSet<_> = chosen
                .iter()
                .flat_map(|i| &plan.candidates[*i].ops)
                .map(|o| match o {
                    Op::File(f) => file_id(&f.path),
                    o => o.label(),
                })
                .collect();
            let r = broker::execute(&l.scope, &plan, &chosen, &l.apps).unwrap();
            assert!(r.failed.is_empty(), "{name}: {:?}", r.failed);
            let after = l.state();
            // Files are compared by content. Registry, services and tasks through the final state.
            for (k, v) in before
                .iter()
                .filter(|(k, v)| k.contains(r":\") && *v != "dir")
            {
                if ops.contains(k) {
                    assert!(!after.contains_key(k), "{name}: still there: {k}")
                } else {
                    assert_eq!(
                        after.get(k),
                        Some(v),
                        "{name}: unselected file changed: {k}"
                    )
                }
            }
            for k in before.keys().filter(|k| k.starts_with("service ")) {
                assert_eq!(
                    after.contains_key(k),
                    !ops.contains(&k.replace("service", "Service"))
                )
            }
            for k in before.keys().filter(|k| k.starts_with("task ")) {
                let label = k.replace("task", "Scheduled task");
                assert_eq!(after.contains_key(k), !ops.contains(&label))
            }
            for e in engine::history(&l.scope)
                .iter()
                .filter(|e| e.status != Status::Restored)
            {
                assert_eq!(e.status, Status::Complete);
                let r = e.tx.undo(&l.scope).unwrap();
                assert!(r.failed.is_empty(), "{name}: {:?}", r.failed)
            }
            assert_eq!(l.state(), before, "{name}: not restored exactly");
        }
    }
}
/// Stop before every single operation, as a power loss would, and recover.
#[test]
fn interruption_at_every_step() {
    let mut points = 0;
    for case in [conventional, publisher, background] {
        let (name, l, a, m, mode) = case();
        let before = l.state();
        let plan = l.scan(&a, &m, mode);
        let every = (0..plan.candidates.len()).collect();
        for tx in plan.transactions(&l.scope, &every) {
            for stop in 0..=tx.ops.len() {
                let mut tx = tx.clone();
                tx.id = format!("{}-{stop}", tx.id);
                let r = tx.apply_until(&l.scope, stop);
                assert_eq!(r.is_err(), stop < tx.ops.len());
                let e = engine::find(&l.scope, &tx.id).unwrap();
                assert_eq!(
                    e.status,
                    if stop < tx.ops.len() {
                        Status::Interrupted
                    } else {
                        Status::Complete
                    }
                );
                // Power can fail again while restoring. Doing it twice must be harmless.
                e.tx.undo(&l.scope).unwrap();
                assert!(e.tx.undo(&l.scope).unwrap().failed.is_empty());
                assert_eq!(l.state(), before, "{name} at {stop}");
                points += 1
            }
        }
    }
    println!("LAB interruption points recovered {points}");
    assert!(points > 40);
}
#[test]
fn locked_files() {
    use std::os::windows::fs::OpenOptionsExt;
    // Machine: queued for the restart, still recoverable.
    let (_, l, a, m, mode) = publisher();
    let before = l.state();
    let p = l.at(r"Program Files\Nova\Nova Paint\bin\tool.dll");
    let hold = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&p)
        .unwrap();
    let plan = l.scan(&a, &m, mode);
    let every = (0..plan.candidates.len()).collect();
    let r = broker::execute(&l.scope, &plan, &every, &l.apps).unwrap();
    assert!(r.failed.is_empty(), "{:?}", r.failed);
    assert!(r.reboot.iter().any(|x| x.ends_with("tool.dll")));
    let queue = system::reboot::list(&l.scope);
    assert_eq!(queue.len(), 1);
    assert!(p.exists());
    // Somebody else's entry must survive cancellation.
    system::reboot::schedule(&l.scope, Path::new(r"C:\x"), Path::new(r"C:\y")).unwrap();
    // What Windows would do during the restart, then restore.
    let (from, to) = &queue[0];
    let strip = |s: &str| PathBuf::from(s.trim_start_matches(r"\??\"));
    drop(hold);
    fs::rename(strip(from), strip(to)).unwrap();
    assert!(!p.exists());
    let e = engine::history(&l.scope).remove(0);
    assert!(e.tx.undo(&l.scope).unwrap().failed.is_empty());
    assert!(p.exists());
    let mut after = l.state();
    after.retain(|k, _| !k.contains("Session Manager") || before.contains_key(k));
    let mut before = before;
    before.retain(|k, _| after.contains_key(k) || !k.contains("Session Manager"));
    assert_eq!(after, before);
    assert_eq!(system::reboot::list(&l.scope).len(), 1);

    // Per user: reported with the holder, registration kept, everything else recoverable.
    let (_, l, a, m, mode) = links();
    let before = l.state();
    let p = l.at(r"Local\Programs\Tether\a.bin");
    let hold = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&p)
        .unwrap();
    let plan = l.scan(&a, &m, mode);
    let every = (0..plan.candidates.len()).collect();
    let r = broker::execute(&l.scope, &plan, &every, &l.apps).unwrap();
    assert!(
        r.failed.iter().any(|f| f.1.contains("Locked by")),
        "{:?}",
        r.failed
    );
    assert!(
        l.scope
            .open(&engine::own_key(&a).unwrap(), KEY_READ)
            .is_ok()
    );
    assert!(r.text().contains("not completed"));
    drop(hold);
    assert!(
        engine::history(&l.scope)
            .remove(0)
            .tx
            .undo(&l.scope)
            .unwrap()
            .failed
            .is_empty()
    );
    assert_eq!(l.state(), before);
}
#[test]
fn restricted_permissions() {
    let (_, l, a, m, mode) = links();
    let d = l.at(r"Local\Programs\Tether\sealed");
    fs::create_dir(&d).unwrap();
    let f = d.join("x.bin");
    fs::write(&f, b"x").unwrap();
    let acl = |p: &Path, args: &[&str]| {
        assert!(
            std::process::Command::new("icacls")
                .arg(p)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    // Qualified, because a bare user name may equal the computer name.
    let who = format!(
        r"{}\{}",
        env::var("USERDOMAIN").unwrap(),
        env::var("USERNAME").unwrap()
    );
    let me = format!("{who}:(DE)");
    let parent = format!("{who}:(DC)");
    acl(&d, &["/deny", &parent]);
    acl(&f, &["/deny", &me]);
    let before = l.state();
    let plan = l.scan(&a, &m, mode);
    let every = (0..plan.candidates.len()).collect();
    let r = broker::execute(&l.scope, &plan, &every, &l.apps).unwrap();
    assert!(r.failed.iter().any(|x| x.0.ends_with("x.bin")), "{r:?}");
    assert!(f.exists());
    let u = engine::history(&l.scope)
        .remove(0)
        .tx
        .undo(&l.scope)
        .unwrap();
    assert!(u.failed.is_empty(), "{u:?}");
    assert_eq!(l.state(), before);
    acl(&f, &["/remove:d", &who]);
    acl(&d, &["/remove:d", &who]);
}
#[test]
fn conflicts_and_purge() {
    let (_, l, a, m, mode) = conventional();
    let plan = l.scan(&a, &m, mode);
    // Changed after review: refused, others continue.
    fs::write(
        l.at(r"Roaming\Acme Editor\recent.dat"),
        b"changed after review",
    )
    .unwrap();
    l.value(&user(&format!(r"{CV}\Run")), "Acme", "changed after review");
    let every: HashSet<_> = (0..plan.candidates.len()).collect();
    let r = broker::execute(&l.scope, &plan, &every, &l.apps).unwrap();
    assert_eq!(
        r.failed
            .iter()
            .filter(|f| f.1.contains("changed after review"))
            .count(),
        2
    );
    // Newer data at the old places is never overwritten.
    let p = l.write(r"Local\Programs\Acme Editor\codec.dll", b"newer");
    let doc = user(r"Software\Classes\.acme");
    l.value(&doc, "", "Newer.Type");
    let e = engine::history(&l.scope).remove(0);
    let u = e.tx.undo(&l.scope).unwrap();
    assert_eq!(u.failed.len(), 2, "{:?}", u.failed);
    assert_eq!(fs::read(&p).unwrap(), b"newer");
    assert_eq!(engine::history(&l.scope)[0].status, Status::Partial);
    // Resolve and retry.
    fs::remove_file(&p).unwrap();
    l.scope
        .open(&doc, KEY_ALL_ACCESS)
        .unwrap()
        .delete_value("")
        .unwrap();
    assert!(e.tx.undo(&l.scope).unwrap().failed.is_empty());
    assert_eq!(
        fs::read(&p).unwrap(),
        br"Local\Programs\Acme Editor\codec.dll"
    );

    let (_, l, a, m, mode) = conventional();
    let plan = l.scan(&a, &m, mode);
    broker::execute(&l.scope, &plan, &every, &l.apps).unwrap();
    let e = engine::history(&l.scope).remove(0);
    assert!(broker::purge(&l.scope, &e.tx.id).unwrap() > 0);
    assert_eq!(engine::history(&l.scope)[0].status, Status::Purged);
    assert!(!e.tx.dir(&l.scope).join("files").exists());
    assert_eq!(
        (0..e.tx.ops.len())
            .filter(|i| matches!(e.tx.ops[*i], Op::File(_)))
            .filter(|i| e.tx.state(&l.scope, *i).unwrap() != State::Conflict)
            .count(),
        0
    );
}
#[test]
fn service_failure_keeps_registration() {
    let (_, l, a, m, mode) = background();
    l.services.stuck.lock().unwrap().push("SyncService".into());
    let before = l.state();
    let plan = l.scan(&a, &m, mode);
    let r = broker::execute(&l.scope, &plan, &plan.recommended(), &l.apps).unwrap();
    assert!(r.failed.iter().any(|f| f.0 == "Service SyncService"));
    assert!(
        l.scope
            .open(&engine::own_key(&a).unwrap(), KEY_READ)
            .is_ok()
    );
    assert!(l.services.exists("Foreign").unwrap());
    for e in engine::history(&l.scope) {
        assert!(e.tx.undo(&l.scope).unwrap().failed.is_empty())
    }
    assert_eq!(l.state(), before);
}
/// The elevated helper must rely on its own findings only.
#[test]
fn helper_boundaries() {
    use broker::{Request, Response, Task as Job, handle};
    let (_, l, a, m, mode) = publisher();
    let plan = l.scan(&a, &m, mode);
    let every = (0..plan.candidates.len()).collect();
    let tx = plan
        .transactions(&l.scope, &every)
        .into_iter()
        .find(|t| t.machine)
        .unwrap();
    let mut r = Request {
        task: Job::Apply,
        app: a.clone(),
        mode,
        deep: true,
        quiet: false,
        targets: tx.ops.iter().map(|o| o.label()).collect(),
        transaction: String::new(),
    };
    let before = l.state();
    let declined = handle(&l.scope, &r, &l.apps, |_| false);
    assert!(declined.is_err());
    let real = std::mem::replace(
        &mut r.targets,
        vec![
            l.at(r"Program Files\Nova\Common\engine.dll")
                .display()
                .to_string(),
            machine(r"Software\Nova\Nova Draw").label(),
            r"C:\Windows\System32\kernel32.dll".into(),
        ],
    );
    assert!(handle(&l.scope, &r, &l.apps, |_| panic!("nothing to confirm")).is_err());
    r.app.dir = l.at(r"Program Files\Nova\Nova Draw").display().to_string();
    r.targets = real;
    assert!(
        handle(&l.scope, &r, &l.apps, |_| panic!()).is_err(),
        "forged registration"
    );
    r.app = a.clone();
    r.mode = Mode::Leftover;
    assert!(
        handle(&l.scope, &r, &l.apps, |_| panic!()).is_err(),
        "still installed"
    );
    r.task = Job::Undo;
    r.transaction = r"..\..\x".into();
    assert!(handle(&l.scope, &r, &l.apps, |_| panic!()).is_err());
    r.task = Job::Uninstall;
    r.app.command = r"C:\evil.exe".into();
    assert!(handle(&l.scope, &r, &l.apps, |_| panic!()).is_err());
    assert_eq!(l.state(), before);
    r.app = a;
    r.task = Job::Apply;
    r.mode = Mode::Force;
    r.targets.push(r"C:\Windows\System32\kernel32.dll".into());
    let Response::Report(x) = handle(&l.scope, &r, &l.apps, |s| {
        assert!(s.contains("Nova Paint"));
        true
    })
    .unwrap() else {
        panic!()
    };
    assert_eq!(x.failed.len(), 1);
    assert!(x.done > 5);
    let id = engine::history(&l.scope)[0].tx.id.clone();
    r.task = Job::Undo;
    r.transaction = id;
    handle(&l.scope, &r, &l.apps, |_| true).unwrap();
    assert_eq!(l.state(), before);
}
#[test]
fn owned_process_is_closed() {
    let mut l = Lab::new();
    let dir = r"Local\Programs\Daemon";
    let p = l.at(&format!(r"{dir}\Daemon.exe"));
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::copy(expand(r"%SystemRoot%\System32\ping.exe"), &p).unwrap();
    let a = l.app(
        r"User 64\Daemon",
        "Daemon",
        "Daemon",
        dir,
        &format!(r"{dir}\Daemon.exe"),
    );
    let mut child = std::process::Command::new(&p)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let plan = l.scan(&a, &l.remember(&a), Mode::Force);
    let every = (0..plan.candidates.len()).collect();
    assert!(
        plan.candidates
            .iter()
            .any(|c| matches!(&c.ops[0], Op::Stop(x) if x.pid == child.id()))
    );
    let r = broker::execute(&l.scope, &plan, &every, &l.apps).unwrap();
    assert!(child.try_wait().unwrap().is_some());
    assert_eq!((r.irreversible, r.failed.len()), (1, 0), "{r:?}");
    assert!(!p.exists() && !l.at(dir).exists());
    // A recycled or different process is never touched.
    let mut other = system::processes()
        .into_iter()
        .find(|p| p.pid == std::process::id())
        .unwrap();
    other.created += 1;
    other.stop().unwrap();
}
#[test]
fn refusals() {
    let l = Lab::new();
    for (kind, name) in [
        ("MSIX", "Package"),
        ("Steam", "Game"),
        ("Portable", "Tool"),
        ("EXE", "Contoso Antivirus"),
        ("EXE", "Visual C++ Redistributable"),
    ] {
        let a = App {
            kind: kind.into(),
            name: name.into(),
            id: r"User 64\X".into(),
            ..Default::default()
        };
        assert!(
            detect::scan(
                &l.scope,
                &a,
                std::slice::from_ref(&a),
                &Memory::default(),
                Mode::Force,
                false
            )
            .is_err()
        )
    }
    for name in ["Preset Manager", "Screwdriver Kit", "Reset Tool"] {
        assert!(!removal::blocked(&App {
            name: name.into(),
            ..Default::default()
        }))
    }
}
/// A large tree, to keep the engine within practical time.
#[test]
fn many_files() {
    let mut l = Lab::new();
    let dir = r"Local\Programs\Bulk";
    l.image(&format!(r"{dir}\Bulk.exe"), "Bulk", "Bulk");
    let a = l.app(
        r"User 64\Bulk",
        "Bulk",
        "Bulk",
        dir,
        &format!(r"{dir}\Bulk.exe"),
    );
    for i in 0..3000 {
        l.write(&format!(r"{dir}\d{}\f{i}.bin", i % 40), b"x");
    }
    let t = Instant::now();
    let plan = l.scan(&a, &l.remember(&a), Mode::Force);
    let scan = t.elapsed();
    let t = Instant::now();
    let every = (0..plan.candidates.len()).collect();
    let r = broker::execute(&l.scope, &plan, &every, &l.apps).unwrap();
    let apply = t.elapsed();
    assert!(r.failed.is_empty() && !l.at(dir).exists());
    let t = Instant::now();
    let u = engine::history(&l.scope)
        .remove(0)
        .tx
        .undo(&l.scope)
        .unwrap();
    assert!(u.failed.is_empty());
    println!(
        "LAB 3001 files scan {scan:?} remove {apply:?} restore {:?}",
        t.elapsed()
    )
}
