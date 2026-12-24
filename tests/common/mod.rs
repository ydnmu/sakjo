//! Shared by the tests that run real programs.
use std::{fs, path::*, process::Command};

/// Starts one scenario in a process whose profile folders are redirected.
pub fn isolated(test: &str) {
    let d = tempfile::Builder::new()
        .prefix("sakjo-live-")
        .tempdir()
        .unwrap();
    let root = d.path().canonicalize().unwrap();
    let root = root
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned();
    for f in [
        r"AppData\Local\Programs",
        r"AppData\Roaming",
        "Temp",
        "Documents",
    ] {
        fs::create_dir_all(Path::new(&root).join(f)).unwrap()
    }
    let o = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--nocapture"])
        .env("USERPROFILE", &root)
        .env("LOCALAPPDATA", format!(r"{root}\AppData\Local"))
        .env("APPDATA", format!(r"{root}\AppData\Roaming"))
        .env("TEMP", format!(r"{root}\Temp"))
        .env("TMP", format!(r"{root}\Temp"))
        .env("SAKJO_LIVE", &root)
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    println!("{text}");
    assert!(
        o.status.success() && text.contains("1 passed"),
        "{test} failed"
    );
}
pub fn tree(d: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut v = vec![];
    let mut todo = vec![d.to_owned()];
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                todo.push(e.path())
            } else {
                v.push((e.path(), fs::read(e.path()).unwrap()))
            }
        }
    }
    v.sort();
    v
}
