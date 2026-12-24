#![windows_subsystem = "windows"]
#![allow(unsafe_op_in_unsafe_fn)]
use sakjo::{
    disk::{Usage, size},
    vault::Plan,
    *,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::*,
    },
    thread,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{Console::*, LibraryLoader::*},
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};
mod motion;
mod paint;

mod evaluate;
mod review;
use paint::*;
fn cli(args: &[String]) -> Result<String, String> {
    let err = |e: std::io::Error| e.to_string();
    match args[0].as_str() {
        "--bench" => bench(),
        "--broker" if args.len() == 3 => broker::main(&args[1], &args[2])
            .map(|_| String::new())
            .map_err(err),
        "--review" if args.len() == 2 => {
            let all = inventory()?;
            let a = all
                .iter()
                .find(|a| a.id == args[1])
                .ok_or("Supply exact inventory ID")?;
            let s = scope::Scope::system();
            let m = detect::remember(&s, a, &all);
            Ok(report(&detect::scan(
                &s,
                a,
                &all,
                &m,
                detect::Mode::Force,
                true,
            )?))
        }
        "--leftovers" => Ok(
            history::leftovers(scope::Scope::system(), &inventory()?, true)
                .iter()
                .map(|(_, p)| report(p))
                .collect::<Vec<_>>()
                .join("\n\n"),
        ),
        "--evaluate" => evaluate::run(),
        "--transactions" => Ok(engine::history(&scope::Scope::system())
            .iter()
            .map(|e| {
                format!(
                    "{}  {:?}  {}  {}  {} items",
                    e.tx.id,
                    e.status,
                    e.tx.name,
                    e.tx.mode,
                    e.tx.ops.len()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")),
        "--journal" if args.len() == 2 => {
            index::journal(std::path::Path::new(&args[1])).map_err(err)
        }
        "--plan" if args.len() == 2 => {
            let all = inventory()?;
            let a = all
                .iter()
                .find(|a| a.id == args[1])
                .ok_or("Supply exact inventory ID")?;
            Ok(serde_json::to_string_pretty(&ownership::review(a, &all)).unwrap())
        }
        "--inventory" => Ok(serde_json::to_string_pretty(&inventory()?).unwrap()),
        "--export" if args.len() == 2 => {
            let a = inventory()?;
            let f = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&args[1])
                .map_err(err)?;
            serde_json::to_writer_pretty(f, &a).map_err(|e| e.to_string())?;
            Ok(format!("Exported {} applications", a.len()))
        }
        "--measure" if args.len() == 2 => Ok(serde_json::to_string_pretty(
            &disk::measure(std::path::Path::new(&args[1]), || false).map_err(err)?,
        )
        .unwrap()),
        "--track" => {
            save("before.json", &inventory()?).map_err(err)?;
            Ok("Saved baseline".into())
        }
        "--diff" => Ok(diff(&inventory()?)?.join("\n")),
        // Compatibility for the original name-based reports.
        "--deep" | "--scan" => {
            let mut v = vec![];
            let mut apps = inventory()?;
            apps.extend(evidence::historical(&apps));
            if args[0] == "--deep" {
                apps.extend(evidence::orphan_scan(&apps))
            }
            for a in apps {
                let paths = disk::remnants(&a, args[0] == "--deep");
                if !a.issue.is_empty() || paths.len() > 1 {
                    v.push((a.name, a.issue, paths))
                }
            }
            Ok(serde_json::to_string_pretty(&v).unwrap())
        }
        _ => {
            let help = concat!(
                env!("PRODUCT_NAME"),
                "   --inventory | --export PATH | --measure DIRECTORY | --bench",
                " | --track | --diff | --plan ID | --journal DIRECTORY | --review ID",
                " | --leftovers | --transactions | --evaluate"
            );
            Ok(help.into())
        }
    }
}
fn report(p: &detect::Plan) -> String {
    let mut s = format!("{}   {}", p.app.name, p.app.id);
    for c in &p.candidates {
        s.push_str(&format!(
            "\n[{:?}{}] {}   {}\n      {}",
            c.class,
            if c.machine { ", administrator" } else { "" },
            c.title,
            size(c.bytes),
            c.why()
        ))
    }
    for k in &p.preserved {
        s.push_str(&format!(
            "\n[kept, {:?}] {}\n      {}",
            k.class, k.resource, k.why
        ))
    }
    s
}
fn diff(apps: &[App]) -> Result<Vec<String>, String> {
    let old = read("before.json").map_err(|_| "Save a baseline to compare installations.")?;
    let mut v = vec![];
    for a in apps {
        match old.iter().find(|x| x.id == a.id) {
            None => v.push(format!("Added    {}    {}", a.name, a.version)),
            Some(x) if x.version != a.version => v.push(format!(
                "Changed    {}    {} → {}",
                a.name, x.version, a.version
            )),
            _ => (),
        }
    }
    for a in old {
        if !apps.iter().any(|x| x.id == a.id) {
            v.push(format!("Removed    {}    {}", a.name, a.id))
        }
    }
    if v.is_empty() {
        v.push("No identity or version changes since baseline.".into())
    }
    Ok(v)
}
const WAKE: u32 = WM_APP + 1;
enum Event {
    List(Vec<App>, bool, String),
    Options(u64, String, (bool, bool, bool, bool)),
    Size(String, Result<Usage, String>),
    Auto(u64, String, Result<Usage, String>),
    End(String),
    Info(String),
    Candidates(Vec<App>, HashMap<String, Saved>),
    Confirm(Box<Work>, String),
    Done(String),
    Icon(String, usize),
    Records(Vec<String>, Vec<Held>),
}
/// A leftover review from this version, or a cache review saved by an earlier one.
enum Saved {
    Evidence(Box<detect::Plan>),
    Cache(Box<Plan>),
}
#[derive(Clone)]
enum Held {
    /// Transaction ID, description and whether its files still occupy space.
    Group(String, String),
    Purge(String, String),
    /// Receipt written before version 0.6.
    File(Box<vault::Item>),
}
enum Work {
    Native(App),
    Batch(Vec<App>),
    Clean(Box<detect::Plan>, HashSet<usize>),
    Undo(String),
    Purge(String),
    Move(Plan),
    Restore(vault::Item),
    Baseline(Vec<App>),
}
#[derive(Clone)]
struct Pipe(usize, Sender<Event>);
impl Pipe {
    fn send(&self, e: Event) {
        if self.1.send(e).is_ok() {
            unsafe {
                PostMessageW(self.0 as HWND, WAKE, 0, 0);
            }
        }
    }
}
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Action {
    Page(usize),
    Row(usize),
    Sort(usize),
    Filter,
    Accept,
    Cancel,
    Check(usize),
    Menu,
    Choose(usize),
    Toggle,
    /// Backdrop transparency in percent.
    Level(u8),
    Theme(bool),
    /// Part of an open menu that does nothing.
    Inert,
    Quiet,
    Clear,
    Dismiss,
    Refresh,
    Measure,
    Open,
    Details,
    Uninstall,
    Force,
    Cache,
    Leftover,
    Export,
    Track,
    Undo(usize),
    Scan,
    Search,
}
struct Ui {
    h: HWND,
    edit: HWND,
    pipe: Pipe,
    rx: Receiver<Event>,
    dpi: i32,
    font: HFONT,
    apps: Vec<App>,
    base: usize,
    rows: Vec<usize>,
    selected: HashSet<String>,
    focus: String,
    query: String,
    page: usize,
    sort: usize,
    rev: bool,
    filter: usize,
    top: usize,
    motion: motion::Motion,
    visible: usize,
    status: String,
    busy: bool,
    ready: bool,
    stop: Arc<AtomicBool>,
    sizes: HashMap<String, Result<Usage, String>>,
    records: Vec<String>,
    held: Vec<Held>,
    hit: Vec<(RECT, Action)>,
    hover: Option<Action>,
    icons: HashMap<String, usize>,
    icons_tx: Sender<App>,
    start: Instant,
    first: bool,
    listed: bool,
    reviews: HashMap<String, Saved>,
    quiet: bool,
    surface: Option<Surface>,
    review: Option<review::Review>,
    options: HashMap<String, (bool, bool, bool, bool)>,
    probe: Sender<(u64, App, Arc<Vec<App>>)>,
    snapshot: Arc<Vec<App>>,
    asked: HashSet<String>,
    generation: u64,
    measured: HashSet<String>,
    auto: Sender<(u64, App)>,
    token: Arc<std::sync::atomic::AtomicU64>,
    popup: Option<(i32, i32, u8)>,
    /// The selection is shown. Off until the user picks a row.
    active: bool,
    protected: bool,
    glass: bool,
    layered: bool,
    clear: u8,
    glass_level: u8,
    fade: u8,
    hover_step: u8,
}
const FILTERS: [&str; 6] = ["All types", "EXE", "MSI", "MSIX", "Steam", "Other"];
impl Ui {
    fn refresh(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.ready = false;
        self.status = "Reading registrations…".into();
        self.options.clear();
        self.asked.clear();
        self.sizes.clear();
        self.measured.clear();
        self.generation += 1;
        self.token.store(self.generation, Ordering::Release);
        let pipe = self.pipe.clone();
        let cold = self.apps.is_empty();
        thread::spawn(move || {
            if cold && let Ok(a) = read("inventory.json") {
                pipe.send(Event::List(
                    a,
                    false,
                    "Cached inventory   /   Checking registrations…".into(),
                ))
            }
            let mut a = desktop();
            if cold {
                pipe.send(Event::List(
                    a.clone(),
                    false,
                    "Desktop loaded   /   Reading packages…".into(),
                ));
            }
            let pkg = packages();
            let mut status = "Inventory updated".to_owned();
            let ok = pkg.is_ok();
            match pkg {
                Ok(v) => a.extend(v),
                Err(e) => status = format!("Package discovery incomplete • {e}"),
            }
            a.extend(extras(&a));
            for x in &mut a {
                x.assess()
            }
            let previous = read("inventory.json");
            if ok && let Ok(old) = &previous {
                let old = old.clone();
                let mut missing = read("missing.json").unwrap_or_default();
                missing.extend(old);
                let mut seen = HashSet::new();
                missing.retain(|x| !a.iter().any(|b| b.id == x.id) && seen.insert(x.id.clone()));
                if !missing.is_empty() || data().join("missing.json").exists() {
                    let _ = save("missing.json", &missing);
                }
            }
            if ok && let Err(e) = save("inventory.json", &a) {
                status = format!("Cache error • {e}")
            }
            let now = ok.then(|| a.clone());
            pipe.send(Event::List(a, true, status));
            // After the list is on screen. Skipped entirely when nothing was added or removed.
            if let (Some(now), Ok(old)) = (now, previous) {
                let _ = trace::observe(&scope::Scope::system(), &old, &now);
            }
        });
    }
    fn current(&self) -> Option<&App> {
        self.rows
            .iter()
            .map(|&i| &self.apps[i])
            .find(|a| a.id == self.focus)
    }
    fn rebuild(&mut self) {
        let mut rows: Vec<_> = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                (self.protected || self.page == 1 || !hidden(a))
                    && a.search.contains(&self.query)
                    && (if self.page == 1 {
                        // A program that Sakjo merely cannot uninstall is not a leftover.
                        !a.issue.is_empty()
                            && !matches!(
                                a.issue.as_str(),
                                "Missing uninstall command"
                                    | "Unsupported uninstall command"
                                    | "Uninstaller inaccessible"
                            )
                    } else {
                        !matches!(
                            a.kind.as_str(),
                            "Historical" | "Candidate" | "Verified remnants"
                        )
                    })
                    && match self.filter {
                        0 => true,
                        5 => !FILTERS.contains(&a.kind.as_str()),
                        i => a.kind == FILTERS[i],
                    }
            })
            .map(|x| x.0)
            .collect();
        rows.sort_by_cached_key(|&i| {
            let a = &self.apps[i];
            let s = match self.sort {
                1 => &a.publisher,
                2 => &a.version,
                4 => &a.date,
                5 => &a.kind,
                _ => &a.name,
            };
            (
                if self.sort == 3 {
                    self.sizes
                        .get(&a.id)
                        .and_then(|r| r.as_ref().ok())
                        .map(|u| u.allocated)
                } else {
                    None
                },
                s.to_lowercase(),
            )
        });
        if self.rev {
            rows.reverse()
        }
        self.rows = rows;
        self.selected
            .retain(|id| self.rows.iter().any(|&i| self.apps[i].id == *id));
        if self.current().is_none() {
            self.focus = self
                .rows
                .first()
                .map(|&i| self.apps[i].id.clone())
                .unwrap_or_default();
            self.selected.clear();
            self.active = false;
            if !self.focus.is_empty() {
                self.selected.insert(self.focus.clone());
            }
        }
        self.clamp()
    }
    fn clamp(&mut self) {
        let last = self.count().saturating_sub(self.visible.max(1));
        self.top = self.top.min(last);
        if self.top == last {
            self.motion.offset = 0.;
        }
    }
    fn count(&self) -> usize {
        if self.page < 3 {
            self.rows.len()
        } else {
            let mid = self.split();
            match self.page {
                3 => mid.saturating_sub(1),
                4 => self.records.len().saturating_sub(mid + 1) + self.held.len(),
                _ => 0,
            }
        }
    }
    /// Where the recorded operations begin. The comparison comes before them.
    fn split(&self) -> usize {
        self.records
            .iter()
            .position(|s| s == "Operation history")
            .unwrap_or(self.records.len())
    }
    fn storage_queue(&mut self) {
        if self.page != 2 || !self.ready {
            return;
        }
        for &i in &self.rows {
            let a = &self.apps[i];
            if (!a.dir.is_empty() || !a.icon.is_empty()) && self.measured.insert(a.id.clone()) {
                let _ = self.auto.send((self.generation, a.clone()));
            }
        }
    }
    fn records(&mut self) {
        let pipe = self.pipe.clone();
        let apps = self.apps[..self.base].to_vec();
        thread::spawn(move || {
            let mut held = vec![];
            for e in engine::history(&scope::Scope::system()) {
                use engine::Status::*;
                let bytes: u64 = e.tx.ops.iter().map(|o| o.bytes()).sum();
                let text = format!("{}   {}   {} items", e.tx.name, e.tx.mode, e.tx.ops.len());
                match e.status {
                    Purged | Restored => continue,
                    Interrupted => held.push(Held::Group(
                        e.tx.id.clone(),
                        format!("Restore interrupted    {text}"),
                    )),
                    Partial => held.push(Held::Group(
                        e.tx.id.clone(),
                        format!("Retry restore    {text}"),
                    )),
                    Complete => {
                        held.push(Held::Group(e.tx.id.clone(), format!("Restore    {text}")));
                        if bytes > 0 {
                            held.push(Held::Purge(
                                e.tx.id.clone(),
                                format!("Free {} permanently    {}", size(bytes), e.tx.name),
                            ))
                        }
                    }
                }
            }
            held.extend(
                vault::pending()
                    .into_iter()
                    .map(|x| Held::File(Box::new(x))),
            );
            let mut v = diff(&apps).unwrap_or_else(|e| vec![e]);
            v.insert(0, "Installation comparison".into());
            v.push("Operation history".into());
            let logs = fs::read_to_string(data().join("history.log")).unwrap_or_default();
            if logs.is_empty() && held.is_empty() {
                v.push("No operations yet".into())
            }
            v.extend(metadata::journal(&logs));
            pipe.send(Event::Records(v, held));
        });
    }
    fn measure(&mut self, all: bool) {
        if self.busy || !self.ready {
            return;
        }
        let jobs: Vec<_> = self
            .rows
            .iter()
            .map(|&i| &self.apps[i])
            .filter(|a| all || self.selected.contains(&a.id))
            .cloned()
            .collect();
        if jobs.is_empty() {
            return;
        }
        self.busy = true;
        self.status = "Measuring allocated space   /   Esc to cancel".into();
        self.stop = Arc::default();
        let stop = self.stop.clone();
        let pipe = self.pipe.clone();
        thread::spawn(move || {
            let mut done = 0;
            let mut seen = HashMap::new();
            for a in jobs {
                let dir = metadata::inferred(&a)
                    .map(|p| p.display().to_string())
                    .unwrap_or(a.dir);
                let id = a.id;
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let r = seen
                    .entry(dir.to_lowercase())
                    .or_insert_with(|| {
                        disk::measure(std::path::Path::new(&dir), || stop.load(Ordering::Relaxed))
                            .map_err(|e| e.to_string())
                    })
                    .clone();
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if r.is_ok() {
                    done += 1
                }
                pipe.send(Event::Size(id, r))
            }
            pipe.send(Event::End(format!(
                "{}   /   {done} measured",
                if stop.load(Ordering::Relaxed) {
                    "Cancelled"
                } else {
                    "Scan finished"
                }
            )));
        });
    }
    fn present(&mut self, r: review::Review) {
        self.popup = None;
        unsafe {
            SetFocus(self.h);
            ShowWindow(self.edit, SW_HIDE);
        }
        self.hit.clear();
        self.motion.freeze();
        self.motion.review_offset = 0.;
        self.review = Some(r)
    }
    /// Selects one row, or adds and removes it with Ctrl.
    fn pick(&mut self, i: usize, add: bool) {
        let Some(&idx) = self.rows.get(i) else { return };
        let id = self.apps[idx].id.clone();
        if !add || !self.active {
            self.selected.clear()
        }
        self.active = true;
        self.fade = 0;
        unsafe {
            SetTimer(self.h, 10, 16, None);
        }
        if !self.selected.insert(id.clone()) && self.selected.len() > 1 {
            self.selected.remove(&id);
            if self.focus == id {
                self.focus = self.selected.iter().next().unwrap().clone()
            }
        } else {
            self.focus = id
        }
    }
    /// Opens the menu of a row. A row that is part of the selection keeps the selection.
    fn context(&mut self, i: usize, x: i32, y: i32) {
        let Some(&idx) = self.rows.get(i) else { return };
        let id = &self.apps[idx].id;
        if self.active && self.selected.contains(id) {
            self.focus = id.clone()
        } else {
            self.pick(i, false)
        }
        self.popup = Some((x, y, 2))
    }
    fn position(&self) -> Option<usize> {
        self.rows
            .iter()
            .position(|&i| self.apps[i].id == self.focus)
    }
    /// Moves the highlight of an open menu to the next usable entry.
    fn walk(&mut self, kind: u8, key: u16) {
        let usable: Vec<_> = self
            .entries(kind)
            .into_iter()
            .filter(|e| e.2)
            .map(|e| e.1)
            .collect();
        if usable.is_empty() {
            return;
        }
        let n = usable.len();
        let now = usable.iter().position(|a| Some(*a) == self.hover);
        self.hover = Some(
            usable[match (key, now) {
                (VK_HOME, _) | (VK_DOWN, None) => 0,
                (VK_END, _) | (VK_UP, None) => n - 1,
                (VK_UP, Some(i)) => (i + n - 1) % n,
                (_, Some(i)) => (i + 1) % n,
                _ => 0,
            }],
        )
    }
    fn action(&mut self, act: Action) {
        let pipe = self.pipe.clone();
        match act {
            Action::Search => unsafe {
                if self.page != 0 {
                    self.action(Action::Page(0));
                }
                ShowWindow(self.edit, SW_SHOW);
                SetFocus(self.edit);
            },
            Action::Refresh => self.refresh(),
            Action::Page(p) => {
                self.page = p;
                self.active = false;
                self.query.clear();
                unsafe {
                    SetWindowTextW(self.edit, wide("").as_ptr());
                }
                self.filter = 0;
                self.reset_scroll();
                self.sort = if p == 2 { 3 } else { 0 };
                self.rev = p == 2;
                self.rebuild();
                self.storage_queue();
                if p >= 3 {
                    self.records()
                }
                unsafe {
                    ShowWindow(
                        self.edit,
                        if p == 0 && !self.query.is_empty() {
                            SW_SHOW
                        } else {
                            SW_HIDE
                        },
                    );
                }
            }
            Action::Sort(i) => {
                self.rev = if self.sort == i {
                    !self.rev
                } else {
                    i == 3 || i == 4
                };
                self.sort = i;
                self.reset_scroll();
                self.rebuild()
            }
            Action::Check(i) => {
                if let Some(r) = &mut self.review
                    && i == usize::MAX
                    && let Some(Work::Clean(p, _)) = &r.work
                {
                    let best = p.recommended();
                    if !best.is_empty() && best.is_subset(&r.selected) {
                        r.selected.clear()
                    } else {
                        r.selected.extend(best)
                    }
                } else if let Some(r) = &mut self.review
                    && i == usize::MAX
                    && let Some(Work::Move(p)) = &r.work
                {
                    if r.selected.len() == p.files.len() {
                        r.selected.clear()
                    } else {
                        r.selected.extend(0..p.files.len())
                    }
                } else if let Some(r) = &mut self.review
                    && !r.selected.insert(i)
                {
                    r.selected.remove(&i);
                }
            }
            Action::Accept | Action::Cancel => {
                self.motion.freeze();
                if let Some(r) = self.review.take() {
                    if r.work.is_some() || r.refresh {
                        self.busy = false
                    }
                    unsafe {
                        if self.page == 0 && !self.query.is_empty() {
                            ShowWindow(self.edit, SW_SHOW);
                        }
                    }
                    let refresh = r.refresh;
                    if act == Action::Accept
                        && let Some(work) = r.accept()
                    {
                        self.work(work)
                    } else if refresh {
                        self.refresh()
                    }
                    unsafe {
                        PostMessageW(self.h, WAKE, 0, 0);
                    }
                }
            }
            Action::Dismiss => (),
            Action::Inert => (),
            Action::Menu => self.popup = Some((0, 54, 0)),
            Action::Filter => self.popup = Some((0, 54, 1)),
            Action::Toggle => {
                self.protected = !self.protected;
                self.reset_scroll();
                self.rebuild()
            }
            Action::Theme(on) => self.action(Action::Level(if on { self.glass_level } else { 0 })),
            Action::Level(n) => {
                if self.clear != n {
                    let was = self.clear > 0;
                    self.clear = n;
                    if was != (n > 0) {
                        self.glass = unsafe { material(self.h, self.layered && n > 0) }
                    }
                    if n > 0 { self.glass_level = n; }
                    keep_level(n, self.glass_level)
                }
            }
            Action::Quiet => self.quiet = !self.quiet,
            Action::Clear => unsafe {
                SetWindowTextW(self.edit, wide("").as_ptr());
                ShowWindow(self.edit, SW_HIDE);
                self.query.clear();
                self.reset_scroll();
                self.rebuild()
            },
            Action::Choose(n) => {
                self.filter = n;
                self.reset_scroll();
                self.rebuild()
            }
            Action::Row(i) => {
                let add = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
                self.pick(i, add)
            }
            Action::Measure => self.measure(false),
            Action::Scan if self.page == 1 && self.ready && !self.busy => {
                let apps = self.apps[..self.base].to_vec();
                self.busy = true;
                self.status = "Checking historical and unregistered paths…".into();
                thread::spawn(move || {
                    let mut v = evidence::orphan_scan(&apps);
                    let mut plans = HashMap::new();
                    for (a, p) in history::leftovers(scope::Scope::system(), &apps, true) {
                        v.retain(|c| {
                            !p.candidates
                                .iter()
                                .any(|x| x.title.starts_with(&format!("{} • ", c.dir)))
                        });
                        plans.insert(a.id.clone(), Saved::Evidence(Box::new(p)));
                        v.push(a)
                    }
                    for (a, p) in vault::reviews() {
                        plans.insert(a.id.clone(), Saved::Cache(Box::new(p)));
                        v.push(a)
                    }
                    pipe.send(Event::Candidates(dedup(v), plans))
                });
            }
            Action::Scan if self.page == 2 => self.measure(true),
            Action::Track if self.ready && !self.busy => pipe.send(Event::Confirm(
                Box::new(Work::Baseline(self.apps[..self.base].to_vec())),
                "Replace the saved comparison baseline with the current inventory?".into(),
            )),
            Action::Undo(i) if !self.busy => {
                match self.held.get(i) {
                    Some(Held::Group(id, text)) => pipe.send(Event::Confirm(
                        Box::new(Work::Undo(id.clone())),
                        format!("{text}\nPuts files, registry entries, services and tasks back without overwriting anything newer. Closed programs are not restarted."),
                    )),
                    Some(Held::Purge(id, text)) => pipe.send(Event::Confirm(
                        Box::new(Work::Purge(id.clone())),
                        format!("{text}\nPermanently deletes the quarantined files. This removal can then no longer be restored."),
                    )),
                    Some(Held::File(x)) => pipe.send(Event::Confirm(
                        Box::new(Work::Restore((**x).clone())),
                        format!(
                            "Restore {} without overwriting existing files?\n{}",
                            x.path.display(),
                            x.bindings
                                .iter()
                                .map(|b| b.describe())
                                .collect::<Vec<_>>()
                                .join("\n")
                        ),
                    )),
                    None => (),
                }
            }
            Action::Export => {
                let apps: Vec<_> = self.rows.iter().map(|&i| self.apps[i].clone()).collect();
                thread::spawn(move || {
                    let n = format!(
                        "export-{}.json",
                        std::time::UNIX_EPOCH.elapsed().unwrap().as_millis()
                    );
                    pipe.send(Event::Info(
                        save(&n, &apps)
                            .map(|_| {
                                format!(
                                    "Saved {} records\n{}",
                                    apps.len(),
                                    data().join(n).display()
                                )
                            })
                            .unwrap_or_else(|e| e.to_string()),
                    ));
                });
            }
            Action::Open => {
                let app = if self.page == 5 {
                    None
                } else {
                    self.current().cloned()
                };
                thread::spawn(move || {
                    let dir = app
                        .map(|a| metadata::inferred(&a).unwrap_or_else(|| a.path().to_owned()))
                        .unwrap_or_else(data);
                    if !local(&dir)
                        || !dir.is_dir()
                        || unsafe {
                            ShellExecuteW(
                                null_mut(),
                                wide("open").as_ptr(),
                                wide(&dir.to_string_lossy()).as_ptr(),
                                null_mut(),
                                null_mut(),
                                SW_SHOWNORMAL,
                            )
                        } as usize
                            <= 32
                    {
                        pipe.send(Event::Info("Folder unavailable".into()))
                    }
                });
            }
            Action::Leftover if !self.busy => {
                if let Some(p) = self.reviews.get(&self.focus) {
                    self.busy = true;
                    pipe.send(match p {
                        Saved::Evidence(p) => {
                            review::plan_preview((**p).clone(), "No longer installed.")
                        }
                        Saved::Cache(p) => review::preview(
                            (**p).clone(),
                            "File identities match the pre-removal record.",
                        ),
                    })
                }
            }
            Action::Details | Action::Uninstall | Action::Cache | Action::Force => {
                let Some(a) = self.current().cloned() else {
                    return;
                };
                if self.busy || !self.ready {
                    return;
                }
                self.busy = true;
                self.status = "Checking application evidence…".into();
                let group: Vec<_> = self
                    .rows
                    .iter()
                    .map(|&i| &self.apps[i])
                    .filter(|v| self.selected.contains(&v.id))
                    .cloned()
                    .collect();
                let usage = self.sizes.get(&a.id).and_then(|r| r.as_ref().ok()).cloned();
                thread::spawn(move || {
                    let event = if act == Action::Uninstall && group.len() > 1 {
                        review::batch_preview(group)
                    } else {
                        review::inspect(a, act, usage)
                    };
                    if matches!(event, Event::Info(_)) {
                        pipe.send(Event::End("Ready".into()))
                    }
                    pipe.send(event);
                });
            }
            _ => (),
        }
    }
    fn work(&mut self, w: Work) {
        self.busy = true;
        self.status = "Operation in progress…".into();
        self.hit.clear();
        let pipe = self.pipe.clone();
        let quiet = self.quiet;
        thread::spawn(move || {
            let locked = |f: &dyn Fn(&scope::Scope) -> std::io::Result<String>| {
                let _guard = operation_guard().map_err(|e| e.to_string())?;
                let r = f(&scope::Scope::system()).map_err(|e| e.to_string());
                let _ = removal::log(r.as_ref().unwrap_or_else(|e| e));
                r
            };
            let r = match w {
                Work::Clean(p, selected) => review::clean(&p, &selected),
                Work::Undo(id) => locked(&|s| {
                    broker::undo(s, &id).map(|r| {
                        if r.failed.is_empty() {
                            format!("Restored and verified. {}", r.text())
                        } else {
                            format!("Partly restored. {}", r.text())
                        }
                    })
                }),
                Work::Purge(id) => {
                    locked(&|s| broker::purge(s, &id).map(|n| format!("Freed {}", size(n))))
                }
                Work::Batch(group) => {
                    pipe.send(Event::Done(review::batch_run(group, quiet)));
                    return;
                }
                Work::Native(a) => {
                    pipe.send(review::after(a, quiet));
                    return;
                }
                Work::Move(p) => vault::apply(&p).map_err(|e| e.to_string()),
                Work::Restore(i) => vault::restore(&i)
                    .map(|_| "Verified restoration".into())
                    .map_err(|e| e.to_string()),
                Work::Baseline(a) => save("before.json", &a)
                    .map(|_| "Baseline saved".into())
                    .map_err(|e| e.to_string()),
            };
            pipe.send(Event::Done(
                r.unwrap_or_else(|e| format!("Could not complete\n{e}")),
            ));
        });
    }
    unsafe fn events(&mut self) -> bool {
        let mut repaint = false;
        while self.review.is_none()
            && let Ok(ev) = self.rx.try_recv()
        {
            match &ev {
                Event::Auto(g, id, _) => {
                    if *g == self.generation
                        && self.page < 3
                        && self
                            .rows
                            .iter()
                            .skip(self.top)
                            .take(self.visible + 1)
                            .any(|&i| self.apps[i].id == *id)
                    {
                        repaint = true
                    }
                }
                _ => repaint = true,
            }
            match ev {
                Event::List(a, last, s) => {
                    self.base = a.len();
                    self.apps = a;
                    self.status = s;
                    self.ready = last;
                    self.busy = !last;
                    self.rebuild();
                    if last {
                        self.storage_queue();
                        self.snapshot = Arc::new(self.apps.clone());
                        self.records()
                    }
                }
                Event::Candidates(v, plans) => {
                    self.reviews = plans;
                    self.apps.truncate(self.base);
                    self.apps.extend(v);
                    self.busy = false;
                    self.status = "Candidate scan finished • review only".into();
                    self.rebuild()
                }
                Event::Auto(g, id, r) => {
                    if self.generation == g {
                        self.sizes.insert(id, r);
                        if self.sort == 3 && self.page < 3 {
                            SetTimer(self.h, 11, 220, None);
                        }
                    }
                }
                Event::Size(id, r) => {
                    self.sizes.insert(id, r);
                }
                Event::End(s) => {
                    self.busy = false;
                    self.status = s;
                    self.rebuild()
                }
                Event::Options(g, id, options) => {
                    if g != self.generation {
                        continue;
                    }
                    self.options.insert(id, options);
                }
                Event::Info(s) => self.present(review::Review::new("Details", s, None, false)),
                Event::Confirm(w, s) => {
                    let (title, refresh) = match w.as_ref() {
                        Work::Clean(p, _) if p.mode == detect::Mode::Leftover => {
                            ("Clean Leftovers", true)
                        }
                        Work::Clean(..) => ("Force Uninstall", false),
                        Work::Undo(_) => ("Restore", false),
                        Work::Purge(_) => ("Free space", false),
                        Work::Move(p) if p.after => ("Clean Leftovers", true),
                        Work::Move(p) if p.cache => ("Clean Cache", false),
                        Work::Move(_) => ("Force Uninstall", false),
                        Work::Native(_) => ("Uninstall", false),
                        Work::Batch(_) => ("Batch uninstall", false),
                        Work::Restore(_) => ("Restore", false),
                        Work::Baseline(_) => ("Installation Tracker", false),
                    };
                    self.present(review::Review::new(title, s, Some(*w), refresh))
                }
                Event::Done(s) => self.present(review::Review::new("Result", s, None, true)),
                Event::Icon(id, i) => {
                    self.icons.insert(id, i);
                }
                Event::Records(v, h) => {
                    self.records = v;
                    self.held = h;
                    self.clamp()
                }
            }
        }
        repaint
    }
}
thread_local! {static UI:RefCell<Option<Ui>>=const{RefCell::new(None)};}

unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    if m == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    // EDIT can synchronously request colors during focus and layout, while
    // the caller already holds the UI borrow.
    if m == WM_CTLCOLOREDIT {
        let dc = w as HDC;
        SetTextColor(dc, WHITE);
        SetBkColor(dc, PILL);
        SetDCBrushColor(dc, PILL);
        return GetStockObject(DC_BRUSH) as isize;
    }
    if m == WM_ERASEBKGND {
        return 1;
    }
    if m == WM_GETMINMAXINFO {
        let d = GetDpiForWindow(h).max(96) as i32;
        (*(l as *mut MINMAXINFO)).ptMinTrackSize = POINT {
            x: 760 * d / 96,
            y: 530 * d / 96,
        };
        return 0;
    }
    if m == WM_DPICHANGED {
        let r = *(l as *const RECT);
        SetWindowPos(
            h,
            null_mut(),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOZORDER,
        );
        return 0;
    }
    let result = UI.with(|cell| {
        let mut state = cell.try_borrow_mut().ok()?;
        let s = state.as_mut()?;
        let x = (l as i16 as i32) * 96 / s.dpi;
        let y = ((l >> 16) as i16 as i32) * 96 / s.dpi;
        let previous = s.popup;
        let hit = || {
            s.hit
                .iter()
                .rev()
                .find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
                .map(|p| p.1)
        };
        match m {
            WM_SIZE => {
                s.dpi = GetDpiForWindow(h) as i32;
                s.motion.stop();
                let k = |v: i32| (v * s.dpi + 48) / 96;
                let mut r = RECT::default();
                GetClientRect(h, &mut r);
                MoveWindow(
                    s.edit,
                    k(paint::SEARCH_LEFT),
                    k(22),
                    (r.right - k(paint::SEARCH_LEFT) - k(paint::SEARCH_RIGHT)).max(k(70)),
                    k(22),
                    1,
                );
                s.popup = None;
                let old = s.font;
                s.font = font(k(14), 400, false);
                SendMessageW(s.edit, WM_SETFONT, s.font as usize, 1);
                // WM_SETFONT resets the native margins. Match the painted placeholder.
                SendMessageW(s.edit, 0x00d3, 3, 0); // EM_SETMARGINS, both sides
                if !old.is_null() {
                    DeleteObject(old);
                }
            }
            WM_SETTINGCHANGE | WM_DWMCOMPOSITIONCHANGED => {
                s.glass = material(h, s.layered && s.clear > 0)
            }
            WM_TIMER if w == 13 => {
                s.advance();
                if s.motion.idle() {
                    KillTimer(h, 13);
                }
            }
            WM_ACTIVATE if w & 0xffff == 0 && s.popup.is_some() => {
                s.popup = None;
                s.hover = None;
                s.hit.clear();
            }
            WM_TIMER if w == 11 => {
                KillTimer(h, 11);
                if s.sort == 3 && s.page < 3 && s.review.is_none() && s.popup.is_none() {
                    s.rebuild();
                    s.hit.clear();
                }
            }
            WM_TIMER if w == 12 => {
                s.hover_step = (s.hover_step + 1).min(4);
                if s.hover_step == 4 {
                    KillTimer(h, 12);
                }
            }
            WM_TIMER if w == 10 => {
                s.fade += 1;
                if s.fade >= 5 {
                    KillTimer(h, 10);
                }
            }
            WM_COMMAND if (w >> 16) == EN_CHANGE as usize => {
                s.active = false;
                s.popup = None;
                let mut b = [0; 512];
                let n = GetWindowTextW(s.edit, b.as_mut_ptr(), 512);
                s.query = String::from_utf16_lossy(&b[..n as usize]).to_lowercase();
                s.reset_scroll();
                s.rebuild()
            }
            WM_PAINT => {
                s.paint();
                return Some(0);
            }
            WAKE => {
                if !s.events() {
                    return Some(0);
                }
            }
            WM_LBUTTONDOWN => {
                let a = hit();
                s.motion.freeze();
                if a == Some(Action::Inert) {
                    return Some(0);
                }
                s.popup = None;
                if s.review.is_some()
                    && !matches!(a, Some(Action::Check(_) | Action::Accept | Action::Cancel))
                {
                    return Some(0);
                }
                s.hit.clear();
                SetFocus(h);
                if s.query.is_empty() {
                    ShowWindow(s.edit, SW_HIDE);
                }
                if let Some(a) = a {
                    s.action(a)
                }
            }
            WM_RBUTTONUP if s.review.is_none() => {
                // Looks below an open menu, so the next row opens its own menu at once.
                let row = s.hit.iter().find_map(|(r, a)| match a {
                    Action::Row(i) if x >= r.left && x < r.right && y >= r.top && y < r.bottom => {
                        Some(*i)
                    }
                    _ => None,
                });
                s.popup = None;
                if let Some(i) = row {
                    s.context(i, x, y)
                }
            }
            // The menu key or Shift+F10.
            WM_CONTEXTMENU if l == -1 && s.review.is_none() && s.page < 3 => {
                let Some(i) = s.position() else {
                    return Some(0);
                };
                if i < s.top || i >= s.top + s.visible {
                    s.top = i;
                    s.clamp()
                }
                s.context(
                    i,
                    72,
                    paint::ROWS + (i - s.top) as i32 * paint::PITCH + 34
                        - s.motion.offset.round() as i32,
                );
                s.hover = None;
                s.walk(2, VK_HOME)
            }
            WM_SYSKEYDOWN if w as u16 == VK_F10 && GetKeyState(VK_SHIFT as i32) >= 0 => {
                if s.review.is_none() {
                    s.action(Action::Menu);
                    s.hover = None;
                    s.walk(0, VK_HOME)
                }
            }
            0x02a3 => {
                s.hover = None;
            }
            WM_MOUSEMOVE => {
                let a = hit();
                if s.hover == a {
                    return Some(0);
                }
                s.hover = a;
                if w & 1 != 0
                    && let Some(Action::Level(_)) = a
                {
                    s.action(a.unwrap())
                }
                if matches!(a, Some(Action::Row(_))) {
                    s.hover_step = 0;
                    SetTimer(h, 12, 16, None);
                }
                let mut tr = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    ..Default::default()
                };
                TrackMouseEvent(&mut tr);
            }
            WM_MOUSEWHEEL => {
                s.popup = None;
                s.hover = None;
                let mut lines = 3u32;
                SystemParametersInfoW(
                    SPI_GETWHEELSCROLLLINES,
                    0,
                    (&mut lines as *mut u32).cast(),
                    0,
                );
                let rows = if lines == u32::MAX {
                    s.visible
                } else {
                    lines as usize
                };
                let delta = (w >> 16) as i16;
                if s.wheel(delta, rows) {
                    if !s.motion.idle() {
                        SetTimer(h, 13, 10, None);
                    }
                } else if previous.is_none() {
                    return Some(0);
                }
            }
            WM_KEYDOWN if s.review.is_some() => {
                s.motion.freeze();
                s.motion.review_offset = 0.;
                if w as u16 == VK_ESCAPE {
                    s.action(Action::Cancel)
                } else if let Some(r) = s.review.as_mut() {
                    match w as u16 {
                        VK_DOWN => r.scroll = (r.scroll + 1).min(r.limit),
                        VK_UP => r.scroll = r.scroll.saturating_sub(1),
                        VK_END => r.scroll = r.limit,
                        VK_HOME => r.scroll = 0,
                        _ => (),
                    }
                }
            }
            WM_KEYDOWN if s.popup.is_some() => {
                let kind = s.popup.unwrap().2;
                match w as u16 {
                    VK_ESCAPE => s.popup = None,
                    k @ (VK_UP | VK_DOWN | VK_HOME | VK_END) => s.walk(kind, k),
                    VK_RETURN => {
                        let chosen = s
                            .entries(kind)
                            .into_iter()
                            .find(|e| e.2 && s.hover == Some(e.1));
                        if let Some(e) = chosen {
                            s.popup = None;
                            s.hover = None;
                            s.hit.clear();
                            s.action(e.1)
                        }
                    }
                    _ => return None,
                }
            }
            WM_KEYDOWN => {
                let pos = if s.page >= 3 {
                    s.top
                } else {
                    s.position().unwrap_or(0)
                };
                match w as u16 {
                    VK_ESCAPE => {
                        if s.page > 0 && !s.busy {
                            s.action(Action::Page(0))
                        } else {
                            s.active = false;
                            s.stop.store(true, Ordering::Relaxed);
                            if s.query.is_empty() {
                                ShowWindow(s.edit, SW_HIDE);
                            }
                        }
                    }
                    VK_F5 => s.refresh(),
                    VK_RETURN if !s.active && s.page < 3 => s.action(Action::Row(pos)),
                    VK_RETURN => s.action(Action::Details),
                    k @ (VK_LEFT | VK_RIGHT) if s.page == 5 => {
                        let n = if k == VK_LEFT {
                            s.clear.saturating_sub(5)
                        } else {
                            (s.clear + 5).min(paint::CLEAR)
                        };
                        s.action(Action::Level(n))
                    }
                    70 if GetKeyState(VK_CONTROL as i32) < 0 => {
                        s.action(Action::Search);
                    }
                    VK_DOWN | VK_UP | VK_HOME | VK_END | VK_NEXT | VK_PRIOR => {
                        s.motion.stop();
                        let target = match w as u16 {
                            VK_HOME => 0,
                            VK_END => s.count(),
                            VK_NEXT => pos + s.visible,
                            VK_PRIOR => pos.saturating_sub(s.visible),
                            // The first key press shows where the selection is.
                            _ if !s.active && s.page < 3 => pos,
                            VK_UP => pos.saturating_sub(1),
                            _ => pos + 1,
                        }
                        .min(s.count().saturating_sub(1));
                        if s.page < 3 {
                            s.action(Action::Row(target));
                            if target < s.top {
                                s.top = target
                            } else if target >= s.top + s.visible {
                                s.top = (target + 1).saturating_sub(s.visible)
                            }
                        } else {
                            s.top = target;
                            s.clamp()
                        }
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
        if previous != s.popup {
            s.motion.transition(previous, s.popup, s.review.is_none());
            if !s.motion.idle() {
                SetTimer(h, 13, 10, None);
            }
        }
        InvalidateRect(h, null_mut(), 0);
        Some(0)
    });
    result.unwrap_or_else(|| DefWindowProcW(h, m, w, l))
}
// Beta 1 wrote transparency only when the user moved the slider.
fn levels(bytes: &[u8]) -> (u8, u8) {
    let settings = serde_json::from_slice::<serde_json::Value>(bytes).unwrap_or_default();
    let read = |key: &str| {
        settings[key]
            .as_u64()
            .map_or(0, |n| (n.min(paint::CLEAR.into()) / 5 * 5) as u8)
    };
    let current = read("transparency");
    let saved = read("glassLevel");
    (
        current,
        if current > 0 {
            current
        } else if saved > 0 {
            saved
        } else {
            35
        },
    )
}
#[test]
fn dark_default_and_saved_glass() {
    assert_eq!(levels(b""), (0, 35));
    assert_eq!(levels(br#"{"transparency":45}"#), (45, 45));
    assert_eq!(levels(br#"{"transparency":0,"glassLevel":55}"#), (0, 55));
    assert_eq!(levels(br#"{"transparency":100}"#), (80, 80));
}
fn keep_level(n: u8, glass_level: u8) {
    let _ = fs::create_dir_all(data());
    let _ = fs::write(
        data().join("settings.json"),
        serde_json::json!({ "transparency": n, "glassLevel": glass_level }).to_string(),
    );
}
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if !args.is_empty() && !matches!(args[0].as_str(), "--profile" | "--opaque" | "--glass") {
        unsafe {
            let out = GetStdHandle(STD_OUTPUT_HANDLE);
            if out.is_null() || out == INVALID_HANDLE_VALUE {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
        match cli(&args) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1)
            }
        }
        return;
    }
    let start = Instant::now();
    let (preload, cache) = channel();
    thread::spawn(move || {
        let _ = preload.send(read("inventory.json"));
    });
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(null_mut());
        let class = wide(concat!(env!("PRODUCT_NAME"), "InventoryWindow"));
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hIcon: LoadIconW(instance, 101usize as _),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let d = GetDpiForSystem() as i32;
        let mut area = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
        let width = (1040 * d / 96).min(area.right - area.left);
        let height = (760 * d / 96).min(area.bottom - area.top);
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            wide(env!("PRODUCT_TITLE")).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            area.left + (area.right - area.left - width) / 2,
            area.top + (area.bottom - area.top - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        if h.is_null() {
            return;
        }
        // Keep GDI's zero-alpha EDIT pixels out of the extended DWM frame.
        // Only this child gets a separate, fully opaque surface.
        let create_edit = |style| {
            CreateWindowExW(
                style,
                wide("EDIT").as_ptr(),
                null_mut(),
                WS_CHILD | ES_AUTOHSCROLL as u32,
                0,
                0,
                10,
                10,
                h,
                null_mut(),
                instance,
                null_mut(),
            )
        };
        let mut edit = create_edit(WS_EX_LAYERED);
        if edit.is_null() || SetLayeredWindowAttributes(edit, 0, 255, LWA_ALPHA) == 0 {
            if !edit.is_null() {
                DestroyWindow(edit);
            }
            edit = create_edit(0);
            if edit.is_null() {
                return;
            }
        }
        let layered = GetWindowLongW(edit, GWL_EXSTYLE) as u32 & WS_EX_LAYERED != 0;
        SendMessageW(edit, 0x1501, 1, wide(paint::SEARCH_HINT).as_ptr() as isize);
        let (tx, rx) = channel();
        let pipe = Pipe(h as usize, tx);
        let (auto, requests) = channel::<(u64, App)>();
        let token = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (probe, apps) = channel::<(u64, App, Arc<Vec<App>>)>();
        let gate = token.clone();
        let ui = pipe.clone();
        thread::spawn(move || {
            for (g, app, all) in apps {
                if gate.load(Ordering::Acquire) != g {
                    continue;
                }
                let native = if app.kind == "MSIX" {
                    !removal::blocked(&app)
                        && !app.id.starts_with("Microsoft.")
                        && app
                            .dir
                            .to_lowercase()
                            .starts_with(&expand(r"%ProgramFiles%\WindowsApps\").to_lowercase())
                } else {
                    removal::command(&app).is_ok()
                };
                let open = if app.dir.is_empty() {
                    metadata::inferred(&app).is_some()
                } else {
                    local(app.path()) && app.path().is_dir()
                };
                let cache = vault::available(&app, &all).1;
                let force = detect::available(&app);
                ui.send(Event::Options(g, app.id, (native, force, cache, open)))
            }
        });
        let current = token.clone();
        let report = pipe.clone();
        thread::spawn(move || {
            let mut index = index::Index::default();
            let mut memo = HashMap::new();
            let mut epoch = 0;
            for (g, app) in requests {
                let path = metadata::inferred(&app)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| app.dir.clone());
                let id = app.id;
                let cancelled = || current.load(Ordering::Acquire) != g;
                if cancelled() {
                    continue;
                }
                if epoch != g {
                    memo.clear();
                    epoch = g
                }
                let r = memo
                    .entry(path.to_lowercase())
                    .or_insert_with(|| {
                        index
                            .measure(std::path::Path::new(&path), cancelled)
                            .map_err(|e| e.to_string())
                    })
                    .clone();
                if !cancelled() {
                    report.send(Event::Auto(g, id, r))
                }
            }
        });
        let ic = pipe.clone();
        let (icons_tx, ir) = channel::<App>();
        thread::spawn(move || {
            for a in ir {
                let p = metadata::image(&a);
                let mut icon = metadata::package_icon(&a);
                if icon.is_null() {
                    icon = metadata::png_icon(&a)
                }
                if icon.is_null()
                    && local(&p)
                    && p.extension().is_some_and(|e| {
                        e.eq_ignore_ascii_case("exe")
                            || e.eq_ignore_ascii_case("ico")
                            || e.eq_ignore_ascii_case("dll")
                    })
                    && disk::plain(&p)
                {
                    ExtractIconExW(
                        wide(&p.to_string_lossy()).as_ptr(),
                        metadata::icon_index(&a),
                        &mut icon,
                        null_mut(),
                        1,
                    );
                }
                ic.send(Event::Icon(a.id, icon as usize))
            }
        });
        let (saved, glass_level) =
            levels(&fs::read(data().join("settings.json")).unwrap_or_default());
        let clear = if args.iter().any(|x| x == "--opaque") {
            0
        } else if args.iter().any(|x| x == "--glass") {
            glass_level
        } else {
            saved
        };
        UI.with(|cell| {
            *cell.borrow_mut() = Some(Ui {
                h,
                edit,
                pipe,
                rx,
                dpi: d,
                font: null_mut(),
                apps: vec![],
                base: 0,
                rows: vec![],
                selected: HashSet::new(),
                focus: String::new(),
                query: String::new(),
                page: 0,
                sort: 0,
                rev: false,
                filter: 0,
                top: 0,
                motion: Default::default(),
                visible: 10,
                status: "Opening inventory…".into(),
                busy: false,
                ready: false,
                stop: Arc::default(),
                sizes: HashMap::new(),
                records: vec![],
                held: vec![],
                hit: vec![],
                hover: None,
                icons: HashMap::new(),
                icons_tx,
                start,
                first: true,
                listed: false,
                reviews: HashMap::new(),
                quiet: false,
                surface: None,
                review: None,
                options: HashMap::new(),
                probe,
                snapshot: Arc::default(),
                asked: HashSet::new(),
                generation: 0,
                auto,
                token,
                measured: HashSet::new(),
                popup: None,
                active: false,
                protected: false,
                layered,
                glass: material(h, layered && clear > 0),
                clear,
                glass_level,
                fade: 5,
                hover_step: 4,
            })
        });
        SendMessageW(h, WM_SIZE, 0, 0);
        if let Ok(Ok(a)) = cache.try_recv() {
            UI.with(|c| {
                let mut state = c.borrow_mut();
                let ui = state.as_mut().unwrap();
                ui.base = a.len();
                ui.apps = a;
                ui.status = "Cached inventory".into();
                ui.rebuild()
            });
        }
        ShowWindow(h, SW_SHOW);
        if !args.is_empty() {
            ShowWindow(h, SW_SHOWNOACTIVATE);
        }
        UpdateWindow(h);
        UI.with(|c| c.borrow_mut().as_mut().unwrap().refresh());
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd == edit
                && msg.message == WM_KEYDOWN
                && matches!(msg.wParam as u16, VK_ESCAPE | VK_RETURN | VK_DOWN | VK_UP)
            {
                SetFocus(h);
                InvalidateRect(h, null_mut(), 0);
                if msg.wParam != VK_RETURN as usize {
                    SendMessageW(h, WM_KEYDOWN, msg.wParam, 0);
                }
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
