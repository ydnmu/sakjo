use super::*;
pub struct Review {
    pub title: String,
    pub body: Vec<String>,
    pub work: Option<Work>,
    pub selected: HashSet<usize>,
    pub scroll: usize,
    pub limit: usize,
    pub refresh: bool,
}
impl Review {
    pub fn new(title: &str, text: String, work: Option<Work>, refresh: bool) -> Self {
        let body = text.lines().flat_map(|l| wrap(l, 72)).collect();
        Self {
            title: title.into(),
            body,
            work,
            selected: HashSet::new(),
            scroll: 0,
            limit: 0,
            refresh,
        }
    }
    pub fn accept(self) -> Option<Work> {
        let mut work = self.work?;
        if let Work::Clean(_, chosen) = &mut work {
            if self.selected.is_empty() {
                return None;
            }
            *chosen = self.selected;
        } else if let Work::Move(p) = &mut work {
            if !p.cache && self.selected.len() != p.files.len() {
                return None;
            }
            let mut n = 0;
            p.files.retain(|_| {
                n += 1;
                self.selected.contains(&(n - 1))
            });
            if p.files.is_empty() {
                return None;
            }
        }
        Some(work)
    }
}
/// Breaks behind a space or a backslash where possible. Wide characters count twice.
fn wrap(s: &str, n: usize) -> Vec<String> {
    let mut out = vec![];
    let mut line = String::new();
    let (mut used, mut cut) = (0, 0);
    for ch in s.chars() {
        let w = if ch.is_ascii() { 1 } else { 2 };
        if used + w > n {
            let at = if cut * 3 > line.len() {
                cut
            } else {
                line.len()
            };
            let rest = line.split_off(at);
            out.push(std::mem::replace(&mut line, rest));
            used = line.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
            cut = 0
        }
        line.push(ch);
        used += w;
        if matches!(ch, ' ' | '\\') {
            cut = line.len()
        }
    }
    out.push(line);
    out
}
#[test]
fn wrapping() {
    assert_eq!(wrap("", 9), [""]);
    assert_eq!(wrap("still works.", 9), ["still ", "works."]);
    assert_eq!(wrap(r"C:\Users\Name", 10), [r"C:\Users\", "Name"]);
    assert_eq!(wrap("abcdefghijkl", 5), ["abcde", "fghij", "kl"]);
    let t = "Kaldırılan öğeler geri yüklenebilir ve güvenlidir";
    assert_eq!(wrap(t, 12).concat(), t);
}
/// Review of evidence-based removal. Nothing is selected in advance.
pub fn plan_preview(p: detect::Plan, result: &str) -> Event {
    let machine = p.candidates.iter().any(|c| c.machine);
    let mut info = format!(
        "{result}{}{}\n{}\nFiles move to quarantine. Registry entries, services and tasks are backed up. Restore everything from History.",
        if result.is_empty() { "" } else { "\n" },
        p.app.name,
        p.app.id
    );
    if machine {
        info.push_str("\nMachine-wide items need administrator approval.")
    }
    if p.mode == detect::Mode::Force {
        info.push_str("\nPrefer Uninstall when the product's own uninstaller still works.")
    }
    Event::Confirm(Box::new(Work::Clean(Box::new(p), HashSet::new())), info)
}
/// One checkbox line and its evidence per candidate, then what stays and why.
pub fn plan_lines(p: &detect::Plan, selected: &HashSet<usize>) -> Vec<(String, Option<usize>)> {
    let mut v = vec![];
    let best = p.recommended();
    let all = !best.is_empty() && best.is_subset(selected);
    v.push((
        if all {
            "☑  Clear selection".into()
        } else {
            format!("☐  Select {} confirmed items", best.len())
        },
        Some(usize::MAX),
    ));
    let bytes: u64 = p
        .candidates
        .iter()
        .enumerate()
        .filter(|(i, _)| selected.contains(i))
        .map(|(_, c)| c.bytes)
        .sum();
    v.push((
        format!(
            "Selected   {}    ·    {} moved to quarantine",
            selected.len(),
            size(bytes)
        ),
        None,
    ));
    for (i, c) in p.candidates.iter().enumerate() {
        for (j, part) in wrap(&c.title, 74).into_iter().enumerate() {
            let mark = if j > 0 {
                "     "
            } else if selected.contains(&i) {
                "☑  "
            } else {
                "☐  "
            };
            v.push((format!("{mark}{part}"), Some(i)))
        }
        let note = format!(
            "{:?}{} · {}",
            c.class,
            if c.machine { " · administrator" } else { "" },
            c.why()
        );
        for part in wrap(&note, 78) {
            v.push((format!("       {part}"), None))
        }
    }
    if !p.preserved.is_empty() {
        v.push((String::new(), None));
        v.push((format!("Kept   {}", p.preserved.len()), None));
        for k in p.preserved.iter().take(80) {
            for part in wrap(&k.resource, 78) {
                v.push((format!("   {part}"), None))
            }
            v.push((format!("       {:?} · {}", k.class, k.why), None))
        }
        if p.preserved.len() > 80 {
            v.push((format!("   … {} more", p.preserved.len() - 80), None))
        }
    }
    v
}
/// Applies a reviewed plan and looks again to report what is really left.
pub fn clean(p: &detect::Plan, selected: &HashSet<usize>) -> Result<String, String> {
    let _guard = operation_guard().map_err(|e| format!("Removal lock unavailable: {e}"))?;
    let scope = scope::Scope::system();
    let all = inventory()?;
    let report = broker::execute(&scope, p, selected, &all).map_err(|e| e.to_string())?;
    let mut text = report.text();
    let after = inventory()?;
    if p.mode == detect::Mode::Force && after.iter().any(|a| a.id == p.app.id) {
        text.push_str("\nThe product is still registered.")
    } else if report.failed.is_empty() && report.reboot.is_empty() {
        text.push_str("\nVerified. Restore or free the space from History.")
    }
    removal::log(&format!("{} | {:?} | {text}", p.app.name, p.mode)).map_err(|e| e.to_string())?;
    Ok(text)
}
pub fn preview(p: Plan, result: &str) -> Event {
    let reason = if p.app.kind == "Portable" {
        "PortableApps folder and matching executable. Quarantine product binaries only. No space freed."
    } else if p.cache {
        "Recognized cache folder and product registration.\nSelected files move to quarantine. No disk space is freed."
    } else {
        "Select the entire bundle to quarantine product binaries and remove the backed-up user registration tree. No space freed."
    };
    let mut info = format!(
        "{result}\n{}\n{}\n{reason}\nOther resources stay in place. Restore in History.",
        p.app.name, p.app.id
    );
    for item in &p.files {
        for b in &item.bindings {
            info.push_str(&format!("\n{}", b.describe()))
        }
    }
    Event::Confirm(Box::new(Work::Move(p)), info)
}
pub fn inspect(a: App, act: Action, usage: Option<Usage>) -> Event {
    match act {
        Action::Details => {
            let mut s = evidence::describe(&a);
            s.push_str(&format!(
                "\nInstaller evidence • {}",
                removal::technology(&a)
            ));
            if a.kind == "EXE"
                && a.id.starts_with("User ")
                && !a.dir.is_empty()
                && let Ok(plan) = vault::plan(&a, true)
            {
                s.push_str(&format!(
                    "\nEstimated cache reclaimable after permanent disposal    {}",
                    size(plan.files.iter().map(|i| i.allocation).sum())
                ))
            }
            if let Some(p) = metadata::inferred(&a) {
                s.push_str(&format!(
                    "\nMeasured from display file folder\n{}",
                    p.display()
                ))
            }
            if let Some(u) = usage {
                s.push_str(&format!(
                    "\n\n{} logical   ·   {} allocated   ·   {} skipped",
                    size(u.logical),
                    size(u.allocated),
                    u.skipped
                ));
                for (i, n) in u.categories.iter().enumerate() {
                    if *n > 0 {
                        s.push_str(&format!("\n{}    {}", disk::LABELS[i], size(*n)))
                    }
                }
            }
            Event::Info(s)
        }
        Action::Uninstall => match removal::verify(&a) {
            Ok(()) => {
                let mut cmd = removal::command(&a)
                    .map(|(p, s)| format!("{} {s}\n{}", p.display(), evidence::signature(&p)))
                    .unwrap_or_else(|_| "Remove package for current user".into());
                if removal::machine_msi(&a) {
                    cmd.push_str("\nWindows will request elevation for this MSI product only.")
                }
                let text = format!(
                    "{}  {}\n{}\n{}\n\n{cmd}\n\nThe external uninstaller can make irreversible changes.\nOnly proceed if you trust this command and publisher.",
                    a.name, a.version, a.publisher, a.id
                );
                Event::Confirm(Box::new(Work::Native(a)), text)
            }
            Err(e) => Event::Info(e),
        },
        Action::Force => {
            let scope = scope::Scope::system();
            let plan = inventory().and_then(|all| {
                if !all.contains(&a) {
                    return Err("Registration changed. Refresh first.".into());
                }
                let mem = detect::remember(&scope, &a, &all);
                detect::scan(&scope, &a, &all, &mem, detect::Mode::Force, true)
            });
            match plan {
                Ok(p) => plan_preview(p, ""),
                Err(e) => Event::Info(e),
            }
        }
        _ => match vault::plan(&a, true) {
            Ok(p) => preview(p, ""),
            Err(e) => Event::Info(e.to_string()),
        },
    }
}
pub fn batch_preview(group: Vec<App>) -> Event {
    let all = match inventory() {
        Ok(v) => v,
        Err(e) => return Event::Info(e),
    };
    let mut rows = vec![format!(
        "{} removals in list order. Each vendor can make irreversible changes. Stop on cancellation, reboot or unverified completion. Review surviving cache files separately in Leftovers.",
        group.len()
    )];
    let mut ids = HashSet::new();
    for a in &group {
        if !ids.insert(&a.id) || (!a.dir.is_empty() && disk::overlap(a, &group)) {
            return Event::Info(
                "Duplicate or overlapping batch selection. Review separately.".into(),
            );
        }
        if let Err(e) = removal::verify_in(a, &all) {
            return Event::Info(format!("{} • {e}. Nothing launched.", a.name));
        }
        let cmd = removal::command(a)
            .map(|(p, args)| format!("{} {args}", p.display()))
            .unwrap_or_else(|_| "Current user package".into());
        rows.push(format!(
            "{}\n{}\n{}\n{}{}",
            a.name,
            a.publisher,
            a.id,
            cmd,
            if removal::machine_msi(a) {
                " (UAC)"
            } else {
                ""
            }
        ));
    }
    Event::Confirm(Box::new(Work::Batch(group)), rows.join("\n\n"))
}
fn sequential(group: Vec<App>, mut run: impl FnMut(&App) -> Result<String, String>) -> String {
    let total = group.len();
    let mut rows = vec![];
    for a in group {
        match run(&a) {
            Ok(s) => rows.push(format!("{} • {s}", a.name)),
            Err(e) => {
                rows.push(format!(
                    "{} • {e}\nStopped. {} remaining.",
                    a.name,
                    total - rows.len() - 1
                ));
                break;
            }
        }
    }
    rows.join("\n")
}
/// What the vendor left behind, judged with the records saved before it ran.
fn survivors(a: &App, memory: &detect::Memory) -> Option<detect::Plan> {
    if !matches!(a.kind.as_str(), "EXE" | "MSI") {
        return None;
    }
    let all = inventory().ok()?;
    let scope = scope::Scope::system();
    detect::scan(&scope, a, &all, memory, detect::Mode::Leftover, true)
        .ok()
        .filter(|p| !p.candidates.is_empty())
}
pub fn batch_run(group: Vec<App>, quiet: bool) -> String {
    sequential(group, |a| {
        let mut done = removal::run(a, quiet)?;
        if let Some(p) = survivors(a, &done.memory) {
            done.text.push_str(&format!(
                "\n{} leftovers found. Review them in Leftovers.",
                p.candidates.len()
            ));
        }
        Ok(done.text)
    })
}
#[test]
fn batch_stops() {
    let group = ["A", "B", "C"]
        .map(|name| App {
            name: name.into(),
            ..Default::default()
        })
        .to_vec();
    let mut seen = vec![];
    let s = sequential(group, |a| {
        seen.push(a.name.clone());
        if a.name == "B" {
            Err("Cancelled".into())
        } else {
            Ok("Verified".into())
        }
    });
    assert_eq!(seen, ["A", "B"]);
    assert!(s.contains("1 remaining"));
}
pub fn after(a: App, quiet: bool) -> Event {
    match removal::run(&a, quiet) {
        Ok(done) => match survivors(&a, &done.memory) {
            Some(p) => plan_preview(p, &done.text),
            None => Event::Done(format!("{}\nNo leftovers found.", done.text)),
        },
        Err(e) => Event::Done(format!("Could not verify completion\n{e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn leftover_preview() {
        let c = |title: &str, class, weight| detect::Candidate {
            title: title.into(),
            class,
            machine: weight == 90,
            bytes: 1024,
            evidence: vec![detect::Evidence {
                source: "manifest".into(),
                detail: "Listed in the installer record".into(),
                weight,
            }],
            ops: vec![],
        };
        let plan = detect::Plan {
            app: App::default(),
            mode: detect::Mode::Leftover,
            candidates: vec![
                c("Certain", ownership::Class::Confirmed, 90),
                c("Likely", ownership::Class::Probable, 60),
            ],
            preserved: vec![detect::Preserved {
                resource: "Diary".into(),
                class: ownership::Class::Personal,
                why: "Folder commonly holds user content".into(),
            }],
            deep: true,
        };
        let Event::Confirm(work, info) = plan_preview(plan.clone(), "Product removed") else {
            panic!()
        };
        assert!(info.contains("administrator approval"));
        let mut r = Review::new("Leftovers", info, Some(*work), true);
        assert!(r.selected.is_empty(), "nothing is selected in advance");
        assert_eq!(plan.recommended(), HashSet::from([0]));
        let lines = plan_lines(&plan, &r.selected);
        assert_eq!(lines[0].1, Some(usize::MAX));
        let text = |v: &[(String, Option<usize>)]| {
            v.iter()
                .map(|l| l.0.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let t = text(&lines);
        for s in [
            "Certain",
            "Likely",
            "Listed in the installer record",
            "Diary",
            "administrator",
        ] {
            assert!(t.contains(s), "{s}")
        }
        r.selected.insert(1);
        assert!(text(&plan_lines(&plan, &r.selected)).contains("☑  Likely"));
        let Some(Work::Clean(_, chosen)) = r.accept() else {
            panic!()
        };
        assert_eq!(chosen, HashSet::from([1]));
        let empty = Work::Clean(Box::new(plan), HashSet::new());
        assert!(
            Review::new("", String::new(), Some(empty), true)
                .accept()
                .is_none()
        );
    }
    #[test]
    fn force_requires_complete_selection() {
        let item = |path: &str| {
            serde_json::from_value(serde_json::json!({"path":path,"id":[1,2],"modified":7,"len":9}))
                .unwrap()
        };
        let mut r = Review::new(
            "Force",
            "".into(),
            Some(Work::Move(Plan {
                app: App::default(),
                files: vec![item("one"), item("two")],
                cache: false,
                after: false,
            })),
            false,
        );
        r.selected.insert(1);
        assert!(r.accept().is_none());
    }
    #[test]
    fn selection_is_explicit() {
        let item = |name: &str| {
            serde_json::from_value::<vault::Item>(
                serde_json::json!({"path":name,"id":[1,2],"modified":123,"len":7}),
            )
            .unwrap()
        };
        let plan = Plan {
            app: App::default(),
            cache: true,
            after: true,
            files: vec![item("one"), item("two")],
        };
        let build = || {
            Review::new(
                "Cache",
                String::new(),
                Some(Work::Move(plan.clone())),
                false,
            )
        };
        assert!(build().accept().is_none());
        let mut r = build();
        r.selected.insert(1);
        let Some(Work::Move(p)) = r.accept() else {
            panic!("missing selection")
        };
        assert_eq!(p.files, vec![item("two")])
    }
}
