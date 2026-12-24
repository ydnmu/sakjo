//! Read-only accuracy check on real installations. Installer records list exactly which files
//! a product installed. The detector runs with those records withheld and is scored on them.
use sakjo::{
    detect::{self, Memory, Mode},
    engine::Op,
    scope::{Scope, lower},
    *,
};
use std::collections::HashSet;
pub fn run() -> Result<String, String> {
    let scope = Scope::system().caching();
    let all = inventory()?;
    let apps: Vec<_> = all
        .iter()
        .filter(|a| matches!(a.kind.as_str(), "EXE" | "MSI"))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let rows = std::sync::Mutex::new((vec![], [0usize; 6]));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(a) =
                    apps.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    if let Some((line, n)) = judge(&scope, &all, a) {
                        let mut r = rows.lock().unwrap();
                        r.0.push(line);
                        r.1.iter_mut().zip(n).for_each(|(s, n)| *s += n)
                    }
                }
            });
        }
    });
    let (mut out, sum) = rows.into_inner().unwrap();
    out.sort();
    out.push(format!(
        "TOTAL products {} installed files {} recommended {} ({:.1}%) offered {} ({:.1}%) unlisted {} in other products {}",
        sum[0],
        sum[1],
        sum[2],
        100. * sum[2] as f64 / sum[1].max(1) as f64,
        sum[3],
        100. * sum[3] as f64 / sum[1].max(1) as f64,
        sum[4],
        sum[5]
    ));
    Ok(out.join("\n"))
}
/// Installed files, then recommended, offered, unlisted and foreign counts.
fn judge(scope: &Scope, all: &[App], a: &App) -> Option<(String, [usize; 6])> {
    let full = detect::remember(scope, a, all);
    if !full.recorded {
        return None;
    }
    let truth: HashSet<_> = full
        .manifest
        .files
        .iter()
        .chain(&full.manifest.replaced)
        .filter(|p| p.is_file())
        .map(|p| lower(p))
        .collect();
    if truth.is_empty() {
        return None;
    }
    // Everything the installer log or component table contributed is removed.
    let blind = Memory {
        born: full.born,
        keys: full.keys.clone(),
        images: full.images.clone(),
        ..Default::default()
    };
    // Windows Installer products are refused while installed. Judge them as plain programs.
    let mut b = a.clone();
    b.kind = "EXE".into();
    let foreign: HashSet<_> = all
        .iter()
        .filter(|o| o.id != a.id && matches!(o.kind.as_str(), "EXE" | "MSI"))
        .filter(|o| !o.dir.is_empty() && scope.refuse(o.path()).is_none())
        .map(|o| lower(o.path()))
        .collect();
    let files = |only: bool, p: &detect::Plan| -> HashSet<_> {
        p.candidates
            .iter()
            .filter(|c| !only || c.recommended())
            .flat_map(|c| &c.ops)
            .filter_map(|o| match o {
                Op::File(f) => Some(lower(&f.path)),
                _ => None,
            })
            .collect()
    };
    match detect::scan(scope, &b, all, &blind, Mode::Force, false) {
        Err(e) => Some((
            format!("{:44} {:6} skipped: {e}", a.name, truth.len()),
            [0; 6],
        )),
        Ok(p) => {
            let (best, any) = (files(true, &p), files(false, &p));
            let hit = best.intersection(&truth).count();
            let wide = any.intersection(&truth).count();
            let extra = best.difference(&truth).count();
            let wrong = any
                .iter()
                .filter(|f| {
                    foreign
                        .iter()
                        .any(|d| f.starts_with(d) && !lower(a.path()).starts_with(d))
                })
                .count();
            let missed = truth.difference(&any).next();
            Some((
                format!(
                    "{:44} {:6} recommended {:6} offered {:6} unlisted {:5} foreign {wrong}{}",
                    a.name.chars().take(44).collect::<String>(),
                    truth.len(),
                    hit,
                    wide,
                    extra,
                    missed.map_or(String::new(), |m| format!("  missed e.g. {}", m.display()))
                ),
                [1, truth.len(), hit, wide, extra, wrong],
            ))
        }
    }
}
