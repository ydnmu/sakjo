//! Real installer packages, installed per user into a temporary folder and removed again.
//! Build them first: packages/build.ps1 -Out FOLDER. Then set SAKJO_PACKAGES to that folder and run
//! cargo test --test packages real_ -- --ignored --nocapture
//! Everything runs without windows and without administrator rights.
mod common;
use common::{isolated, tree};
use sakjo::{detect::Mode, *};
use std::{
    collections::HashSet,
    fs,
    os::windows::{fs::FileTimesExt, process::CommandExt},
    path::*,
    process::Command,
    time::{Duration, SystemTime},
};
use winreg::{RegKey, enums::*};

const CV: &str = r"Software\Microsoft\Windows\CurrentVersion";
const CODE: &str = "{5A1EF1C5-0001-4C1E-8B7D-51A7E0F1C501}";
fn package(name: &str) -> PathBuf {
    let p = PathBuf::from(std::env::var("SAKJO_PACKAGES").expect("SAKJO_PACKAGES is not set"));
    assert!(p.join(name).is_file(), "{name} was not built");
    p.join(name)
}
fn live() -> PathBuf {
    PathBuf::from(std::env::var("SAKJO_LIVE").expect("run through its parent test"))
}
struct Clean(String);
impl Drop for Clean {
    fn drop(&mut self) {
        let k = RegKey::predef(HKEY_CURRENT_USER);
        if self.0 == CODE {
            let _ = k.delete_subkey_all(r"Software\SakjoFixture-msi");
            let _ = Command::new("msiexec")
                .raw_arg(format!("/x {CODE} /qn /norestart"))
                .status();
            let _ = k.delete_subkey_all(r"Software\Sakjo Fixtures\Sakjofix MSI");
            let _ = k.delete_subkey(r"Software\Sakjo Fixtures");
            return;
        }
        assert!(self.0.starts_with("SakjoFixture-"));
        let _ = k.delete_subkey_all(format!(r"{CV}\Uninstall\{}", self.0));
        if let Ok(r) = k.open_subkey_with_flags(format!(r"{CV}\Run"), KEY_ALL_ACCESS) {
            let _ = r.delete_value(&self.0);
        }
    }
}
fn listed(end: &str) -> Option<App> {
    inventory()
        .unwrap()
        .into_iter()
        .find(|a| a.id.ends_with(end))
}
/// What the program and its user write after the installation. Returns what must survive.
fn use_product(dir: &Path, name: &str) -> Vec<PathBuf> {
    let data = live().join(r"AppData\Roaming").join(name);
    let docs = live().join("Documents").join(name);
    for d in [&data, &docs, &dir.join("Cache")] {
        fs::create_dir_all(d).unwrap()
    }
    fs::write(dir.join(r"Cache\a.cache"), b"cache").unwrap();
    fs::write(
        data.join("settings.json"),
        format!("{:?}", dir.display().to_string()),
    )
    .unwrap();
    let mine = [
        docs.join("work.txt"),
        dir.join("my-signing.pfx"),
        dir.join("letter.docx"),
    ];
    let later = SystemTime::now() + Duration::from_secs(7200);
    for p in &mine {
        fs::write(p, b"personal").unwrap();
        fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_times(fs::FileTimes::new().set_created(later).set_modified(later))
            .unwrap();
    }
    mine.to_vec()
}
fn show(title: &str, p: &detect::Plan) {
    for c in &p.candidates {
        println!("REAL {title} | {:?} | {} | {}", c.class, c.title, c.why())
    }
    for k in &p.preserved {
        println!("REAL {title} | kept | {} | {}", k.resource, k.why)
    }
}
fn all(p: &detect::Plan) -> HashSet<usize> {
    (0..p.candidates.len()).collect()
}
#[test]
#[ignore = "scenario, started by its parent test"]
fn nsis_scenario() {
    let live = live();
    let scope = scope::Scope::system();
    assert!(scope.store.starts_with(&live));
    let key = format!("SakjoFixture-nsis-{}", std::process::id());
    unsafe { std::env::set_var("SAKJO_FIXTURE_KEY", &key) };
    let _clean = Clean(key.clone());
    let programs = live.join(r"AppData\Local\Programs");
    let dir = programs.join("Sakjofix NSIS");
    let s = Command::new(package("sample-nsis.exe"))
        .raw_arg(format!("/S /D={}", dir.display()))
        .status()
        .unwrap();
    assert!(s.success());
    assert!(listed(&key).is_some(), "installed product is listed");
    let mine = use_product(&dir, "Sakjofix NSIS");
    let run = || {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(format!(r"{CV}\Run"))
            .and_then(|k| k.get_value::<String, _>(&key))
            .ok()
    };
    let link =
        live.join(r"AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Sakjofix NSIS.lnk");
    assert!(run().is_some() && link.is_file());

    // Force: the uninstaller is gone and the program is running.
    let aside = live.join("uninstall.exe");
    fs::rename(dir.join("uninstall.exe"), &aside).unwrap();
    let app = listed(&key).unwrap();
    assert!(removal::command(&app).is_err());
    let before = tree(&live.join("AppData").join("Local").join("Programs"));
    let (startup, shortcut) = (run(), fs::read(&link).unwrap());
    let mut program = Command::new(dir.join("sample.exe"))
        .arg("/hold")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(700));
    assert!(
        program.try_wait().unwrap().is_none(),
        "the program is running"
    );
    let apps = inventory().unwrap();
    let mem = detect::remember(&scope, &app, &apps);
    let plan = detect::scan(&scope, &app, &apps, &mem, Mode::Force, true).unwrap();
    show("NSIS force", &plan);
    let r = broker::execute(&scope, &plan, &all(&plan), &apps).unwrap();
    assert!(r.failed.is_empty(), "{:?}", r.failed);
    assert!(program.wait().is_ok());
    assert!(listed(&key).is_none() && run().is_none() && !link.exists());
    let left: HashSet<_> = tree(&dir).into_iter().map(|x| x.0).collect();
    assert_eq!(
        left,
        mine[1..].iter().cloned().collect(),
        "only personal files stay"
    );
    assert!(mine.iter().all(|p| fs::read(p).unwrap() == b"personal"));
    let h = engine::history(&scope).remove(0);
    assert!(broker::undo(&scope, &h.tx.id).unwrap().failed.is_empty());
    assert!(tree(&programs) == before, "restored byte for byte");
    assert_eq!((run(), fs::read(&link).unwrap()), (startup, shortcut));
    assert_eq!(listed(&key).as_ref(), Some(&app));

    // The restored product still works with its own uninstaller. First the user cancels.
    fs::rename(&aside, dir.join("uninstall.exe")).unwrap();
    let app = listed(&key).unwrap();
    assert!(
        removal::quiet(&app).unwrap().1.contains("/S"),
        "recognised as NSIS"
    );
    fs::write(dir.join("cancel"), b"").unwrap();
    let e = removal::run(&app, true).err().expect("cancelled");
    println!("REAL NSIS cancel | {e}");
    assert!(dir.join("sample.exe").exists() && listed(&key).is_some());
    fs::remove_file(dir.join("cancel")).unwrap();
    let done = removal::run(&app, true).unwrap();
    println!("REAL NSIS uninstall | {}", done.text);
    assert!(!dir.join("sample.exe").exists() && listed(&key).is_none());

    let apps = inventory().unwrap();
    let plan = detect::scan(&scope, &app, &apps, &done.memory, Mode::Leftover, true).unwrap();
    show("NSIS leftovers", &plan);
    assert!(
        broker::execute(&scope, &plan, &all(&plan), &apps)
            .unwrap()
            .failed
            .is_empty()
    );
    let left: HashSet<_> = tree(&dir).into_iter().map(|x| x.0).collect();
    assert_eq!(
        left,
        mine[1..].iter().cloned().collect(),
        "only personal files stay"
    );
    assert!(!live.join(r"AppData\Roaming\Sakjofix NSIS").exists());
    assert!(mine.iter().all(|p| fs::read(p).unwrap() == b"personal"));
}
#[test]
#[ignore = "scenario, started by its parent test"]
fn msi_scenario() {
    for forgets in [false, true] {
        msi(forgets)
    }
}
/// Packages that do not look up a custom folder leave all files behind and still report success.
fn msi(forgets: bool) {
    let live = live();
    let scope = scope::Scope::system();
    assert!(scope.store.starts_with(&live));
    assert!(listed(CODE).is_none(), "left over from an earlier run");
    let _clean = Clean(CODE.into());
    let dir = live.join(r"AppData\Local\Programs\Sakjofix MSI");
    let s = Command::new("msiexec")
        .raw_arg(format!(
            "/i \"{}\" /qn /norestart MSIFASTINSTALL=7 INSTALLDIR=\"{}\"",
            package("sample.msi").display(),
            dir.display()
        ))
        .status()
        .unwrap();
    assert_eq!(s.code(), Some(0));
    let app = listed(CODE).expect("installed product is listed");
    assert_eq!(app.kind, "MSI");
    assert!(dir.join("sample.exe").is_file(), "{app:?}");
    let mine = use_product(&dir, "Sakjofix MSI");
    let apps = inventory().unwrap();
    let mem = detect::remember(&scope, &app, &apps);
    println!(
        "REAL MSI record | {:?} | roots {:?}",
        mem.manifest.files, mem.roots
    );
    assert!(mem.recorded);

    // Deleting files behind Windows Installer's back would damage its records.
    let e = detect::scan(&scope, &app, &apps, &mem, Mode::Force, true).err();
    println!("REAL MSI force | {}", e.expect("refused"));

    let before = tree(&dir);
    let block = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\SakjoFixture-msi")
        .unwrap()
        .0;
    block.set_value("Block", &"1").unwrap();
    let e = removal::run(&app, true).err().expect("blocked");
    println!("REAL MSI failure | {e}");
    assert!(e.contains("1603"));
    assert!(
        tree(&dir) == before && listed(CODE).is_some(),
        "rolled back"
    );
    block.delete_value("Block").unwrap();
    if forgets {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(r"Software\Sakjo Fixtures\Sakjofix MSI", KEY_ALL_ACCESS)
            .and_then(|k| k.delete_value("Home"))
            .unwrap()
    }

    let done = removal::run(&app, true).unwrap();
    println!(
        "REAL MSI uninstall | forgets its folder: {forgets} | {}",
        done.text
    );
    assert_eq!(dir.join("sample.exe").exists(), forgets);
    assert!(listed(CODE).is_none());
    assert!(!removal::installer_known(&app));
    let apps = inventory().unwrap();
    let plan = detect::scan(&scope, &app, &apps, &done.memory, Mode::Leftover, true).unwrap();
    show("MSI leftovers", &plan);
    let left = tree(&dir);
    assert!(
        broker::execute(&scope, &plan, &all(&plan), &apps)
            .unwrap()
            .failed
            .is_empty()
    );
    let now: HashSet<_> = tree(&dir).into_iter().map(|x| x.0).collect();
    assert_eq!(
        now,
        mine[1..].iter().cloned().collect(),
        "only personal files stay"
    );
    assert!(!live.join(r"AppData\Roaming\Sakjofix MSI").exists());
    let h = engine::history(&scope).remove(0);
    assert!(broker::undo(&scope, &h.tx.id).unwrap().failed.is_empty());
    assert!(tree(&dir) == left, "restored byte for byte");
    assert!(
        broker::execute(&scope, &plan, &all(&plan), &apps)
            .unwrap()
            .failed
            .is_empty()
    );
    for p in &mine {
        fs::remove_file(p).unwrap()
    }
}
#[test]
#[ignore = "needs SAKJO_PACKAGES"]
fn real_nsis() {
    isolated("nsis_scenario")
}
#[test]
#[ignore = "needs SAKJO_PACKAGES"]
fn real_msi() {
    isolated("msi_scenario")
}
