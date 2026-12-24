//! Full lifecycles against the real registry and real processes. Every product is a disposable
//! fixture: its files live in a temporary folder and its registration is a unique
//! HKCU uninstall key that is deleted at the end, also after a failure.
//! Sakjo's own data folder is redirected, so the user's history stays untouched.
mod common;
use common::{isolated, tree};
use sakjo::{detect::Mode, engine::Status, *};
use std::{collections::HashSet, fs, path::*, process::Command, thread, time::Duration};
use winreg::{RegKey, enums::*};

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
struct Clean(String);
impl Drop for Clean {
    fn drop(&mut self) {
        assert!(self.0.starts_with("SakjoFixture-"));
        let k = RegKey::predef(HKEY_CURRENT_USER);
        let _ = k.delete_subkey_all(format!(r"{UNINSTALL}\{}", self.0));
        let _ = k.delete_subkey_all(format!(r"Software\{}", self.0));
    }
}
struct Product {
    app: App,
    dir: PathBuf,
    _clean: Clean,
}
/// Installs a small program whose uninstaller is this test binary.
fn install(broken: bool) -> Product {
    let live = PathBuf::from(std::env::var("SAKJO_LIVE").expect("run through its parent test"));
    let key = format!(
        "SakjoFixture-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    );
    let clean = Clean(key.clone());
    let name = format!("Sakjofix {}", std::process::id());
    let dir = live.join(r"AppData\Local\Programs").join(&name);
    fs::create_dir_all(dir.join("Cache")).unwrap();
    let me = std::env::current_exe().unwrap();
    fs::copy(&me, dir.join("app.exe")).unwrap();
    if !broken {
        fs::copy(&me, dir.join("uninstall.exe")).unwrap();
    }
    fs::write(dir.join("engine.dll"), b"engine").unwrap();
    fs::write(dir.join(r"Cache\one.cache"), b"cache").unwrap();
    let data = live.join(r"AppData\Roaming").join(&name);
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("settings.json"),
        format!("{:?}", dir.display().to_string()),
    )
    .unwrap();
    let docs = live.join("Documents").join(&name);
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("work.txt"), b"personal").unwrap();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let k = hkcu.create_subkey(format!(r"{UNINSTALL}\{key}")).unwrap().0;
    k.set_value("DisplayName", &name).unwrap();
    k.set_value("Publisher", &"Sakjo Fixtures").unwrap();
    k.set_value("InstallLocation", &dir.display().to_string())
        .unwrap();
    k.set_value("DisplayIcon", &dir.join("app.exe").display().to_string())
        .unwrap();
    k.set_value(
        "UninstallString",
        &format!(
            "\"{}\" --exact vendor_first_stage --ignored",
            dir.join("uninstall.exe").display()
        ),
    )
    .unwrap();
    let app = inventory()
        .unwrap()
        .into_iter()
        .find(|a| a.id.ends_with(&key))
        .expect("registered product is listed");
    // The uninstaller finds its product through the environment.
    unsafe {
        std::env::set_var("SAKJO_FIXTURE_KEY", &key);
        std::env::set_var("SAKJO_FIXTURE_DIR", &dir);
    }
    Product {
        app,
        dir,
        _clean: clean,
    }
}
/// Like NSIS: copies itself to the temporary folder, starts the copy and exits with success.
#[test]
#[ignore = "started as a vendor uninstaller"]
fn vendor_first_stage() {
    assert!(std::env::var_os("SAKJO_LIVE").is_some());
    let to = std::env::temp_dir().join("Un_A.exe");
    fs::copy(std::env::current_exe().unwrap(), &to).unwrap();
    #[allow(clippy::zombie_processes)]
    Command::new(to)
        .args(["--exact", "vendor_second_stage", "--ignored"])
        .spawn()
        .unwrap();
}
/// Slow on purpose. Removes program files and the registration, and leaves the rest behind.
#[test]
#[ignore = "started as a vendor uninstaller"]
fn vendor_second_stage() {
    thread::sleep(Duration::from_millis(600));
    let live = PathBuf::from(std::env::var("SAKJO_LIVE").unwrap());
    if live.join("cancel").exists() {
        return;
    }
    let dir = PathBuf::from(std::env::var("SAKJO_FIXTURE_DIR").unwrap());
    let key = std::env::var("SAKJO_FIXTURE_KEY").unwrap();
    assert!(dir.starts_with(&live) && key.starts_with("SakjoFixture-"));
    for f in ["app.exe", "uninstall.exe"] {
        fs::remove_file(dir.join(f)).unwrap()
    }
    RegKey::predef(HKEY_CURRENT_USER)
        .delete_subkey_all(format!(r"{UNINSTALL}\{key}"))
        .unwrap();
}
#[test]
#[ignore = "scenario, started by its parent test"]
fn vendor_scenario() {
    let p = install(false);
    let live = PathBuf::from(std::env::var("SAKJO_LIVE").unwrap());
    let scope = scope::Scope::system();
    let store = scope.store.clone();
    assert!(store.starts_with(&live), "Sakjo data must be redirected");
    // Cancelled in the second stage, although the first one reported success.
    fs::write(live.join("cancel"), b"").unwrap();
    let before = tree(&p.dir);
    let e = removal::run(&p.app, false).err().expect("not removed");
    assert!(e.contains("without removing"), "{e}");
    assert_eq!(tree(&p.dir), before);
    fs::remove_file(live.join("cancel")).unwrap();
    // Completed. Sakjo must have waited for the relaunched copy.
    let done = removal::run(&p.app, false).unwrap();
    assert!(!p.dir.join("app.exe").exists());
    let all = inventory().unwrap();
    assert!(!all.iter().any(|a| a.id == p.app.id));
    let plan = detect::scan(&scope, &p.app, &all, &done.memory, Mode::Leftover, true).unwrap();
    let titles: Vec<_> = plan.candidates.iter().map(|c| &c.title).collect();
    println!("LIVE leftovers {titles:#?}");
    let every: HashSet<_> = (0..plan.candidates.len()).collect();
    let data = live
        .join(r"AppData\Roaming")
        .join(p.dir.file_name().unwrap());
    let docs = live.join("Documents");
    let (left, kept) = (tree(&p.dir), tree(&docs));
    assert_eq!(left.len(), 2);
    let r = broker::execute(&scope, &plan, &every, &all).unwrap();
    assert!(r.failed.is_empty(), "{:?}", r.failed);
    assert!(!p.dir.exists() && !data.exists());
    assert_eq!(tree(&docs), kept, "personal files stay");
    // Nothing is left to find, also not from the saved record.
    let found = history::leftovers(scope::Scope::system(), &all, true);
    assert!(!found.iter().any(|f| f.0.id.ends_with(&p.app.id)));
    let h = engine::history(&scope).remove(0);
    assert_eq!(h.status, Status::Complete);
    assert!(broker::undo(&scope, &h.tx.id).unwrap().failed.is_empty());
    assert_eq!(tree(&p.dir), left);
    assert!(data.join("settings.json").exists());
    // The saved record finds the restored leftovers again, as after a restart of Sakjo.
    let found = history::leftovers(scope::Scope::system(), &all, true);
    let again = found.iter().find(|f| f.0.id.ends_with(&p.app.id)).unwrap();
    let r = broker::execute(
        &scope,
        &again.1,
        &(0..again.1.candidates.len()).collect(),
        &all,
    );
    assert!(r.unwrap().failed.is_empty());
    let id = engine::history(&scope)
        .into_iter()
        .find(|e| e.status == Status::Complete)
        .unwrap()
        .tx
        .id;
    assert!(broker::purge(&scope, &id).unwrap() > 0);
    assert!(!p.dir.exists());
}
#[test]
#[ignore = "scenario, started by its parent test"]
fn force_scenario() {
    let p = install(true);
    let live = PathBuf::from(std::env::var("SAKJO_LIVE").unwrap());
    let scope = scope::Scope::system();
    assert!(scope.store.starts_with(&live));
    assert!(removal::command(&p.app).is_err(), "uninstaller is missing");
    let all = inventory().unwrap();
    let before = tree(&live.join(r"AppData\Local\Programs"));
    let mem = detect::remember(&scope, &p.app, &all);
    let plan = detect::scan(&scope, &p.app, &all, &mem, Mode::Force, true).unwrap();
    let every: HashSet<_> = (0..plan.candidates.len()).collect();
    let r = broker::execute(&scope, &plan, &every, &all).unwrap();
    assert!(r.failed.is_empty(), "{:?}", r.failed);
    assert!(!p.dir.exists());
    assert!(!inventory().unwrap().iter().any(|a| a.id == p.app.id));
    assert_eq!(tree(&live.join("Documents")).len(), 1);
    let h = engine::history(&scope).remove(0);
    assert!(broker::undo(&scope, &h.tx.id).unwrap().failed.is_empty());
    assert_eq!(tree(&live.join(r"AppData\Local\Programs")), before);
    assert!(
        inventory().unwrap().contains(&p.app),
        "registration restored exactly"
    );
}
#[test]
fn vendor_uninstall_then_leftovers() {
    isolated("vendor_scenario")
}
#[test]
fn force_and_restore() {
    isolated("force_scenario")
}
/// Removes the product and is killed on the way. Started several times by the scenario below.
#[test]
#[ignore = "started as the interrupted process"]
fn interrupted_removal() {
    let live = PathBuf::from(std::env::var("SAKJO_LIVE").unwrap());
    let key = std::env::var("SAKJO_FIXTURE_KEY").unwrap();
    let scope = scope::Scope::system();
    assert!(scope.store.starts_with(&live));
    let all = inventory().unwrap();
    let app = all.iter().find(|a| a.id.ends_with(&key)).unwrap();
    let mem = detect::remember(&scope, app, &all);
    let plan = detect::scan(&scope, app, &all, &mem, Mode::Force, true).unwrap();
    let every: HashSet<_> = (0..plan.candidates.len()).collect();
    fs::write(live.join("started"), b"").unwrap();
    broker::execute(&scope, &plan, &every, &all).unwrap();
}
/// The process is terminated by Windows at different moments. A new process must restore all.
#[test]
#[ignore = "scenario, started by its parent test"]
fn killed_scenario() {
    let p = install(true);
    let live = PathBuf::from(std::env::var("SAKJO_LIVE").unwrap());
    for i in 0..600 {
        fs::write(p.dir.join(format!("part{i:03}.dll")), i.to_string()).unwrap()
    }
    let scope = scope::Scope::system();
    assert!(scope.store.starts_with(&live));
    let whole = |d: &Path| tree(d).len();
    let before = tree(&live.join("AppData").join("Local").join("Programs"));
    let app = p.app.clone();
    let (mut midway, mut rounds) = (0, vec![]);
    for removed in [1, 40, 150, 300, 450, 590] {
        let _ = fs::remove_file(live.join("started"));
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "interrupted_removal", "--ignored"])
            .spawn()
            .unwrap();
        let count = || {
            fs::read_dir(&p.dir).map_or(0, |d| {
                d.flatten()
                    .filter(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        n.starts_with("part") && n.ends_with(".dll")
                    })
                    .count()
            })
        };
        let begin = std::time::Instant::now();
        while count() + removed > 600 && child.try_wait().unwrap().is_none() {
            assert!(begin.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_micros(300));
        }
        let _ = child.kill();
        child.wait().unwrap();
        let left = count();
        let h = engine::history(&scope).remove(0);
        midway += usize::from(h.status == Status::Interrupted && left > 0 && left < 600);
        rounds.push((left, format!("{:?}", h.status)));
        let r = broker::undo(&scope, &h.tx.id).unwrap();
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        let now = tree(&live.join("AppData").join("Local").join("Programs"));
        assert!(now == before, "{} of {} files", now.len(), before.len());
        assert!(inventory().unwrap().contains(&app));
        assert_eq!(whole(&live.join("Documents")), 1);
    }
    println!("LIVE killed {midway} of 6 midway, files left when killed: {rounds:?}");
    assert!(midway >= 4);
}
#[test]
fn killed_and_restored() {
    isolated("killed_scenario")
}
