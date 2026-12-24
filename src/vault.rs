//! Deliberately narrow, reversible removal. Never recursively delete a tree.
use super::*;
use std::{
    io::{self, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
};
use windows_sys::Win32::Storage::FileSystem::*;
#[derive(Debug, Serialize, Deserialize, Clone, Eq, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    id: disk::Identity,
    modified: u64,
    len: u64,
    #[serde(default)]
    pub allocation: u64,
    #[serde(default)]
    pub registration: Option<registration::Snapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<bindings::Binding>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub app: App,
    pub cache: bool,
    pub files: Vec<Item>,
    pub after: bool,
}
impl Item {
    pub fn reason(&self, p: &Plan) -> String {
        let basis = if p.cache {
            "Known cache subfolder and temporary extension"
        } else if self.path == icon(&p.app) {
            "Matching product folder and main image"
        } else if companion(&p.app).as_ref() == Some(&self.path) {
            "Registered uninstaller in matching companion directory"
        } else {
            "Product-prefixed binary in audited installation tree"
        };
        format!(
            "{basis}. Single link, volume {}, file {}, {} allocated bytes.",
            self.id.0, self.id.1, self.allocation
        )
    }
}
fn reject(s: &str) -> io::Error {
    io::Error::other(s)
}
fn lock(p: &Path, dir: bool) -> io::Result<fs::File> {
    let f = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | if dir { 0 } else { DELETE })
        .share_mode(if dir {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        } else {
            0
        })
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(p)?;
    let m = f.metadata()?;
    if m.is_dir() != dir
        || m.file_attributes()
            & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_OFFLINE)
            != 0
    {
        return Err(reject("Protected or linked path"));
    }
    Ok(f)
}
fn identify(f: &fs::File, p: &Path) -> io::Result<Item> {
    let (id, s) = disk::info(f)?;
    if s.NumberOfLinks != 1 {
        return Err(reject("Shared link"));
    }
    let m = f.metadata()?;
    Ok(Item {
        path: p.to_owned(),
        id,
        modified: m.last_write_time(),
        len: m.len(),
        allocation: s.AllocationSize.max(0) as u64,
        registration: None,
        bindings: vec![],
    })
}
pub fn icon(a: &App) -> PathBuf {
    let s = a
        .icon
        .rsplit_once(',')
        .filter(|(_, x)| x.trim().parse::<i32>().is_ok())
        .map_or(a.icon.as_str(), |(p, _)| p);
    PathBuf::from(s.trim().trim_matches('"'))
}
fn portable(a: &App) -> bool {
    a.kind == "Portable"
        && a.id == a.dir
        && a.path().parent() == Some(Path::new(&expand(r"%USERPROFILE%\PortableApps")))
}
fn companion(a: &App) -> Option<PathBuf> {
    companion_in(a, Path::new(&expand(r"%LOCALAPPDATA%")))
}
fn companion_in(a: &App, base: &Path) -> Option<PathBuf> {
    if a.kind != "EXE" {
        return None;
    }
    let (exe, _) = removal::parse(&a.command).ok()?;
    let dir = exe.parent()?;
    if dir == a.path()
        || dir.parent() != Some(base)
        || !dir.file_name()?.eq_ignore_ascii_case(metadata::display(a))
        || !exe
            .file_name()?
            .to_string_lossy()
            .to_lowercase()
            .starts_with("unins")
        || !disk::plain(&exe)
        || !exe.is_file()
    {
        return None;
    }
    Some(exe)
}
fn eligible(a: &App, all: &[App]) -> io::Result<PathBuf> {
    let base = PathBuf::from(expand(r"%LOCALAPPDATA%\Programs"));
    let root = a.path();
    let exe = icon(a);
    let standalone = portable(a);
    let mut policy = a.clone();
    if standalone {
        policy.protected = false
    }
    if (!standalone
        && (a.kind != "EXE"
            || !a.id.starts_with("User 64\\")
            || a.publisher.is_empty()
            || a.publisher.eq_ignore_ascii_case(&a.name)
            || root.parent() != Some(base.as_path())))
        || removal::blocked(&policy)
        || a.name.len() < 3
        || !root
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(metadata::display(a)))
        || !disk::plain(root)
        || exe.parent() != Some(root)
        || !exe
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        || !disk::plain(&exe)
        || disk::overlap(a, all)
        || all.iter().any(|b| {
            b.id != a.id
                && format!("{} {}", b.icon, b.command)
                    .to_lowercase()
                    .contains(&a.dir.to_lowercase())
        })
    {
        return Err(reject(
            "Requires a unique per-user Programs folder matching the product, publisher metadata and a direct registered product EXE. Shared or protected locations are excluded.",
        ));
    }
    if let Some(second) = companion(a) {
        let mut alt = a.clone();
        alt.dir = second.parent().unwrap().display().to_string();
        if disk::overlap(&alt, all)
            || !evidence::references(&alt).is_empty()
            || all.iter().any(|b| {
                b.id != a.id
                    && format!("{} {}", b.command, b.icon)
                        .to_lowercase()
                        .contains(&alt.dir.to_lowercase())
            })
        {
            return Err(reject("Companion directory has other consumers"));
        }
    }
    let owned = bindings::capture(&exe)?;
    if standalone && !owned.is_empty() {
        return Err(reject("Portable app has registered integrations"));
    }
    if let Some(other) = evidence::references(a)
        .into_iter()
        .find(|s| !owned.iter().any(|b| b.label() == *s))
    {
        return Err(reject(&format!("Preserved integration: {other}")));
    }
    Ok(exe)
}
pub fn plan(a: &App, cache: bool) -> io::Result<Plan> {
    if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } != 0 {
        return Err(reject("Run without elevation"));
    }
    let all = inventory().map_err(reject_owned)?;
    plan_in(a, cache, &all)
}
pub(crate) fn plan_in(a: &App, cache: bool, all: &[App]) -> io::Result<Plan> {
    if !all.contains(a) {
        return Err(reject("Registration changed"));
    }
    let exe = eligible(a, all)?;
    if portable(a) && cache {
        return Err(reject("Portable data is preserved"));
    }
    prepare_files(a, cache, exe)
}
fn prepare_files(a: &App, cache: bool, exe: PathBuf) -> io::Result<Plan> {
    let mut paths = vec![];
    if cache {
        for d in ["Cache", "GPUCache", "Code Cache"] {
            let p = a.path().join(d);
            if !disk::plain(&p) {
                continue;
            }
            for entry in fs::read_dir(p)? {
                let p = entry?.path();
                if p.extension().is_some_and(|x| {
                    x.eq_ignore_ascii_case("cache") || x.eq_ignore_ascii_case("tmp")
                }) {
                    paths.push(p)
                }
            }
        }
    } else {
        paths = binaries(a, &exe)?;
    }
    paths.sort_by_key(|p| (p == &exe, p.clone()));
    let mut files = vec![];
    for p in paths {
        if let Some(c) = ownership::dependency(&p) {
            return Err(reject(&format!("Preserving {c:?} file {}", p.display())));
        }
        if held(&p).try_exists()? {
            return Err(reject("Existing quarantine found. Review History first."));
        }
        let mut item = identify(&lock(&p, false).map_err(|e| locks::explain(&p, e))?, &p)?;
        if !cache && p == exe && !portable(a) {
            item.bindings = bindings::capture(&exe)?;
            item.registration = Some(registration::Snapshot::capture(a)?)
        }
        files.push(item)
    }
    if files.is_empty() {
        return Err(reject("No eligible unlocked files"));
    }
    Ok(Plan {
        app: a.clone(),
        cache,
        files,
        after: false,
    })
}
fn reject_owned(s: String) -> io::Error {
    reject(&s)
}
const SUFFIX: &str = ".sakjo-quarantine";
fn held(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(SUFFIX);
    s.into()
}
fn transfer(item: &Item, undo: bool, journal: &Path) -> io::Result<()> {
    let backup = held(&item.path);
    let (from, to) = if undo {
        (&backup, &item.path)
    } else {
        (&item.path, &backup)
    };
    if !local(from)
        || from
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || from.to_str().is_none()
    {
        return Err(reject("Invalid path"));
    }
    if to.try_exists()? {
        return Err(reject("Destination already exists"));
    }
    let _dirs: Vec<_> = from
        .ancestors()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .skip(1)
        .map(|p| lock(p, true))
        .collect::<io::Result<_>>()?;
    if !undo && ownership::dependency(from).is_some() {
        return Err(reject("Dependency status changed"));
    }
    let f = lock(from, false).map_err(|e| locks::explain(from, e))?;
    let mut expected = item.clone();
    if expected.allocation == 0 {
        expected.allocation = disk::info(&f)?.1.AllocationSize.max(0) as u64;
    }
    expected.registration = None;
    expected.bindings.clear();
    if identify(&f, &item.path)? != expected {
        return Err(reject("File changed"));
    }
    let tx = if let Some(snap) = &item.registration {
        if undo && snap.check(true).is_ok() {
            None
        } else {
            let tx = snap.stage(undo)?;
            for b in &item.bindings {
                b.stage(&item.path, undo, &tx)?
            }
            Some(tx)
        }
    } else {
        None
    };
    let mut log = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(journal)?;
    writeln!(
        log,
        "\n{}",
        serde_json::to_string(&(if undo { "restore" } else { "prepare" }, item))?
    )?;
    log.sync_all()?;
    let name = wide(to.to_str().unwrap());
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
        if SetFileInformationByHandle(f.as_raw_handle(), FileRenameInfo, r.cast(), len as u32) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    drop(f);
    if identify(&lock(to, false)?, &item.path)? != expected {
        return Err(reject("Destination verification failed"));
    }
    if let Some(tx) = tx {
        tx.commit().map_err(|e| {
            reject(&format!(
                "File moved, registry transaction incomplete: {e}. See History."
            ))
        })?;
    }
    if let Some(snap) = &item.registration {
        snap.check(undo)?;
        for b in &item.bindings {
            b.check(undo)?
        }
    }
    writeln!(
        log,
        "{}",
        serde_json::to_string(&(if undo { "restored" } else { "held" }, item))?
    )?;
    log.sync_all()
}
pub fn apply(p: &Plan) -> io::Result<String> {
    if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } != 0 {
        return Err(reject("Run without elevation"));
    }
    let _guard = operation_guard()?;
    let result = apply_inner(p);
    let summary = match &result {
        Ok(s) => s.clone(),
        Err(e) => e.to_string(),
    };
    removal::log(&format!(
        "{} | {} | {}",
        p.app.name,
        if p.cache { "Cache" } else { "Force" },
        summary
    ))
    .map_err(|e| reject(&format!("{summary}. History unavailable: {e}")))?;
    result
}
fn apply_inner(p: &Plan) -> io::Result<String> {
    if p.files.is_empty() {
        return Err(reject("No selection"));
    }
    if p.after {
        if !p.cache
            || p.files.iter().any(|i| {
                i.registration.is_some() || !i.bindings.is_empty() || !cache_item(&p.app, &i.path)
            })
        {
            return Err(reject("Invalid leftover plan"));
        }
        ensure_gone(&p.app)?;
    } else {
        let fresh = plan(&p.app, p.cache)?;
        if (!p.cache && *p != fresh)
            || (p.cache && !p.files.iter().all(|i| fresh.files.contains(i)))
        {
            return Err(reject("Plan changed. Review again."));
        }
    }
    fs::create_dir_all(data())?;
    if !p.cache {
        batch(&p.files, &data().join("vault.jsonl"), || {
            let all = inventory().map_err(reject_owned)?;
            if !all.contains(&p.app) {
                return Err(reject("Product changed during quarantine"));
            }
            let image = eligible(&p.app, &all)?;
            if bindings::capture(&image)? != p.files.last().unwrap().bindings {
                return Err(reject("Integrations changed"));
            }
            Ok(())
        })?;
    } else {
        batch(&p.files, &data().join("vault.jsonl"), || {
            if p.after {
                return ensure_gone(&p.app);
            }
            let all = inventory().map_err(reject_owned)?;
            if !all.contains(&p.app) {
                return Err(reject("Product changed during cache quarantine"));
            }
            eligible(&p.app, &all).map(|_| ())
        })?;
    }
    Ok(format!(
        "{} files quarantined in place. No space freed. {}",
        p.files.len(),
        if portable(&p.app) {
            "Portable product binaries moved. Settings and user data preserved."
        } else if p.cache {
            "Only selected cache files were moved."
        } else {
            "Uninstall registration removed and verified. Restore both from History."
        }
    ))
}
pub fn pending() -> Vec<Item> {
    let raw = fs::read(data().join("vault.jsonl")).unwrap_or_default();
    recoverable(&raw, recovery_root)
}
fn recovery_root(item: &Item) -> bool {
    item.path.starts_with(expand(r"%LOCALAPPDATA%\Programs"))
        || (item.registration.is_none()
            && item.bindings.is_empty()
            && (item.path.starts_with(expand(r"%USERPROFILE%\PortableApps"))
                || item.path.starts_with(expand(r"%LOCALAPPDATA%"))))
}
fn recoverable(raw: &[u8], allowed: impl Fn(&Item) -> bool) -> Vec<Item> {
    let mut v = vec![];
    let mut seen = HashSet::new();
    for line in raw.split(|b| *b == b'\n').rev() {
        if let Ok((op, item)) = serde_json::from_slice::<(String, Item)>(line)
            && matches!(op.as_str(), "restored" | "prepare" | "held")
            && seen.insert(item.path.clone())
            && op != "restored"
            && allowed(&item)
            && (held(&item.path).is_file()
                || item
                    .registration
                    .as_ref()
                    .is_some_and(|s| s.check(false).is_ok() && item.path.is_file()))
        {
            v.push(item)
        }
    }
    v.reverse();
    v
}
pub fn restore(i: &Item) -> io::Result<()> {
    if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } != 0 {
        return Err(reject("Run without elevation"));
    }
    let _guard = operation_guard()?;
    if !pending().contains(i) {
        return Err(reject("Missing receipt"));
    }
    if !held(&i.path).exists()
        && let Some(s) = &i.registration
    {
        let f = lock(&i.path, false)?;
        let mut expected = i.clone();
        expected.registration = None;
        expected.bindings.clear();
        if identify(&f, &i.path)? != expected {
            return Err(reject("File changed"));
        }
        let tx = s.stage(true)?;
        for b in &i.bindings {
            b.stage(&i.path, true, &tx)?
        }
        tx.commit()?;
        for b in &i.bindings {
            b.check(true)?
        }
        return s.check(true);
    }
    transfer(i, true, &data().join("vault.jsonl"))
}
fn batch(files: &[Item], journal: &Path, recheck: impl Fn() -> io::Result<()>) -> io::Result<()> {
    for (i, item) in files.iter().enumerate() {
        let ready = if i + 1 == files.len() {
            recheck()
        } else {
            Ok(())
        };
        if let Err(e) = ready.and_then(|_| transfer(item, false, journal)) {
            let mut failures = 0;
            for old in files[..i].iter().rev() {
                if transfer(old, true, journal).is_err() {
                    failures += 1
                }
            }
            return Err(reject(&format!(
                "Stopped at {} ({e}). {} earlier moves rolled back. Check History for unfinished recovery.",
                item.path.display(),
                i - failures
            )));
        }
    }
    Ok(())
}
fn binaries(a: &App, exe: &Path) -> io::Result<Vec<PathBuf>> {
    collect_binaries(a, exe, companion(a))
}
fn collect_binaries(a: &App, exe: &Path, extra: Option<PathBuf>) -> io::Result<Vec<PathBuf>> {
    if !exe
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case(metadata::display(a)))
    {
        return Err(reject("Product image mismatch"));
    }
    let mut out = vec![exe.to_owned()];
    let mut todo = vec![a.path().to_owned()];
    if let Some(other) = extra {
        todo.push(other.parent().unwrap().to_owned());
        out.push(other)
    }
    let mut budget = 4096;
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(dir)? {
            if budget == 0 {
                return Err(reject("Bundle too large for review"));
            }
            budget -= 1;
            let entry = entry?;
            let p = entry.path();
            if p == exe || out.get(1) == Some(&p) {
                continue;
            }
            let ty = entry.file_type()?;
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if ty.is_dir()
                && matches!(
                    name.as_str(),
                    "bin" | "lib" | "resources" | "locales" | "x64" | "x86"
                )
                && disk::plain(&p)
            {
                todo.push(p);
            } else if ty.is_file()
                && p.extension().is_some_and(|e| {
                    ["dll", "pak", "mui", "exe"]
                        .iter()
                        .any(|x| e.eq_ignore_ascii_case(x))
                })
                && name
                    .strip_prefix(&metadata::display(a).to_lowercase())
                    .is_some_and(|tail| tail.starts_with(['.', '-', '_']))
                && disk::plain(&p)
                && ownership::dependency(&p).is_none()
            {
                out.push(p)
            }
        }
    }
    Ok(out)
}
fn cache_item(a: &App, p: &Path) -> bool {
    p.parent().is_some_and(|d| {
        ["Cache", "GPUCache", "Code Cache"]
            .iter()
            .any(|s| d == a.path().join(s))
    }) && p
        .extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("tmp") || v.eq_ignore_ascii_case("cache"))
}
fn ensure_gone(a: &App) -> io::Result<()> {
    if a.kind != "EXE"
        || !a.id.starts_with("User ")
        || a.publisher.is_empty()
        || a.name.len() < 3
        || !a
            .path()
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case(metadata::display(a)))
        || icon(a).parent() != Some(a.path())
        || a.path()
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(reject("No verified pre-removal record"));
    }
    let all = inventory().map_err(reject_owned)?;
    if all
        .iter()
        .any(|b| b.id == a.id || b.name.eq_ignore_ascii_case(&a.name))
        || disk::overlap(a, &all)
        || !evidence::references(a).is_empty()
        || !disk::plain(a.path())
        || removal::blocked(a)
        || a.path().parent() != Some(Path::new(&expand(r"%LOCALAPPDATA%\Programs")))
    {
        return Err(reject("Removal or ownership cannot be verified"));
    }
    Ok(())
}
pub fn leftover(mut before: Plan) -> Option<Plan> {
    if !before.cache || ensure_gone(&before.app).is_err() {
        return None;
    }
    before.files.retain(|i| {
        lock(&i.path, false)
            .and_then(|f| identify(&f, &i.path))
            .is_ok_and(|x| x == *i)
    });
    before.after = true;
    (!before.files.is_empty()).then_some(before)
}
pub fn available(a: &App, all: &[App]) -> (bool, bool) {
    if portable(a) {
        return (
            eligible(a, all).and_then(|exe| binaries(a, &exe)).is_ok(),
            false,
        );
    }
    if !a.id.starts_with("User ") || a.kind != "EXE" || a.dir.is_empty() {
        return (false, false);
    }
    let Ok(exe) = eligible(a, all) else {
        return (false, false);
    };
    let force = binaries(a, &exe).is_ok() && registration::Snapshot::capture(a).is_ok();
    let cache = ["Cache", "GPUCache", "Code Cache"].iter().any(|s| {
        let p = a.path().join(s);
        disk::plain(&p)
            && fs::read_dir(p)
                .into_iter()
                .flatten()
                .flatten()
                .any(|e| cache_item(a, &e.path()))
    });
    (force, cache)
}
pub fn remember(p: &Plan) -> io::Result<()> {
    let dir = data().join("reviews");
    fs::create_dir_all(&dir)?;
    let file = dir.join(format!(
        "{}.json",
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(file)?;
    serde_json::to_writer(&mut f, p)?;
    f.sync_all()
}
pub fn reviews() -> Vec<(App, Plan)> {
    let mut results = vec![];
    for e in fs::read_dir(data().join("reviews"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if !e.file_type().is_ok_and(|t| t.is_file())
            || !e.metadata().is_ok_and(|m| m.len() < 4_000_000)
        {
            continue;
        }
        let Some(p) = fs::read(e.path())
            .ok()
            .and_then(|b| serde_json::from_slice::<Plan>(&b).ok())
        else {
            continue;
        };
        if !p.cache
            || !p.after
            || p.files.iter().any(|i| {
                i.registration.is_some() || !i.bindings.is_empty() || !cache_item(&p.app, &i.path)
            })
        {
            continue;
        }
        if let Some(p) = leftover(p) {
            let mut a = p.app.clone();
            a.kind = "Verified remnants".into();
            a.issue = format!("{} cache files match pre-removal identities", p.files.len());
            a.protected = true;
            a.command.clear();
            a.quiet.clear();
            a.id = format!("Reviewed {}", a.id);
            a.index();
            results.push((a, p))
        }
    }
    results
}
#[cfg(test)]
#[path = "benchmark_fixture.rs"]
mod benchmark_fixture;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_roots() -> io::Result<()> {
        let d = tempfile::tempdir()?;
        let first = d.path().join(r"Programs\Acme");
        let second = d.path().join("Acme");
        fs::create_dir_all(&first)?;
        fs::create_dir_all(second.join("lib"))?;
        let main = first.join("Acme.exe");
        let other = second.join("uninstall.exe");
        let helper = second.join("lib/Acme-helper.dll");
        let keep = second.join("lib/Acme-framework.dll");
        for f in [&main, &other, &helper, &keep] {
            fs::write(f, "sample")?
        }
        let a = App {
            dir: first.display().to_string(),
            kind: "EXE".into(),
            command: format!("\"{}\"", other.display()),
            name: "Acme".into(),
            ..Default::default()
        };
        assert!(companion_in(&a, &first).is_none());
        let files = collect_binaries(&a, &main, companion_in(&a, d.path()))?;
        assert_eq!(files.len(), 3);
        assert!(files.contains(&main) && files.contains(&helper) && files.contains(&other));
        let items = files
            .iter()
            .rev()
            .map(|p| identify(&lock(p, false)?, p))
            .collect::<io::Result<Vec<_>>>()?;
        let journal = d.path().join("receipts");
        batch(&items, &journal, || Ok(()))?;
        assert!(keep.exists() && files.iter().all(|x| !x.exists()));
        for item in &items {
            transfer(item, true, &journal)?
        }
        assert!(files.iter().all(|x| x.exists()));
        Ok(())
    }
    #[test]
    fn combined_recovery() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("Isolated");
        fs::create_dir(&dir)?;
        let path = dir.join("Isolated.exe");
        fs::write(&path, b"disposable data")?;
        let hive = RegKey::predef(HKEY_CURRENT_USER);
        let branch = format!(
            r"Software\SakjoFixture-combined-{}",
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        );
        let (fixture, disp) = hive.create_subkey(&branch)?;
        assert_eq!(disp, REG_CREATED_NEW_KEY);
        registration::FIXTURE.with(|x| *x.borrow_mut() = Some(branch.clone()));
        let a = App {
            name: "Isolated".into(),
            id: r"User 64\Fixture".into(),
            publisher: "Example".into(),
            icon: path.display().to_string(),
            dir: dir.display().to_string(),
            kind: "EXE".into(),
            ..Default::default()
        };
        let (k, _) = fixture.create_subkey("Fixture")?;
        for (name, v) in [
            ("DisplayName", &a.name),
            ("InstallLocation", &a.dir),
            ("DisplayIcon", &a.icon),
            ("Publisher", &a.publisher),
        ] {
            k.set_value(name, v)?
        }
        drop(k);
        let bin = dir.join("bin");
        fs::create_dir(&bin)?;
        let helper = bin.join("Isolated-worker.dll");
        fs::write(&helper, b"fixture")?;
        fs::write(bin.join("shared.dll"), b"preserve")?;
        fs::write(dir.join("private.txt"), b"preserve")?;
        assert_eq!(binaries(&a, &path)?, vec![path.clone(), helper.clone()]);
        let plan = prepare_files(&a, false, path.clone())?;
        assert_eq!(plan.files.len(), 2);
        let aux = plan.files[0].clone();
        let i = plan.files[1].clone();
        assert!(aux.registration.is_none() && i.registration.is_some());
        let cache = dir.join("Cache");
        fs::create_dir(&cache)?;
        fs::write(cache.join("a.tmp"), b"temporary")?;
        fs::write(cache.join("profile.db"), b"private")?;
        let preview = prepare_files(&a, true, path.clone())?;
        assert_eq!(preview.files.len(), 1);
        assert_eq!(preview.files[0].path, cache.join("a.tmp"));
        let journal = root.path().join("log");
        let group = [aux.clone(), i.clone()];
        assert!(batch(&group, &journal, || Err(reject("stale"))).is_err());
        assert!(helper.exists() && path.exists());
        batch(&group, &journal, || Ok(()))?;
        assert!(!helper.exists() && !path.exists());
        assert!(bin.join("shared.dll").exists() && dir.join("private.txt").exists());
        assert!(fixture.open_subkey("Fixture").is_err());
        let first = fs::read_to_string(&journal)?
            .lines()
            .find(|s| s.contains("Isolated.exe"))
            .unwrap()
            .to_owned();
        fs::write(&journal, format!("{first}\n"))?;
        let (_, receipt): (String, Item) = serde_json::from_str(&first)?;
        transfer(&receipt, true, &journal)?;
        transfer(&aux, true, &journal)?;
        assert_eq!(fs::read(path)?, b"disposable data");
        assert_eq!(Some(registration::Snapshot::capture(&a)?), i.registration);
        fixture.delete_subkey("Fixture")?;
        drop(fixture);
        registration::FIXTURE.with(|x| *x.borrow_mut() = None);
        hive.delete_subkey(&branch)
    }
    #[test]
    fn safety() -> io::Result<()> {
        let d = tempfile::tempdir()?;
        let p = d.path().join("sample.cache");
        let j = d.path().join("journal");
        fs::write(&p, "x")?;
        let original = identify(&lock(&p, false)?, &p)?;
        let f = fs::OpenOptions::new().share_mode(0).read(true).open(&p)?;
        assert!(transfer(&original, false, &j).is_err());
        drop(f);
        fs::write(&p, "changed")?;
        assert!(transfer(&original, false, &j).is_err());
        fs::hard_link(&p, d.path().join("alias"))?;
        assert!(identify(&lock(&p, false)?, &p).is_err());
        assert_eq!(fs::read(p)?, b"changed");
        Ok(())
    }
    #[test]
    fn recovery() -> io::Result<()> {
        let d = tempfile::tempdir()?;
        let p = d.path().join("应用.bin");
        let j = d.path().join("journal");
        fs::write(&p, b"fixture")?;
        let i = identify(&lock(&p, false)?, &p)?;
        transfer(&i, false, &j)?;
        assert!(!p.exists());
        let mut torn = fs::read(&j)?;
        torn.extend([0xff, 0xc2, 0xb0]);
        assert_eq!(
            recoverable(&torn, |item| item.path.starts_with(d.path())),
            vec![i.clone()]
        );
        fs::write(&p, "new")?;
        assert!(transfer(&i, true, &j).is_err());
        fs::remove_file(&p)?;
        transfer(&i, true, &j)?;
        assert_eq!(fs::read(p)?, b"fixture");
        Ok(())
    }
}
