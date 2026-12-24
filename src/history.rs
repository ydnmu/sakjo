//! Products that are no longer registered, found from Sakjo's own records and from
//! installer logs that were left behind.
use super::*;
use detect::{Memory, Mode, Plan};
use scope::Scope;
use std::io;

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub app: App,
    pub memory: Memory,
}
fn folder(scope: &Scope) -> PathBuf {
    scope.store.parent().unwrap_or(&scope.store).join("removed")
}
/// Saved before a vendor uninstaller runs, because it deletes its own records.
pub fn keep(scope: &Scope, app: &App, memory: &Memory) -> io::Result<()> {
    use std::io::Write;
    let d = folder(scope);
    fs::create_dir_all(&d)?;
    let name = &engine::sha256(app.id.as_bytes())[..32];
    let tmp = d.join(format!("{name}.{}.tmp", std::process::id()));
    let mut f = fs::File::create(&tmp)?;
    f.write_all(&serde_json::to_vec(&Record {
        app: app.clone(),
        memory: memory.clone(),
    })?)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, d.join(format!("{name}.json")))
}
pub fn records(scope: &Scope) -> Vec<Record> {
    fs::read_dir(folder(scope))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect()
}
/// Inno Setup logs whose product is registered nowhere.
pub fn orphans(scope: &Scope, all: &[App]) -> Vec<Record> {
    let mut out = vec![];
    let registered = |id: &str| {
        let key = format!("{id}_is1");
        all.iter().any(|a| {
            a.id.split_once('\\')
                .is_some_and(|x| x.1.eq_ignore_ascii_case(&key))
        }) || scope.views().iter().any(|(h, v)| {
            scope
                .open(
                    &scope::Loc::new(
                        *h,
                        *v,
                        format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}"),
                    ),
                    KEY_READ,
                )
                .is_ok()
        })
    };
    for f in scope
        .folders
        .iter()
        .filter(|f| f.base == scope::Base::Programs)
    {
        let mut todo = vec![(f.path.clone(), 0)];
        while let Some((d, depth)) = todo.pop() {
            for m in installers::logs(&d) {
                if depth == 0 || registered(&m.id) || m.id.is_empty() {
                    continue;
                }
                let mut app = App {
                    id: format!(
                        "{} 64\\{}_is1",
                        if f.machine { "Machine" } else { "User" },
                        m.id
                    ),
                    name: m.name.clone(),
                    dir: d.display().to_string(),
                    kind: "Historical".into(),
                    ..Default::default()
                };
                app.index();
                out.push(Record {
                    memory: Memory {
                        manifest: m,
                        roots: vec![d.clone()],
                        recorded: true,
                        ..Default::default()
                    },
                    app,
                })
            }
            if depth < 2 {
                todo.extend(
                    fs::read_dir(&d)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                        .map(|e| (e.path(), depth + 1)),
                )
            }
        }
    }
    out
}
fn launchable(d: &Path) -> bool {
    fs::read_dir(d).into_iter().flatten().flatten().any(|e| {
        let n = e.file_name().to_string_lossy().to_lowercase();
        n.ends_with(".exe") && !n.starts_with("unins")
    })
}
/// Reviewable plans for every product known to be gone.
pub fn leftovers(scope: Scope, all: &[App], deep: bool) -> Vec<(App, Plan)> {
    let scope = scope.caching();
    let mut rows = records(&scope);
    if !scope.is_fixture() {
        for a in [read("missing.json"), read("before.json")]
            .into_iter()
            .flatten()
            .flatten()
        {
            rows.push(Record {
                app: a,
                memory: Memory::default(),
            })
        }
    }
    rows.extend(orphans(&scope, all));
    let mut seen = HashSet::new();
    let mut out = vec![];
    for mut r in rows {
        // An update may register the same product again under another key.
        let present = all.iter().any(|b| {
            detect::same_registration(&r.app, b)
                || !r.app.dir.is_empty()
                    && scope::lower(r.app.path()) == scope::lower(b.path())
                    && detect::same_product(&r.app, b)
        });
        if present || !seen.insert(r.app.id.to_lowercase()) {
            continue;
        }
        if !matches!(r.app.kind.as_str(), "EXE" | "MSI" | "Historical") {
            continue;
        }
        if r.memory.traced.is_empty() {
            r.memory.traced = trace::recall(&scope, &r.app.id)
        }
        let Ok(mut plan) = detect::scan(&scope, &r.app, all, &r.memory, Mode::Leftover, deep)
        else {
            continue;
        };
        if r.app.kind == "Historical" && launchable(r.app.path()) {
            // Copied or restored programs can work without any registration.
            for c in &mut plan.candidates {
                c.class = ownership::Class::Probable;
                c.evidence.push(detect::Evidence {
                    source: "programs".into(),
                    detail: "Programs are still present. This may be a working copy.".into(),
                    weight: -40,
                })
            }
        }
        if plan.candidates.is_empty() {
            continue;
        }
        let certain = plan.recommended().len();
        let mut a = r.app;
        a.id = format!("Removed {}", a.id);
        a.kind = "Verified remnants".into();
        a.issue = format!("{} leftovers, {certain} confirmed", plan.candidates.len());
        a.protected = true;
        a.command.clear();
        a.quiet.clear();
        a.index();
        out.push((a, plan))
    }
    out
}
