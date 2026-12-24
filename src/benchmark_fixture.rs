//! Compiled only by cargo test. Never registers a product in Windows' uninstall list.
use super::*;
use std::{collections::BTreeMap, io};
struct Branch(String);
impl Drop for Branch {
    fn drop(&mut self) {
        registration::FIXTURE.with(|s| *s.borrow_mut() = None);
        if self.0.starts_with(r"Software\SakjoFixture-benchmark-") {
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&self.0);
        }
    }
}
fn snapshot(dir: &Path) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut queue = vec![dir.to_owned()];
    while let Some(d) = queue.pop() {
        for entry in fs::read_dir(d)? {
            let e = entry?;
            if e.file_type()?.is_dir() {
                queue.push(e.path());
                continue;
            }
            let path = e.path();
            files.insert(
                path.strip_prefix(dir).unwrap().display().to_string(),
                fs::read(path)?,
            );
        }
    }
    Ok(files)
}
#[test]
fn known_truth() -> io::Result<()> {
    let d = tempfile::tempdir()?;
    let root = d.path().join("Sample");
    fs::create_dir_all(root.join("bin"))?;
    fs::create_dir_all(root.join("Cache"))?;
    fs::create_dir_all(root.join("Documents"))?;
    for file in [
        r"bin\Sample-runtime.dll",
        r"bin\unrelated.dll",
        r"Cache\profile.db",
        r"Documents\Sample.exe",
        "private.txt",
    ] {
        fs::write(root.join(file), b"preserve")?;
    }
    let baseline = snapshot(&root)?;
    let name = format!(
        r"Software\SakjoFixture-benchmark-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    );
    let (keys, disposition) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(&name)?;
    assert_eq!(disposition, REG_CREATED_NEW_KEY);
    let _branch = Branch(name.clone());
    registration::FIXTURE.with(|s| *s.borrow_mut() = Some(name));
    let inventory = || registrations(&keys, "User", "64", KEY_WOW64_64KEY);
    assert!(inventory().is_empty());
    let exe = root.join("Sample.exe");
    let key = keys.create_subkey("Demo")?.0;
    for (n, v) in [
        ("DisplayName", "Sample"),
        ("Publisher", "Fixture Labs"),
        ("DisplayIcon", exe.to_str().unwrap()),
        ("InstallLocation", root.to_str().unwrap()),
    ] {
        key.set_value(n, &v)?
    }
    drop(key);
    for file in [
        r"Sample.exe",
        r"bin\Sample-worker.dll",
        r"bin\codec.dll",
        r"Cache\index.cache",
        r"Cache\scratch.tmp",
        r"Cache\opaque.blob",
    ] {
        fs::write(root.join(file), [13u8; 8192])?
    }
    let installed = snapshot(&root)?;
    let start = Instant::now();
    let apps = inventory();
    let discover = start.elapsed();
    assert_eq!(apps.len(), 1);
    let app = &apps[0];
    let start = Instant::now();
    let plan = prepare_files(app, false, exe.clone())?;
    let scan = start.elapsed();
    let allocated = disk::measure(&root, || false)?.allocated;
    let journal = d.path().join("audit");
    batch(&plan.files, &journal, || Ok(()))?;
    let after = snapshot(&root)?;
    let reclaimed = allocated as i128 - disk::measure(&root, || false)?.allocated as i128;
    assert_eq!(reclaimed, 0);
    assert!(inventory().is_empty());
    assert!(baseline.iter().all(|(k, v)| after.get(k) == Some(v)));
    let force_removed = installed.keys().filter(|k| !after.contains_key(*k)).count();
    assert_eq!(force_removed, 2);
    let leftovers: HashSet<_> = installed
        .keys()
        .filter(|k| !baseline.contains_key(*k) && after.contains_key(*k))
        .cloned()
        .collect();
    let start = Instant::now();
    let cache = prepare_files(app, true, exe)?;
    let elapsed = start.elapsed();
    let proposed: HashSet<_> = cache
        .files
        .iter()
        .map(|x| x.path.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    let tp = proposed.intersection(&leftovers).count();
    let fp = proposed.difference(&leftovers).count();
    let missed = leftovers.difference(&proposed).count();
    assert_eq!((tp, fp, missed), (2, 0, 2));
    println!(
        "BENCH discovery={discover:?} entries=1/1 baseline={} installed={} force_scan={scan:?} binaries={force_removed}/3 leftover_scan={elapsed:?} TP={tp} FP={fp} FN={missed} TN={} reclaimed={reclaimed}",
        baseline.len(),
        installed.len(),
        baseline.len()
    );
    for item in &plan.files {
        transfer(item, true, &journal)?
    }
    assert_eq!(snapshot(&root)?, installed);
    assert_eq!(inventory(), apps);
    println!("BENCH restored_files=2/2 restored_registrations=1/1 byte_equality=true");
    Ok(())
}
