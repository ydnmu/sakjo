//! One-shot elevated helper. The normal process never sends commands or paths to execute.
//! It names a product and the resources the user selected. The helper detects everything
//! again with its own rights and acts only on the intersection, after showing what it will do.
use super::*;
use detect::{Memory, Mode, Plan};
use engine::Report;
use scope::Scope;
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Task {
    /// Run the registered vendor uninstaller.
    Uninstall,
    Apply,
    Undo,
    Purge,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub task: Task,
    pub app: App,
    pub mode: Mode,
    pub deep: bool,
    pub quiet: bool,
    /// Labels of the reviewed machine-wide operations.
    pub targets: Vec<String>,
    pub transaction: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Exit(u32),
    Report(Report),
    Freed(u64),
    Refused(String),
}
fn fail(s: impl Into<String>) -> io::Error {
    io::Error::other(s.into())
}
fn results(scope: &Scope) -> PathBuf {
    scope.machine_store.parent().unwrap().join("results")
}
fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
/// Parent side. Waits for the helper, which Windows starts only after consent.
pub fn call(scope: &Scope, r: &Request) -> io::Result<Response> {
    use windows_sys::Win32::{
        Foundation::*,
        System::Threading::*,
        UI::Shell::{
            SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
        },
    };
    let bytes = serde_json::to_vec(&(
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos() as u64,
        r,
    ))?;
    let hash = engine::sha256(&bytes);
    let dir = data().join("requests");
    fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{hash}.json"));
    fs::write(&file, bytes)?;
    let exe = env::current_exe()?;
    let (exe, verb) = (wide(&exe.to_string_lossy()), wide("runas"));
    // The hash travels on the command line, so the file cannot be replaced after consent.
    let args = wide(&format!("--broker \"{}\" {hash}", file.display()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: verb.as_ptr(),
        lpFile: exe.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: 1,
        ..Default::default()
    };
    let started = unsafe { ShellExecuteExW(&mut info) } != 0 && !info.hProcess.is_null();
    let error = io::Error::last_os_error();
    if started {
        unsafe {
            WaitForSingleObject(info.hProcess, INFINITE);
            CloseHandle(info.hProcess);
        }
    }
    let _ = fs::remove_file(&file);
    if !started {
        return Err(if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            fail("Administrator approval was declined. Nothing changed.")
        } else {
            error
        });
    }
    let answer = results(scope).join(format!("{hash}.json"));
    engine::trusted(answer.parent().unwrap())?;
    let b = fs::read(answer)
        .map_err(|_| fail("The administrator helper ended without a result. Check History."))?;
    Ok(serde_json::from_slice(&b)?)
}
/// Child side.
pub fn main(file: &str, hash: &str) -> io::Result<()> {
    let scope = Scope::system();
    if !scope.elevated {
        return Err(fail("Not elevated"));
    }
    if !valid_hash(hash) {
        return Err(fail("Invalid request"));
    }
    let file = Path::new(file);
    if !fs::metadata(file)?.is_file() || fs::metadata(file)?.len() > 64 << 20 {
        return Err(fail("Invalid request"));
    }
    let b = fs::read(file)?;
    if engine::sha256(&b) != hash.to_lowercase() {
        return Err(fail("Request changed after approval"));
    }
    let (_, mut r): (u64, Request) = serde_json::from_slice(&b)?;
    // App::search is derived and skipped on the wire. Restore it before
    // comparing every registration field with the elevated inventory.
    r.app.index();
    let out = results(&scope);
    engine::private(&out, true)?;
    let answer = handle(&scope, &r, &inventory().map_err(fail)?, confirm)
        .unwrap_or_else(|e| Response::Refused(e.to_string()));
    // Results are single use. Remove those of earlier runs.
    for e in fs::read_dir(&out)?.flatten() {
        let _ = fs::remove_file(e.path());
    }
    fs::write(
        out.join(format!("{hash}.json")),
        serde_json::to_vec(&answer)?,
    )
}
fn confirm(text: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            wide(text).as_ptr(),
            wide(concat!(env!("PRODUCT_NAME"), " administrator operation")).as_ptr(),
            MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND,
        ) == IDOK
    }
}
fn memories(scope: &Scope) -> PathBuf {
    scope.machine_store.parent().unwrap().join("memories")
}
fn memory_file(scope: &Scope, id: &str) -> PathBuf {
    memories(scope).join(format!("{}.json", &engine::sha256(id.as_bytes())[..32]))
}
pub(crate) fn handle(
    scope: &Scope,
    r: &Request,
    all: &[App],
    confirm: impl Fn(&str) -> bool,
) -> io::Result<Response> {
    let live = all.iter().find(|a| a.id == r.app.id);
    match r.task {
        Task::Uninstall => {
            let a = live.ok_or_else(|| fail("Product is no longer registered"))?;
            if *a != r.app || !a.id.starts_with("Machine ") {
                return Err(fail("Registration changed"));
            }
            let (exe, args) = if r.quiet {
                removal::quiet(a).ok_or_else(|| fail("No supported quiet command"))?
            } else {
                removal::command(a).map_err(fail)?
            };
            // A program an ordinary user can replace must not run with administrator rights.
            if !scope.folders.iter().any(|f| {
                f.machine && f.base == scope::Base::Programs && scope::within(&exe, &f.path)
            }) {
                return Err(fail(
                    "The uninstaller is outside the protected program folders and will not be elevated",
                ));
            }
            let mem = detect::remember(scope, a, all);
            engine::private(&memories(scope), !scope.is_fixture())?;
            fs::write(memory_file(scope, &a.id), serde_json::to_vec(&mem)?)?;
            Ok(Response::Exit(removal::wait_tree(&exe, &args, a.path())?))
        }
        Task::Apply => {
            let app = match (r.mode, live) {
                (Mode::Force, Some(a)) if *a == r.app => a.clone(),
                (Mode::Leftover, None) => r.app.clone(),
                _ => return Err(fail("Registration changed. Review again.")),
            };
            // Records from the unprivileged request are never used. Only this helper's own.
            let mem: Memory = if r.mode == Mode::Force {
                detect::remember(scope, &app, all)
            } else {
                fs::read(memory_file(scope, &app.id))
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or_default()
            };
            let plan = detect::scan(scope, &app, all, &mem, r.mode, r.deep).map_err(fail)?;
            let tx = intersect(scope, &plan, &r.targets)
                .ok_or_else(|| fail("The administrator check did not confirm any selected item"))?;
            let mut text = format!(
                "{}\n{}\n\nMove or remove {} machine-wide items:\n",
                tx.name,
                tx.mode,
                tx.ops.len()
            );
            for o in tx.ops.iter().take(14) {
                text.push_str(&format!("\n{}", o.label()))
            }
            if tx.ops.len() > 14 {
                text.push_str(&format!("\n… and {} more", tx.ops.len() - 14))
            }
            text.push_str("\n\nEverything except closed programs can be restored from History.");
            if !confirm(&text) {
                return Err(fail("Cancelled. Nothing changed."));
            }
            let missing: Vec<_> = {
                let have: HashSet<_> = tx.ops.iter().map(|o| o.label()).collect();
                r.targets
                    .iter()
                    .filter(|t| !have.contains(*t))
                    .cloned()
                    .collect()
            };
            let mut report = tx.apply(scope)?;
            for m in missing {
                report
                    .failed
                    .push((m, "Not confirmed by the administrator check. Kept.".into()))
            }
            Ok(Response::Report(report))
        }
        Task::Undo | Task::Purge => {
            let e = engine::find(scope, &r.transaction)?;
            if !e.tx.machine {
                return Err(fail("Not a machine transaction"));
            }
            let undo = r.task == Task::Undo;
            if !confirm(&format!(
                "{}\n{}\n\n{} {} items?",
                e.tx.name,
                e.tx.mode,
                if undo {
                    "Restore"
                } else {
                    "Permanently delete the quarantined files of"
                },
                e.tx.ops.len()
            )) {
                return Err(fail("Cancelled. Nothing changed."));
            }
            if undo {
                e.tx.undo(scope).map(Response::Report)
            } else {
                e.tx.purge(scope).map(Response::Freed)
            }
        }
    }
}
/// The helper's own findings, limited to what was reviewed.
fn intersect(scope: &Scope, plan: &Plan, targets: &[String]) -> Option<engine::Transaction> {
    let want: HashSet<&str> = targets.iter().map(String::as_str).collect();
    let every = (0..plan.candidates.len()).collect();
    let mut tx = plan
        .transactions(scope, &every)
        .into_iter()
        .find(|t| t.machine)?;
    tx.ops.retain(|o| want.contains(o.label().as_str()));
    (!tx.ops.is_empty()).then_some(tx)
}
/// Applies a reviewed plan. Machine-wide parts go through the helper first.
pub fn execute(
    scope: &Scope,
    plan: &Plan,
    selected: &HashSet<usize>,
    all: &[App],
) -> io::Result<Report> {
    let live = all.iter().find(|a| a.id == plan.app.id);
    let current = match plan.mode {
        Mode::Force => live == Some(&plan.app),
        Mode::Leftover => live.is_none(),
    };
    if !current {
        return Err(fail("Registration changed. Review again."));
    }
    let txs = plan.transactions(scope, selected);
    if txs.is_empty() {
        return Err(fail("Nothing selected"));
    }
    // A product installed after the review may own something in the plan now.
    for b in all
        .iter()
        .filter(|b| b.id != plan.app.id && !b.dir.is_empty())
    {
        if scope.refuse(b.path()).is_none()
            && txs
                .iter()
                .flat_map(|t| &t.ops)
                .any(|o| matches!(o, engine::Op::File(f) if scope::within(&f.path, b.path())))
        {
            return Err(fail(format!(
                "{} uses this folder now. Review again.",
                b.name
            )));
        }
    }
    let mut total = Report::default();
    for mut tx in txs {
        // An incomplete earlier part keeps the registration, so removal can be repeated.
        if !total.failed.is_empty()
            && let Some(own) = engine::own_key(&plan.app)
        {
            tx.ops
                .retain(|o| !matches!(o, engine::Op::Key(l, _) if *l == own));
            if tx.ops.is_empty() {
                continue;
            }
        }
        if tx.machine && !scope.elevated && !scope.is_fixture() {
            match call(
                scope,
                &Request {
                    task: Task::Apply,
                    app: plan.app.clone(),
                    mode: plan.mode,
                    deep: plan.deep,
                    quiet: false,
                    targets: tx.ops.iter().map(|o| o.label()).collect(),
                    transaction: String::new(),
                },
            )? {
                Response::Report(r) => total.absorb(r),
                Response::Refused(e) => return Err(fail(e)),
                _ => return Err(fail("Unexpected helper response")),
            }
        } else {
            total.absorb(tx.apply(scope)?)
        }
    }
    Ok(total)
}
fn manage(scope: &Scope, id: &str, task: Task) -> io::Result<Response> {
    let e = engine::find(scope, id)?;
    if e.tx.machine && !scope.elevated && !scope.is_fixture() {
        return call(
            scope,
            &Request {
                task,
                app: e.tx.app.clone(),
                mode: Mode::Leftover,
                deep: false,
                quiet: false,
                targets: vec![],
                transaction: id.into(),
            },
        );
    }
    if task == Task::Undo {
        e.tx.undo(scope).map(Response::Report)
    } else {
        e.tx.purge(scope).map(Response::Freed)
    }
}
pub fn undo(scope: &Scope, id: &str) -> io::Result<Report> {
    match manage(scope, id, Task::Undo)? {
        Response::Report(r) => Ok(r),
        Response::Refused(e) => Err(fail(e)),
        _ => Err(fail("Unexpected helper response")),
    }
}
pub fn purge(scope: &Scope, id: &str) -> io::Result<u64> {
    match manage(scope, id, Task::Purge)? {
        Response::Freed(n) => Ok(n),
        Response::Refused(e) => Err(fail(e)),
        _ => Err(fail("Unexpected helper response")),
    }
}
