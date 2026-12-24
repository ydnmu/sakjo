//! Installation tracking. Compares folder, key, service and task names before and after a new
//! registration appears. Concurrent activity can be included, so this is supporting evidence.
use super::*;
use scope::{Loc, Scope};
use std::{collections::BTreeSet, io};

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Footprint {
    pub time: u64,
    pub names: BTreeSet<String>,
}
fn folder(scope: &Scope) -> PathBuf {
    scope.store.parent().unwrap_or(&scope.store).join("traces")
}
pub fn capture(scope: &Scope) -> Footprint {
    let mut names = BTreeSet::new();
    for f in &scope.folders {
        for e in fs::read_dir(&f.path).into_iter().flatten().flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let p = e.path();
            names.insert(p.display().to_string());
            if p.is_dir() && scope.refuse(&p).is_none() {
                names.extend(
                    fs::read_dir(&p)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                        .take(200)
                        .map(|e| e.path().display().to_string()),
                )
            }
        }
    }
    for (hive, view) in scope.views() {
        let base = Loc::new(hive, view, "Software");
        let Ok(k) = scope.open(&base, KEY_READ) else {
            continue;
        };
        for n in k.enum_keys().flatten() {
            let l = base.child(&n);
            names.insert(l.label());
            if ["classes", "microsoft", "wow6432node", "policies"]
                .contains(&n.to_lowercase().as_str())
            {
                continue;
            }
            if let Ok(c) = k.open_subkey(&n) {
                names.extend(
                    c.enum_keys()
                        .flatten()
                        .take(200)
                        .map(|m| l.child(&m).label()),
                )
            }
        }
    }
    Footprint {
        time: std::time::UNIX_EPOCH.elapsed().unwrap().as_secs(),
        names,
    }
}
fn write(p: &Path, v: &impl Serialize) -> io::Result<()> {
    fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec(v)?)?;
    fs::rename(tmp, p)
}
fn record(scope: &Scope, id: &str) -> PathBuf {
    folder(scope).join(format!("{}.json", &engine::sha256(id.as_bytes())[..32]))
}
/// Call after every inventory. Records a trace only when exactly one product is new.
pub fn observe(scope: &Scope, old: &[App], new: &[App]) -> io::Result<()> {
    let added: Vec<_> = new
        .iter()
        .filter(|a| a.kind != "MSIX" && !old.iter().any(|b| b.id == a.id))
        .collect();
    let base = folder(scope).join("footprint.json");
    let before = fs::read(&base)
        .ok()
        .and_then(|b| serde_json::from_slice::<Footprint>(&b).ok());
    if before.is_some() && added.is_empty() && old.len() == new.len() {
        return Ok(());
    }
    let now = capture(scope);
    if let (Some(b), [app]) = (&before, added.as_slice()) {
        let fresh: Vec<_> = now.names.difference(&b.names).cloned().collect();
        if !fresh.is_empty() {
            write(&record(scope, &app.id), &(app.id.clone(), fresh))?
        }
    }
    write(&base, &now)
}
pub fn recall(scope: &Scope, id: &str) -> Vec<String> {
    fs::read(record(scope, id))
        .ok()
        .and_then(|b| serde_json::from_slice::<(String, Vec<String>)>(&b).ok())
        .filter(|x| x.0 == id)
        .map(|x| x.1)
        .unwrap_or_default()
}
