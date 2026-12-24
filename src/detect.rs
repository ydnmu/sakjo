//! Evidence-based ownership. Each candidate carries every observation that supports it.
//!
//! Weights add up. 80 or more is Confirmed, 50 or more is Probable, anything else is reported
//! and preserved. Vetoes (another product, shared component, personal data, protected place)
//! override any score. Only Confirmed resources are ever recommended.
use super::*;
use engine::{Op, Transaction, own_key};
use installers::{Image, Manifest};
use ownership::Class;
use scope::{Hive, Loc, Scope, lower, within};
use std::{
    collections::{BTreeMap, HashMap},
    os::windows::fs::MetadataExt,
};
use windows_sys::Win32::Storage::FileSystem::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub source: String,
    pub detail: String,
    pub weight: i32,
}
fn ev(source: &str, detail: impl Into<String>, weight: i32) -> Evidence {
    Evidence {
        source: source.into(),
        detail: detail.into(),
        weight,
    }
}
fn score(e: &[Evidence]) -> i32 {
    e.iter().map(|e| e.weight).sum()
}
fn class(e: &[Evidence]) -> Class {
    match score(e) {
        80.. => Class::Confirmed,
        50.. => Class::Probable,
        _ => Class::Ambiguous,
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub title: String,
    pub class: Class,
    pub evidence: Vec<Evidence>,
    pub ops: Vec<Op>,
    pub machine: bool,
    pub bytes: u64,
}
impl Candidate {
    pub fn recommended(&self) -> bool {
        self.class == Class::Confirmed
    }
    pub fn files(&self) -> usize {
        self.ops.iter().filter(|o| matches!(o, Op::File(_))).count()
    }
    pub fn why(&self) -> String {
        let mut seen = HashSet::new();
        self.evidence
            .iter()
            .filter(|e| seen.insert(&e.detail))
            .map(|e| e.detail.as_str())
            .collect::<Vec<_>>()
            .join(" · ")
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preserved {
    pub resource: String,
    pub class: Class,
    pub why: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// The product is still registered. The complete installation is in scope.
    Force,
    /// The registration is gone. Only surviving resources are in scope.
    Leftover,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub app: App,
    pub mode: Mode,
    pub candidates: Vec<Candidate>,
    pub preserved: Vec<Preserved>,
    pub deep: bool,
}
/// Installer records and roots saved before a vendor uninstaller deletes them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Memory {
    pub manifest: Manifest,
    pub roots: Vec<PathBuf>,
    pub keys: Vec<Loc>,
    pub images: Vec<String>,
    /// Folders and keys that appeared together with the product (Installation Tracker).
    pub traced: Vec<String>,
    /// True when a manifest was found, even if it lists nothing that still exists.
    pub recorded: bool,
    /// Creation time of the main program, which marks the installation.
    pub born: Option<u64>,
}
#[derive(Clone)]
struct Root {
    path: PathBuf,
    evidence: Vec<Evidence>,
    install: bool,
}
/// Everything needed to judge one product.
struct Context<'a> {
    scope: &'a Scope,
    app: &'a App,
    others: Vec<&'a App>,
    mem: &'a Memory,
    names: Vec<String>,
    vendors: Vec<String>,
    image: Image,
    main: PathBuf,
    signer: std::sync::OnceLock<Option<String>>,
    companions: Vec<&'a App>,
}
const GENERIC: [&str; 34] = [
    "app",
    "apps",
    "application",
    "bin",
    "cache",
    "client",
    "common",
    "common files",
    "config",
    "core",
    "data",
    "desktop",
    "driver",
    "drivers",
    "games",
    "google",
    "helper",
    "install",
    "installer",
    "launcher",
    "microsoft",
    "packages",
    "program",
    "programs",
    "server",
    "service",
    "setup",
    "shared",
    "software",
    "temp",
    "tools",
    "update",
    "updater",
    "windows",
];
fn plausible(s: &str) -> bool {
    s.chars().count() >= 3
        && !s.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
        && !s.ends_with(['.', ' '])
        && !GENERIC.contains(&s.to_lowercase().as_str())
}
/// Names the product can be known by, most specific first.
pub fn names(a: &App) -> Vec<String> {
    let mut v = vec![
        a.name.trim().to_owned(),
        metadata::display(a).trim().to_owned(),
    ];
    let mut s = v[1].clone();
    // Trailing "(x64)", "(User)", "x64", "64-bit", "version 1.2" do not name a product.
    loop {
        let before = s.clone();
        if s.ends_with(')')
            && let Some((head, _)) = s.rsplit_once(" (")
        {
            s = head.trim().into()
        }
        if let Some((head, tail)) = s.rsplit_once(' ') {
            let t = tail.to_lowercase();
            let version = t.trim_start_matches('v');
            if ["x64", "x86", "arm64", "64-bit", "32-bit", "version"].contains(&t.as_str())
                || version.contains('.') && version.bytes().all(|c| c.is_ascii_digit() || c == b'.')
            {
                s = head.trim().into()
            }
        }
        if s == before {
            break;
        }
    }
    v.push(s);
    let mut seen = HashSet::new();
    v.retain(|s| plausible(s) && seen.insert(s.to_lowercase()));
    v
}
pub fn vendors(publisher: &str) -> Vec<String> {
    let mut v = vec![publisher.trim().to_owned()];
    let mut s = publisher.trim().trim_end_matches('.').to_owned();
    loop {
        let before = s.clone();
        if let Some((head, tail)) = s.rsplit_once([' ', ',']) {
            let t = tail
                .trim_matches(['.', ',', ' '])
                .to_lowercase()
                .replace('.', "");
            if [
                "inc",
                "llc",
                "ltd",
                "limited",
                "gmbh",
                "corp",
                "corporation",
                "co",
                "company",
                "sa",
                "srl",
                "bv",
                "ag",
                "ab",
                "oy",
                "sro",
                "software",
                "technologies",
                "team",
            ]
            .contains(&t.as_str())
            {
                s = head.trim_end_matches([',', ' ', '.']).into();
                v.push(s.clone())
            }
        }
        if s == before {
            break;
        }
    }
    let mut seen = HashSet::new();
    v.retain(|s| plausible(s) && seen.insert(s.to_lowercase()));
    v
}
fn is_one_of(s: &str, list: &[String]) -> bool {
    list.iter().any(|x| x.eq_ignore_ascii_case(s))
}

/// Paths mentioned in a command line or value, in order. The first is what actually runs.
pub fn targets(s: &str) -> Vec<PathBuf> {
    let s = if s.contains('%') { expand(s) } else { s.into() }.replace('/', r"\");
    let s = s.replace(r"\??\", "").replace(r"\\?\", "");
    let b: Vec<char> = s.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i + 2 < b.len() {
        let starts = b[i].is_ascii_alphabetic()
            && b[i + 1] == ':'
            && b[i + 2] == '\\'
            && (i == 0 || !b[i - 1].is_alphanumeric());
        if !starts {
            i += 1;
            continue;
        }
        let quoted = i > 0 && matches!(b[i - 1], '"' | '\'');
        let mut end = i + 3;
        while end < b.len()
            && !matches!(b[end], '"' | '<' | '>' | '|' | '*' | '?' | '\0' | ';' | ',')
            && !(quoted && b[end] == b[i - 1])
        {
            end += 1
        }
        let mut path: String = b[i..end].iter().collect();
        if !quoted {
            // Unquoted: cut behind the first program extension followed by a space.
            let l = path.to_lowercase();
            if let Some(cut) = [
                ".exe ", ".dll ", ".cmd ", ".bat ", ".sys ", ".ocx ", ".vbs ",
            ]
            .iter()
            .filter_map(|e| l.find(e))
            .min()
                && path.is_char_boundary(cut + 4)
            {
                path.truncate(cut + 4);
                end = i + path.chars().count()
            }
        }
        out.push(PathBuf::from(path.trim_end_matches([' ', '\\'])));
        i = end.max(i + 3)
    }
    out
}
/// Windows programs that only host the product's own file.
fn host(p: &Path) -> bool {
    let n = p
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    within(p, Path::new(&expand("%SystemRoot%")))
        && [
            "rundll32.exe",
            "regsvr32.exe",
            "cmd.exe",
            "wscript.exe",
            "cscript.exe",
            "powershell.exe",
            "mshta.exe",
            "conhost.exe",
        ]
        .contains(&n.as_str())
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Link {
    Owned,
    /// Started through a Windows host such as rundll32.
    Hosted,
    /// Mentioned, but something else runs.
    Mentioned,
    None,
}
fn link(s: &str, roots: &[PathBuf]) -> Link {
    let t = targets(s);
    let inside = |p: &PathBuf| roots.iter().any(|r| within(p, r));
    // "rundll32.exe C:\App\x.dll" or "tool C:\App\x" runs something without a folder.
    let line = if s.contains('%') { expand(s) } else { s.into() }.replace('/', r"\");
    let line = line.trim_start_matches([' ', '"', '\'', '@']);
    let line = line.trim_start_matches(r"\??\").trim_start_matches(r"\\?\");
    if line.get(1..3) != Some(r":\") {
        if !t.iter().any(inside) {
            return Link::None;
        }
        let first = line.split([' ', '"']).next().unwrap_or("");
        let first = first.strip_suffix(".exe").unwrap_or(first).to_owned() + ".exe";
        return if !first.contains('\\')
            && host(&PathBuf::from(expand(r"%SystemRoot%\System32")).join(first))
        {
            Link::Hosted
        } else {
            Link::Mentioned
        };
    }
    match t.first() {
        Some(p) if inside(p) => Link::Owned,
        Some(p) if host(p) && t.iter().skip(1).any(inside) => Link::Hosted,
        _ if t.iter().any(inside) => Link::Mentioned,
        _ => Link::None,
    }
}

impl<'a> Context<'a> {
    fn new(scope: &'a Scope, app: &'a App, all: &'a [App], mem: &'a Memory) -> Self {
        let others = all
            .iter()
            .filter(|b| {
                b.id != app.id
                    && !matches!(
                        b.kind.as_str(),
                        "Historical" | "Candidate" | "Verified remnants"
                    )
            })
            .collect();
        let icon = vault::icon(app);
        let main = if local(&icon) && icon.is_file() {
            icon
        } else {
            metadata::image(app)
        };
        let known = !main.as_os_str().is_empty();
        Self {
            scope,
            app,
            others,
            mem,
            names: names(app),
            vendors: vendors(&app.publisher),
            image: if known {
                installers::image(&main)
            } else {
                Default::default()
            },
            signer: Default::default(),
            main,
            companions: vec![],
        }
        .split()
    }
    fn split(mut self) -> Self {
        let (own, others) = self.others.iter().partition(|b| self.companion(b));
        (self.companions, self.others) = (own, others);
        self
    }
    /// A Windows package registered from inside this product's folder by the same publisher,
    /// such as a context menu extension. It is a part of the product, not another one.
    fn companion(&self, b: &App) -> bool {
        b.kind == "MSIX"
            && !self.app.dir.is_empty()
            && self.scope.refuse(self.app.path()).is_none()
            && within(&vault::icon(b), self.app.path())
            && vendors(&b.publisher)
                .iter()
                .any(|v| is_one_of(v, &self.vendors))
    }
    /// Another installed product that uses this folder.
    fn claimed(&self, p: &Path) -> Option<&App> {
        self.others.iter().copied().find(|b| {
            let mut used: Vec<PathBuf> = vec![];
            if !b.dir.is_empty() {
                let d = PathBuf::from(b.dir.trim_end_matches('\\'));
                // A product registered at a whole vendor or drive folder claims nothing below.
                if self.scope.refuse(&d).is_none() && within(p, &d) {
                    return true;
                }
                used.push(d)
            }
            used.push(vault::icon(b));
            used.extend(targets(&b.command));
            used.iter().any(|u| local(u) && within(u, p))
        })
    }
    /// Another installed product with the same name, for example a second edition.
    fn twin(&self, name: &str) -> bool {
        self.others.iter().any(|b| is_one_of(name, &names(b)))
    }
    fn image_matches(&self, i: &Image) -> bool {
        let product = !i.product.is_empty()
            && (i.product.eq_ignore_ascii_case(&self.image.product)
                || is_one_of(&i.product, &self.names));
        let company = !i.company.is_empty()
            && (i.company.eq_ignore_ascii_case(&self.image.company)
                || vendors(&i.company)
                    .iter()
                    .any(|v| is_one_of(v, &self.vendors)));
        product && company
    }
    fn vet(&self, root: &Root) -> Result<(), (Class, String)> {
        if let Some(why) = self.scope.refuse(&root.path) {
            return Err((Class::Protected, why.into()));
        }
        if let Some(b) = self.claimed(&root.path) {
            return Err((Class::Shared, format!("Also used by {}", b.name)));
        }
        Ok(())
    }
    fn install_roots(&self) -> Vec<Root> {
        let mut m: BTreeMap<PathBuf, Root> = BTreeMap::new();
        let mut add = |p: &Path, e: Evidence| {
            let p = PathBuf::from(p.to_string_lossy().trim_end_matches('\\'));
            if !local(&p) {
                return;
            }
            let r = m.entry(lower(&p)).or_insert(Root {
                path: p,
                evidence: vec![],
                install: true,
            });
            if !r.evidence.iter().any(|x| x.source == e.source) {
                r.evidence.push(e)
            }
        };
        let a = self.app;
        if !a.dir.is_empty() {
            add(
                a.path(),
                ev("registration", "Registered installation folder", 60),
            )
        }
        let exe = removal::parse(&a.command).ok().map(|x| x.0);
        if a.kind == "EXE" || a.kind == "Historical" {
            if let Some(d) = exe.as_deref().and_then(Path::parent) {
                add(d, ev("uninstaller", "Holds the registered uninstaller", 45))
            }
            let icon = vault::icon(a);
            if let Some(d) = icon.parent()
                && icon
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("ico"))
            {
                add(d, ev("image", "Holds the registered product image", 35))
            }
        }
        for d in &self.mem.roots {
            add(d, ev("manifest", "Named by the installer record", 90))
        }
        // Folders keyed by the product code of this registration.
        if let Some((_, key)) = a.id.split_once('\\')
            && removal::guid(key)
        {
            for f in &self.scope.folders {
                for sub in ["InstallShield Installation Information", "Package Cache"] {
                    let d = f.path.join(sub).join(key);
                    if d.is_dir() {
                        add(&d, ev("code", "Installer cache for this product code", 90))
                    }
                }
            }
        }
        // A folder inside another candidate is part of it ("bin", "uninstall").
        let all: Vec<PathBuf> = m.keys().cloned().collect();
        let mut merged: Vec<Root> = vec![];
        for (key, r) in m {
            if let Some(outer) = merged.iter_mut().find(|o| {
                let k = lower(&o.path);
                k != key
                    && key.starts_with(&k)
                    && all.contains(&k)
                    && self.scope.refuse(&o.path).is_none()
            }) {
                for e in r.evidence {
                    if !outer.evidence.iter().any(|x| x.source == e.source) {
                        outer.evidence.push(e)
                    }
                }
                continue;
            }
            merged.push(r)
        }
        // "...\Acme\bin" or "...\Acme\uninstall" alone: the product folder is the named parent.
        for r in &mut merged {
            if let Some(p) = r.path.parent()
                && p.file_name()
                    .is_some_and(|n| is_one_of(&n.to_string_lossy(), &self.names))
                && !r
                    .path
                    .file_name()
                    .is_some_and(|n| is_one_of(&n.to_string_lossy(), &self.names))
                && self.scope.refuse(p).is_none()
            {
                r.path = p.to_owned()
            }
            self.corroborate(r)
        }
        merged
    }
    fn corroborate(&self, r: &mut Root) {
        let leaf = r
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if is_one_of(&leaf, &self.names) {
            r.evidence
                .push(ev("name", "Folder has the product name", 25))
        } else if self.squash(&leaf) {
            r.evidence
                .push(ev("name", "Folder name matches the product image", 20))
        }
        if self
            .mem
            .traced
            .iter()
            .any(|t| t.eq_ignore_ascii_case(&r.path.to_string_lossy()))
        {
            r.evidence
                .push(ev("tracker", "Appeared when the product was installed", 45))
        }
        if !r.path.is_dir() {
            return;
        }
        r.evidence.extend(self.sample(&r.path))
    }
    /// "AcmeEditor" for "Acme Editor", or the stem of the main program.
    fn squash(&self, leaf: &str) -> bool {
        let clean = |s: &str| {
            s.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_lowercase()
        };
        let l = clean(leaf);
        let icon = vault::icon(self.app);
        l.len() >= 4
            && !GENERIC.contains(&l.as_str())
            && (self.names.iter().any(|n| clean(n) == l)
                || icon
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                    && icon
                        .file_stem()
                        .is_some_and(|s| clean(&s.to_string_lossy()) == l))
    }
    /// A program in the folder whose version resource or signer names this product.
    fn sample(&self, dir: &Path) -> Option<Evidence> {
        let mut seen = 0;
        let mut signed = vec![];
        for d in [dir.to_owned(), dir.join("bin")] {
            for e in fs::read_dir(d).into_iter().flatten().flatten() {
                let p = e.path();
                if !p
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("exe") || x.eq_ignore_ascii_case("dll"))
                {
                    continue;
                }
                seen += 1;
                if seen > 24 {
                    break;
                }
                if signed.len() < 3 {
                    signed.push(p.clone())
                }
                let i = installers::image(&p);
                if self.image_matches(&i) {
                    return Some(ev(
                        "metadata",
                        format!(
                            "{} is {} by {}",
                            e.file_name().to_string_lossy(),
                            i.product,
                            i.company
                        ),
                        35,
                    ));
                }
            }
        }
        // One publisher signs many products, so this only supports other evidence.
        let own = self
            .signer
            .get_or_init(|| {
                local(&self.main)
                    .then(|| installers::signer(&self.main))
                    .flatten()
            })
            .as_ref()?;
        signed
            .iter()
            .any(|p| installers::signer(p).as_ref() == Some(own))
            .then(|| ev("signature", format!("Signed by {own}"), 15))
    }
    /// Previous versions beside the installation, and application data.
    fn related_roots(&self, install: &[Root]) -> Vec<Root> {
        let mut out: Vec<Root> = vec![];
        let known = |p: &Path, out: &[Root]| {
            install
                .iter()
                .chain(out)
                .any(|r| within(p, &r.path) || within(&r.path, p))
        };
        for r in install {
            let (Some(parent), Some(leaf)) = (r.path.parent(), r.path.file_name()) else {
                continue;
            };
            let stem = unversioned(&leaf.to_string_lossy());
            if stem.len() < 3 || GENERIC.contains(&stem.as_str()) {
                continue;
            }
            for e in fs::read_dir(parent).into_iter().flatten().flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                let p = e.path();
                if n.eq_ignore_ascii_case(&leaf.to_string_lossy())
                    || unversioned(&n) != stem
                    || !disk::plain(&p)
                    || !p.is_dir()
                    || known(&p, &out)
                {
                    continue;
                }
                let mut evidence = vec![ev("version", "Same folder name, other version", 30)];
                evidence.extend(self.sample(&p));
                if self.claimed(&p).is_none() {
                    evidence.push(ev("exclusive", "No installed product uses it", 15))
                }
                out.push(Root {
                    path: p,
                    evidence,
                    install: true,
                })
            }
        }
        let gone: Vec<String> = install
            .iter()
            .map(|r| r.path.to_string_lossy().to_lowercase())
            .collect();
        for f in &self.scope.folders {
            let mut places: Vec<(PathBuf, Evidence)> = vec![];
            for n in &self.names {
                places.push((f.path.join(n), ev("name", "Exact product name", 25)));
                for v in &self.vendors {
                    places.push((
                        f.path.join(v).join(n),
                        ev("vendor", "Publisher and product folders", 45),
                    ));
                }
            }
            let icon = vault::icon(self.app);
            if let Some(stem) = icon.file_stem().map(|s| s.to_string_lossy().into_owned())
                && icon
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                && plausible(&stem)
                && stem.len() >= 4
                && !stem.to_lowercase().starts_with("unins")
            {
                places.push((
                    f.path.join(&stem),
                    ev("name", "Named after the product program", 20),
                ));
                for v in &self.vendors {
                    places.push((
                        f.path.join(v).join(&stem),
                        ev("vendor", "Publisher folder and program name", 40),
                    ))
                }
            }
            for t in &self.mem.traced {
                let p = PathBuf::from(t);
                if local(&p) && p.parent() == Some(f.path.as_path()) {
                    places.push((
                        p,
                        ev("tracker", "Appeared when the product was installed", 45),
                    ))
                }
            }
            for (p, e) in places {
                if !p.is_dir() || !disk::plain(&p) {
                    continue;
                }
                if let Some(r) = out.iter_mut().find(|r| lower(&r.path) == lower(&p)) {
                    if !r.evidence.iter().any(|x| x.source == e.source) {
                        r.evidence.push(e)
                    }
                    continue;
                }
                if known(&p, &out) {
                    continue;
                }
                let leaf = p.file_name().unwrap_or_default().to_string_lossy();
                let mut evidence = vec![e];
                if self.twin(&leaf) {
                    evidence.push(ev(
                        "twin",
                        "An installed product has the same name and may use it",
                        -120,
                    ))
                } else if self.claimed(&p).is_none() {
                    evidence.push(ev("exclusive", "No installed product claims it", 15));
                    if leaf.chars().count() >= 5 && !GENERIC.contains(&leaf.to_lowercase().as_str())
                    {
                        evidence.push(ev("distinct", "Distinctive name", 10))
                    }
                }
                evidence.extend(self.sample(&p));
                if let Some(file) = mentions(&p, &gone) {
                    evidence.push(ev(
                        "content",
                        format!("{file} refers to the installation folder"),
                        40,
                    ))
                }
                let label = p.to_string_lossy().to_lowercase();
                if self.mem.keys.iter().any(|k| {
                    self.scope
                        .open(k, KEY_READ)
                        .and_then(|k| reg::Tree::read(&k))
                        .is_ok_and(|t| {
                            let mut s = vec![];
                            t.strings(&mut s);
                            s.iter().any(|s| expand(s).to_lowercase().contains(&label))
                        })
                }) {
                    evidence.push(ev("registry", "Named by the product's own settings", 40))
                }
                out.push(Root {
                    path: p,
                    evidence,
                    install: false,
                })
            }
        }
        out
    }
}
fn unversioned(s: &str) -> String {
    let s = s.to_lowercase();
    let cut = s
        .char_indices()
        .find(|(i, c)| {
            c.is_ascii_digit()
                && *i > 0
                && matches!(s.as_bytes()[i - 1], b' ' | b'-' | b'_' | b'.' | b'v')
                && s[*i..]
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
        })
        .map_or(s.len(), |x| x.0);
    s[..cut]
        .trim_end_matches([' ', '-', '_', '.', 'v'])
        .to_owned()
}
/// Searches small text files near the top of a data folder for the installation path.
fn mentions(dir: &Path, roots: &[String]) -> Option<String> {
    if roots.is_empty() {
        return None;
    }
    let mut budget = 200;
    let mut todo = vec![(dir.to_owned(), 0)];
    while let Some((d, depth)) = todo.pop() {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            budget -= 1;
            if budget == 0 {
                return None;
            }
            let Ok(m) = e.metadata() else { continue };
            if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
            if m.is_dir() {
                if depth < 1 {
                    todo.push((e.path(), depth + 1))
                }
                continue;
            }
            let p = e.path();
            if m.len() > 262_144
                || !p.extension().is_some_and(|x| {
                    [
                        "json", "ini", "xml", "cfg", "conf", "config", "log", "txt", "toml",
                        "yaml", "yml",
                    ]
                    .iter()
                    .any(|k| x.eq_ignore_ascii_case(k))
                })
            {
                continue;
            }
            let Ok(b) = fs::read(&p) else { continue };
            let s = String::from_utf8_lossy(&b)
                .to_lowercase()
                .replace(r"\\", r"\")
                .replace('/', r"\");
            if roots.iter().any(|r| {
                s.match_indices(r.as_str()).any(|(i, _)| {
                    // Whole components only: "C:\Acme" is not "C:\Acme2".
                    !s[i + r.len()..].starts_with(|c: char| c.is_alphanumeric() || c == ' ')
                })
            }) {
                return Some(e.file_name().to_string_lossy().into());
            }
        }
    }
    None
}
fn document(p: &Path) -> bool {
    p.extension().is_some_and(|x| {
        [
            "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "pdf", "psd",
            "jpg", "jpeg", "heic", "raw", "mp4", "mov", "mkv", "mp3", "wav", "flac", "kdbx", "pst",
            "ost", "blend", "dwg", "txt", "md", "csv", "zip", "7z", "rar", "sav", "save",
        ]
        .iter()
        .any(|k| x.eq_ignore_ascii_case(k))
    })
}

/// Files of one root, split by what is known about each.
struct Walk {
    groups: BTreeMap<u8, (Vec<Evidence>, Vec<engine::Moved>)>,
    dirs: Vec<Op>,
    preserved: Vec<Preserved>,
}
const LIMIT: usize = 200_000;
/// Same order as the input. A few workers are enough because the disk is the limit.
/// `open` prepares what one worker reuses, such as a registry handle.
fn parallel<T: Sync, S, R: Send>(
    v: &[T],
    open: impl Fn() -> S + Sync,
    f: impl Fn(&S, &T) -> R + Sync,
) -> Vec<R> {
    let run = |c: &[T]| {
        let state = open();
        c.iter().map(|t| f(&state, t)).collect::<Vec<_>>()
    };
    if v.len() < 64 {
        return run(v);
    }
    let run = &run;
    std::thread::scope(|s| {
        let work: Vec<_> = v
            .chunks(v.len().div_ceil(4))
            .map(|c| s.spawn(move || run(c)))
            .collect();
        work.into_iter()
            .flat_map(|t| t.join().expect("scan worker"))
            .collect()
    })
}
fn walk(cx: &Context, root: &Root) -> std::io::Result<Walk> {
    let mut w = Walk {
        groups: BTreeMap::new(),
        dirs: vec![],
        preserved: vec![],
    };
    let listed: HashSet<PathBuf> = cx.mem.manifest.files.iter().map(|p| lower(p)).collect();
    let shared: HashSet<PathBuf> = cx.mem.manifest.shared.iter().map(|p| lower(p)).collect();
    let replaced: HashSet<PathBuf> = cx.mem.manifest.replaced.iter().map(|p| lower(p)).collect();
    let counted = shared_files(cx.scope);
    let main = vault::icon(cx.app);
    let own_exe = removal::parse(&cx.app.command).ok().map(|x| x.0);
    let born = fs::metadata(&main)
        .or_else(|_| fs::metadata(own_exe.clone().unwrap_or_default()))
        .map(|m| m.creation_time())
        .ok()
        .or(cx.mem.born)
        .filter(|_| root.install);
    let arrival = arrival(cx, root, born);
    let mut links: HashMap<disk::Identity, u32> = HashMap::new();
    let mut rows: Vec<(u8, Evidence, engine::Moved)> = vec![];
    let mut todo = vec![root.path.clone()];
    let mut found = vec![];
    let mut budget = LIMIT;
    let certain = class(&root.evidence) == Class::Confirmed;
    while let Some(d) = todo.pop() {
        let entries = match fs::read_dir(&d) {
            Ok(e) => e,
            Err(e) => {
                w.preserved.push(Preserved {
                    resource: d.display().to_string(),
                    class: Class::Ambiguous,
                    why: format!("Cannot be read: {e}"),
                });
                continue;
            }
        };
        w.dirs.push(Op::Dir(
            d.clone(),
            fs::symlink_metadata(&d).map_or(0, |m| m.file_attributes()),
        ));
        for e in entries.flatten() {
            budget = budget
                .checked_sub(1)
                .ok_or_else(|| std::io::Error::other("Too many files for one review"))?;
            let p = e.path();
            let Ok(m) = e.metadata() else { continue };
            let mut keep = |class, why: &str| {
                w.preserved.push(Preserved {
                    resource: p.display().to_string(),
                    class,
                    why: why.into(),
                })
            };
            if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                keep(Class::Ambiguous, "Link or cloud item. Never followed.");
                continue;
            }
            let rel = p.strip_prefix(&root.path).unwrap_or(&p);
            let category = disk::folder_category(rel);
            if m.is_dir() {
                if category == Some(8) {
                    keep(Class::Personal, "Folder commonly holds user content")
                } else {
                    todo.push(p)
                }
                continue;
            }
            found.push((p, m, category));
        }
    }
    let items = parallel(&found, || (), |_, f| engine::inspect(&f.0));
    {
        for ((p, m, category), item) in found.into_iter().zip(items) {
            let mut keep = |class, why: &str| {
                w.preserved.push(Preserved {
                    resource: p.display().to_string(),
                    class,
                    why: why.into(),
                })
            };
            let rel = p.strip_prefix(&root.path).unwrap_or(&p);
            let key = lower(&p);
            let item = match item {
                Ok(i) => i,
                Err(e) => {
                    keep(Class::Ambiguous, &format!("Cannot be verified: {e}"));
                    continue;
                }
            };
            let in_log = listed.contains(&key);
            if shared.contains(&key) || counted.get(&key).is_some_and(|n| *n > 1 || !in_log) {
                keep(Class::Shared, "Registered as a shared component");
                continue;
            }
            if document(&p) && !in_log && category != Some(4) && !looks_shipped(rel) {
                keep(
                    Class::Personal,
                    "Not installed by the product. May be a document.",
                );
                continue;
            }
            // A complete installer record does not list it, and it is older than the product.
            if !in_log && arrival.is_some_and(|t| m.creation_time() < t) {
                keep(
                    Class::Ambiguous,
                    "Was here before the product was installed",
                );
                continue;
            }
            let program = p.extension().is_some_and(|x| {
                ["exe", "dll", "sys", "ocx"]
                    .iter()
                    .any(|k| x.eq_ignore_ascii_case(k))
            });
            let stem = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            // Group 0: recorded, 1: attributable, 2: regenerable, 3: unexplained, 8: replaced.
            let (g, why) = if in_log {
                (0, ev("manifest", "Listed in the installer record", 90))
            } else if replaced.contains(&key) {
                (
                    8,
                    ev(
                        "manifest",
                        "Replaced during installation. An older file was there before.",
                        20,
                    ),
                )
            } else if stem.starts_with("unins") && root.install {
                (0, ev("manifest", "Installer's own record", 90))
            } else if p == main || Some(&p) == own_exe.as_ref() {
                (1, ev("registration", "Registered program", 60))
            } else if matches!(category, Some(2..=5)) {
                (2, ev("generated", "Cache, log or temporary data", 30))
            } else if !root.install {
                // Data folders inherit the evidence of the folder itself.
                (1, ev("folder", "Inside the attributed data folder", 0))
            } else if program && cx.image_matches(&installers::image(&p)) {
                (1, ev("metadata", "Version resource names the product", 35))
            } else if !cx.mem.recorded
                && let Some(b) = born
                && item_born(&m, b)
            {
                (1, ev("time", "Written during installation", 25))
            } else if !cx.mem.recorded
                && cx.names.iter().any(|n| {
                    stem.strip_prefix(&n.to_lowercase())
                        .is_some_and(|t| t.starts_with(['.', '-', '_']))
                })
            {
                (1, ev("name", "File name starts with the product name", 25))
            } else {
                (3, ev("unexplained", "No record of who wrote it", -40))
            };
            if g == 3 && secret(&p) {
                keep(Class::Personal, "May hold a key or a sign-in");
                continue;
            }
            // A folder that is only probable keeps everything in it probable.
            let g = if certain || matches!(g, 3 | 8) {
                g
            } else {
                g + 4
            };
            *links.entry(item.id).or_default() += 1;
            rows.push((g, why, item))
        }
    }
    for (g, why, item) in rows {
        // A hard link with a name outside this folder is shared with something unknown.
        if item.links > links[&item.id] {
            w.preserved.push(Preserved {
                resource: item.path.display().to_string(),
                class: Class::Shared,
                why: "Hard link with other names outside this folder".into(),
            });
            continue;
        }
        let group = w.groups.entry(g).or_default();
        if !group.0.contains(&why) {
            group.0.push(why)
        }
        group.1.push(item)
    }
    Ok(w)
}
/// The earliest time at which this product can have written into its folder. Known only when the
/// installer kept a complete record: Inno Setup and Windows Installer leave creation times alone,
/// while NSIS may copy them from the build machine. Updates replace the program but not the folder,
/// so the oldest trace counts. The margin covers clock corrections during installation.
fn arrival(cx: &Context, root: &Root, born: Option<u64>) -> Option<u64> {
    const DAY: u64 = 24 * 3600 * 10_000_000;
    if !cx.mem.recorded || !root.install {
        return None;
    }
    let folder = fs::metadata(&root.path).ok()?.creation_time();
    let logs = cx
        .mem
        .manifest
        .files
        .iter()
        .filter(|f| within(f, &root.path))
        .filter_map(|f| Some(fs::metadata(f).ok()?.creation_time()));
    logs.chain(born).chain([folder]).min()?.checked_sub(DAY)
}
/// Keys and sign-ins cannot be downloaded again. Only asked for files of unknown origin, so
/// certificates that a product ships stay with the product.
fn secret(p: &Path) -> bool {
    let lower =
        |s: Option<&std::ffi::OsStr>| s.unwrap_or_default().to_string_lossy().to_lowercase();
    let (stem, ext) = (lower(p.file_stem()), lower(p.extension()));
    // Certificates are public. A PEM file is only private when it holds a private key.
    if ["pem", "asc"].contains(&ext.as_str())
        && fs::metadata(p).is_ok_and(|m| m.len() < 4 << 20)
        && let Ok(b) = fs::read(p)
        && let t = String::from_utf8_lossy(&b)
        && (t.contains("BEGIN CERTIFICATE")
            || t.contains("BEGIN PUBLIC KEY")
            || t.contains("BEGIN PGP PUBLIC"))
    {
        return t.contains("PRIVATE KEY");
    }
    [
        "key", "pem", "pfx", "p12", "ppk", "kdbx", "kdb", "jks", "keystore", "wallet", "ovpn",
        "asc", "gpg",
    ]
    .contains(&ext.as_str())
        || stem.split(|c: char| !c.is_alphanumeric()).any(|w| {
            [
                "token",
                "tokens",
                "credential",
                "credentials",
                "secret",
                "secrets",
                "wallet",
                "password",
                "passwords",
                "cookies",
            ]
            .contains(&w)
        })
}
/// Created together with the program and never changed later. Settings and sessions that the
/// user creates right after installing are usually rewritten, so they do not qualify.
fn item_born(m: &fs::Metadata, main: u64) -> bool {
    const MINUTE: u64 = 60 * 10_000_000;
    m.creation_time().abs_diff(main) < 5 * MINUTE && m.last_write_time() < main + 5 * MINUTE
}
/// Text files that products commonly ship.
fn looks_shipped(p: &Path) -> bool {
    let n = p
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    [
        "license",
        "licence",
        "readme",
        "changelog",
        "notice",
        "copying",
        "credits",
        "release",
        "third",
    ]
    .iter()
    .any(|k| n.starts_with(k))
}
fn shared_files(scope: &Scope) -> std::sync::Arc<HashMap<PathBuf, u32>> {
    scope.once("shared files", || read_shared(scope))
}
fn read_shared(scope: &Scope) -> HashMap<PathBuf, u32> {
    let mut m = HashMap::new();
    for view in [64, 32] {
        let l = Loc::new(
            Hive::Machine,
            view,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs",
        );
        if let Ok(k) = scope.open(&l, KEY_READ) {
            for (n, _) in k.enum_values().flatten() {
                let count = k.get_value::<u32, _>(&n).unwrap_or(2);
                m.insert(lower(Path::new(&n)), count);
            }
        }
    }
    m
}

/// Collects installer records while they still exist.
pub fn remember(scope: &Scope, app: &App, all: &[App]) -> Memory {
    let mut mem = Memory::default();
    let key = app.id.split_once('\\').map(|x| x.1).unwrap_or_default();
    let mut dirs: Vec<PathBuf> = vec![];
    if !app.dir.is_empty() {
        dirs.push(app.path().to_owned())
    }
    if let Ok((exe, _)) = removal::parse(&app.command)
        && let Some(d) = exe.parent()
    {
        dirs.push(d.to_owned())
    }
    if let Some(d) = vault::icon(app).parent() {
        dirs.push(d.to_owned())
    }
    let mut seen = HashSet::new();
    dirs.retain(|d| local(d) && seen.insert(lower(d)));
    for d in &dirs {
        for m in installers::logs(d) {
            // Several products may keep their logs in one folder. The key must match.
            if key.eq_ignore_ascii_case(&format!("{}_is1", m.id))
                || app.kind == "Historical" && is_one_of(&m.name, &names(app))
            {
                merge(&mut mem.manifest, m);
                mem.recorded = true
            }
        }
    }
    if app.kind == "MSI" && removal::guid(key) {
        let m = installers::components(scope, key, app.path());
        if !m.files.is_empty() {
            mem.recorded = true
        }
        merge(&mut mem.manifest, m)
    }
    // The deepest folder that holds most recorded files is an installation root.
    if mem.recorded {
        let mut tally: HashMap<PathBuf, (usize, PathBuf)> = HashMap::new();
        for f in &mem.manifest.files {
            let base = scope
                .folders
                .iter()
                .filter(|b| within(f, &b.path))
                .max_by_key(|b| b.path.components().count());
            let Some(base) = base else { continue };
            let depth = base.path.components().count();
            // One level below the base, or two when the first level is a vendor folder.
            let parts: Vec<_> = f.components().collect();
            for d in [depth + 1, depth + 2] {
                if parts.len() > d {
                    let p: PathBuf = parts[..d].iter().collect();
                    tally.entry(lower(&p)).or_insert((0, p)).0 += 1
                }
            }
        }
        let named = names(app);
        let vend = vendors(&app.publisher);
        for (n, p) in tally.into_values() {
            let leaf = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let parent = p
                .parent()
                .and_then(Path::file_name)
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if (is_one_of(&leaf, &named) || dirs.iter().any(|d| lower(d) == lower(&p)))
                && (is_one_of(&leaf, &named) || !is_one_of(&leaf, &vend))
                && !is_one_of(&parent, &named)
                && n > 0
            {
                mem.roots.push(p)
            }
        }
    }
    for (hive, view) in scope.views() {
        for l in product_keys(scope, app, all, hive, view) {
            mem.keys.push(l.0)
        }
    }
    mem.born = fs::metadata(vault::icon(app))
        .or_else(|_| {
            fs::metadata(
                removal::parse(&app.command)
                    .map(|x| x.0)
                    .unwrap_or_default(),
            )
        })
        .map(|m| m.creation_time())
        .ok();
    mem.images = vec![vault::icon(app).display().to_string()];
    mem.traced = trace::recall(scope, &app.id);
    mem
}
fn merge(a: &mut Manifest, b: Manifest) {
    a.files.extend(b.files);
    a.shared.extend(b.shared);
    a.replaced.extend(b.replaced);
    a.dirs.extend(b.dirs);
    a.keys.extend(b.keys);
    a.values.extend(b.values)
}
/// Software\Product and Software\Publisher\Product keys.
fn product_keys(
    scope: &Scope,
    app: &App,
    all: &[App],
    hive: Hive,
    view: u8,
) -> Vec<(Loc, Evidence)> {
    let mut out = vec![];
    let twins = |n: &str| {
        all.iter()
            .any(|b| b.id != app.id && is_one_of(n, &names(b)))
    };
    let base = Loc::new(hive, view, "Software");
    for n in names(app) {
        if twins(&n) {
            continue;
        }
        for v in vendors(&app.publisher) {
            let l = base.child(&v).child(&n);
            if scope.open(&l, KEY_READ).is_ok() {
                out.push((l, ev("vendor", "Publisher and product keys", 60)))
            }
        }
        let l = base.child(&n);
        if !is_one_of(&n, &vendors(&app.publisher)) && scope.open(&l, KEY_READ).is_ok() {
            out.push((l, ev("name", "Exact product name", 40)))
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0.path.eq_ignore_ascii_case(&b.0.path));
    out
}

fn small(title: String, evidence: Vec<Evidence>, ops: Vec<Op>, scope: &Scope) -> Candidate {
    Candidate {
        title,
        class: class(&evidence),
        machine: ops.iter().any(|o| o.machine(scope)),
        bytes: ops.iter().map(Op::bytes).sum(),
        evidence,
        ops,
    }
}
struct Refs<'a> {
    scope: &'a Scope,
    roots: Vec<PathBuf>,
    /// Lowercase text of the roots.
    plain: Vec<String>,
    out: Vec<Candidate>,
    preserved: Vec<Preserved>,
}
impl Refs<'_> {
    fn keep(&mut self, resource: String, why: &str) {
        self.preserved.push(Preserved {
            resource,
            class: Class::Ambiguous,
            why: why.into(),
        })
    }
    fn judge(&self, s: &str) -> Option<Evidence> {
        // Most entries never mention the product. A variable or a slash needs the full parser.
        if !s.contains(['%', '/']) {
            let l = s.to_lowercase();
            if !self.plain.iter().any(|r| l.contains(r)) {
                return None;
            }
        }
        match link(s, &self.roots) {
            Link::Owned => Some(ev("target", "Runs a file of the product", 90)),
            Link::Hosted => Some(ev("target", "Loads a product file through Windows", 85)),
            _ => None,
        }
    }
    fn value(&mut self, l: &Loc, name: &str, e: Evidence) {
        let Ok(raw) = self
            .scope
            .open(l, KEY_READ)
            .and_then(|k| reg::get(&k, name))
        else {
            return;
        };
        let op = Op::Value(l.clone(), name.into(), raw);
        self.out
            .push(small(op.label(), vec![e], vec![op], self.scope))
    }
    fn key(&mut self, l: Loc, e: Vec<Evidence>) {
        match self
            .scope
            .open(&l, KEY_READ)
            .and_then(|k| reg::Tree::read(&k))
        {
            Ok(t) => self
                .out
                .push(small(l.label(), e, vec![Op::Key(l, t)], self.scope)),
            Err(e) => self.keep(l.label(), &format!("Cannot be backed up: {e}")),
        }
    }
    fn startup(&mut self) {
        const CV: &str = r"Software\Microsoft\Windows\CurrentVersion";
        for (hive, view) in self.scope.views() {
            for run in ["Run", "RunOnce"] {
                let l = Loc::new(hive, view, format!(r"{CV}\{run}"));
                let Ok(k) = self.scope.open(&l, KEY_READ) else {
                    continue;
                };
                for (n, _) in k.enum_values().flatten() {
                    let Ok(s) = k.get_value::<String, _>(&n) else {
                        continue;
                    };
                    if let Some(e) = self.judge(&s) {
                        self.value(&l, &n, e);
                        let approved = Loc::new(
                            hive,
                            64,
                            format!(
                                r"{CV}\Explorer\StartupApproved\{}",
                                if view == 32 { "Run32" } else { "Run" }
                            ),
                        );
                        if run == "Run" {
                            self.value(
                                &approved,
                                &n,
                                ev("startup", "Settings of the startup entry above", 90),
                            )
                        }
                    } else if link(&s, &self.roots) == Link::Mentioned {
                        self.keep(
                            format!("{} → {n}", l.label()),
                            "Another program runs and only mentions the product",
                        )
                    }
                }
            }
            let l = Loc::new(hive, view, format!(r"{CV}\App Paths"));
            if let Ok(k) = self.scope.open(&l, KEY_READ) {
                for n in k.enum_keys().flatten() {
                    if let Some(e) = k
                        .open_subkey(&n)
                        .and_then(|k| k.get_value::<String, _>(""))
                        .ok()
                        .and_then(|s| self.judge(&s))
                    {
                        self.key(l.child(&n), vec![e])
                    }
                }
            }
        }
    }
    fn environment(&mut self) {
        for l in [
            Loc::new(Hive::User, 64, "Environment"),
            Loc::new(
                Hive::Machine,
                64,
                r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            ),
        ] {
            let Ok(k) = self.scope.open(&l, KEY_READ) else {
                continue;
            };
            for (n, _) in k.enum_values().flatten() {
                let Ok(raw) = reg::get(&k, &n) else { continue };
                if !matches!(raw.0, 1 | 2) {
                    continue;
                }
                let s = reg::text(&raw);
                let inside = |x: &str| {
                    let p =
                        PathBuf::from(expand(x.trim().trim_matches('"')).trim_end_matches('\\'));
                    local(&p) && self.roots.iter().any(|r| within(&p, r))
                };
                let hits: Vec<_> = s
                    .split(';')
                    .filter(|x| inside(x))
                    .map(String::from)
                    .collect();
                if hits.is_empty() {
                    continue;
                }
                let e = ev("target", "Points into the product folder", 90);
                if s.split(';').all(|x| x.trim().is_empty() || inside(x))
                    && !n.eq_ignore_ascii_case("path")
                {
                    self.value(&l, &n, e);
                    continue;
                }
                // Consecutive segments must see the value left by the previous one.
                let mut before = raw;
                let mut seen = HashSet::new();
                let mut ops = vec![];
                for h in hits {
                    if !seen.insert(h.clone()) {
                        continue;
                    }
                    let now = reg::text(&before);
                    let rest: Vec<_> = now.split(';').filter(|x| *x != h).collect();
                    let next = (before.0, reg::encode(&rest.join(";")));
                    ops.push(Op::Segment(l.clone(), n.clone(), h, before));
                    before = next
                }
                self.out.push(small(
                    format!("{} → {n} ({} entries)", l.label(), ops.len()),
                    vec![e],
                    ops,
                    self.scope,
                ))
            }
        }
    }
    /// Programs a class key can start. None when there is nothing to judge.
    /// COM classes name servers. All other classes only have shell commands.
    fn class_commands(k: &RegKey, server: bool) -> Option<Vec<String>> {
        let mut v = vec![];
        if server {
            for sub in ["InprocServer32", "LocalServer32", "InprocHandler32"] {
                if let Ok(s) = k
                    .open_subkey(sub)
                    .and_then(|k| k.get_value::<String, _>(""))
                {
                    v.push(s)
                }
            }
        }
        if let Ok(sh) = k.open_subkey("shell") {
            for verb in sh.enum_keys().flatten() {
                if let Ok(s) = sh
                    .open_subkey(format!(r"{verb}\command"))
                    .and_then(|k| k.get_value::<String, _>(""))
                {
                    v.push(s)
                }
            }
        }
        Some(v)
    }
    /// Commands of every class directly below a key. Extensions and shared areas are left out.
    fn class_rows(
        scope: &Scope,
        l: &Loc,
        k: &RegKey,
    ) -> std::sync::Arc<Vec<(String, Vec<String>)>> {
        scope.once(&l.label(), || {
            let names: Vec<String> = k
                .enum_keys()
                .flatten()
                .filter(|n| {
                    !n.starts_with('.')
                        && !matches!(
                            n.to_lowercase().as_str(),
                            "clsid"
                                | "applications"
                                | "interface"
                                | "typelib"
                                | "wow6432node"
                                | "appid"
                                | "local settings"
                                | "*"
                                | "directory"
                                | "folder"
                                | "drive"
                                | "allfilesystemobjects"
                                | "installer"
                                | "extensions"
                                | "activatableclasses"
                        )
                })
                .collect();
            let server = l.path.to_lowercase().ends_with("clsid");
            let rows = parallel(
                &names,
                || scope.open(l, KEY_READ),
                |k, n| {
                    let k = k.as_ref().ok()?.open_subkey(n).ok()?;
                    Self::class_commands(&k, server)
                },
            );
            names
                .into_iter()
                .zip(rows)
                .filter_map(|(n, c)| c.filter(|c| !c.is_empty()).map(|c| (n, c)))
                .collect()
        })
    }
    fn classes(&mut self) {
        for (hive, view) in self.scope.views() {
            let root = Loc::new(hive, view, r"Software\Classes");
            let Ok(k) = self.scope.open(&root, KEY_READ) else {
                continue;
            };
            let mut ids = HashSet::new();
            let mut clsids = HashSet::new();
            let mut extensions = vec![];
            let scan = |me: &mut Self, l: &Loc, k: &RegKey, set: &mut HashSet<String>| {
                let rows = Self::class_rows(me.scope, l, k);
                for (n, cmds) in rows.iter() {
                    let good = cmds.iter().filter(|s| me.judge(s).is_some()).count();
                    if good == cmds.len() {
                        set.insert(n.to_lowercase());
                        me.key(
                            l.child(n),
                            vec![ev("target", "Every command runs a product file", 90)],
                        )
                    } else if good > 0 {
                        me.keep(l.child(n).label(), "Also starts other programs")
                    }
                }
            };
            // Only CLSID differs between the two machine views. Everything else is shared.
            if let Ok(c) = k.open_subkey("CLSID") {
                scan(self, &root.child("CLSID"), &c, &mut clsids)
            }
            if view == 32 {
                continue;
            }
            if let Ok(c) = k.open_subkey("Applications") {
                scan(self, &root.child("Applications"), &c, &mut ids)
            }
            scan(self, &root, &k, &mut ids);
            // Extensions and handlers can only refer to the classes found above.
            if !ids.is_empty() {
                extensions.extend(k.enum_keys().flatten().filter(|n| n.starts_with('.')))
            }
            for x in extensions {
                let Ok(c) = k.open_subkey(&x) else { continue };
                if c.get_value::<String, _>("")
                    .is_ok_and(|s| ids.contains(&s.to_lowercase()))
                {
                    self.value(
                        &root.child(&x),
                        "",
                        ev("association", "Opens with a type of this product", 90),
                    )
                }
                if let Ok(o) = c.open_subkey("OpenWithProgids") {
                    for (n, _) in o.enum_values().flatten() {
                        if ids.contains(&n.to_lowercase()) {
                            self.value(
                                &root.child(&x).child("OpenWithProgids"),
                                &n,
                                ev("association", "Offers a type of this product", 90),
                            )
                        }
                    }
                }
            }
            for area in [
                "*",
                "Directory",
                r"Directory\Background",
                "Folder",
                "Drive",
                "AllFilesystemObjects",
            ] {
                let base = root.child(area);
                if let Ok(s) = k.open_subkey(format!(r"{area}\shell")) {
                    for verb in s.enum_keys().flatten() {
                        if let Some(e) = s
                            .open_subkey(format!(r"{verb}\command"))
                            .and_then(|k| k.get_value::<String, _>(""))
                            .ok()
                            .and_then(|c| self.judge(&c))
                        {
                            self.key(base.child("shell").child(&verb), vec![e])
                        }
                    }
                }
                if let Ok(s) = k.open_subkey(format!(r"{area}\shellex\ContextMenuHandlers")) {
                    for h in s.enum_keys().flatten() {
                        let id = s
                            .open_subkey(&h)
                            .and_then(|k| k.get_value::<String, _>(""))
                            .unwrap_or_default();
                        if clsids.contains(&id.to_lowercase()) || clsids.contains(&h.to_lowercase())
                        {
                            self.key(
                                base.child(r"shellex\ContextMenuHandlers").child(&h),
                                vec![ev("handler", "Uses a COM class of this product", 90)],
                            )
                        }
                    }
                }
            }
        }
    }
    fn services(&mut self) {
        let scope = self.scope;
        let list = scope.once("services", || scope.services.list());
        for r in list.iter() {
            let owned = self.judge(&r.image).is_some();
            let library = !r.library.is_empty() && self.judge(&r.library).is_some();
            if !owned && !library {
                continue;
            }
            let title = format!("Service {}", r.name);
            if r.kind & 0xf != 0 {
                self.keep(title, "Driver. Only its own uninstaller may remove it.");
                continue;
            }
            if library {
                self.keep(title, "Runs inside a shared Windows host");
                continue;
            }
            match self.scope.services.snapshot(&r.name) {
                Err(e) => self.keep(title, &format!("Configuration unavailable: {e}")),
                Ok(s) => {
                    if let Err(why) = s.restorable() {
                        self.keep(title, why);
                        continue;
                    }
                    let foreign: Vec<_> = s
                        .dependents
                        .iter()
                        .filter(|d| {
                            !self
                                .scope
                                .services
                                .snapshot(d)
                                .is_ok_and(|d| self.judge(&d.image).is_some())
                        })
                        .cloned()
                        .collect();
                    if !foreign.is_empty() {
                        self.keep(title, &format!("Needed by {}", foreign.join(", ")));
                        continue;
                    }
                    self.out.push(small(
                        format!("{title} ({})", s.display),
                        vec![ev("target", "Service program belongs to the product", 90)],
                        vec![Op::Service(Box::new(s))],
                        self.scope,
                    ))
                }
            }
        }
    }
    fn tasks(&mut self) {
        let scope = self.scope;
        let list = scope.once("tasks", || scope.tasks.list().map_err(|e| e.to_string()));
        let tasks = match list.as_ref() {
            Ok(t) => t,
            Err(e) => return self.keep("Scheduled tasks".into(), &format!("Unavailable: {e}")),
        };
        for t in tasks.iter().cloned() {
            let good = t
                .commands
                .iter()
                .filter(|c| self.judge(c).is_some())
                .count();
            if good == 0 {
                continue;
            }
            let title = format!("Scheduled task {}", t.path);
            if good < t.commands.len() {
                self.keep(title, "Also runs other programs");
            } else if let Err(why) = t.restorable() {
                self.keep(title, why)
            } else {
                self.out.push(small(
                    title,
                    vec![ev("target", "Every action runs a product file", 90)],
                    vec![Op::Task(t)],
                    self.scope,
                ))
            }
        }
    }
    /// Reading the raw link is much cheaper than loading it through COM. Every link stores
    /// the names of its target folders as text.
    fn may_open(&self, link: &Path) -> bool {
        let Ok(b) = fs::read(link) else { return true };
        let b = b.to_ascii_lowercase();
        self.roots.iter().any(|r| {
            let leaf = r.file_name().unwrap_or_default().to_string_lossy();
            if !leaf.is_ascii() || leaf.is_empty() {
                return true;
            }
            let leaf = leaf.to_ascii_lowercase();
            let wide: Vec<u8> = leaf.bytes().flat_map(|c| [c, 0]).collect();
            [leaf.as_bytes(), &wide]
                .iter()
                .any(|n| b.windows(n.len()).any(|w| w == *n))
        })
    }
    fn shortcuts(&mut self) {
        let mut folders = HashMap::<PathBuf, (usize, Vec<engine::Moved>)>::new();
        for f in &self.scope.links {
            let mut todo = vec![(f.path.clone(), 0)];
            while let Some((d, depth)) = todo.pop() {
                for e in fs::read_dir(&d).into_iter().flatten().flatten() {
                    let p = e.path();
                    let Ok(t) = e.file_type() else { continue };
                    if t.is_dir() {
                        if depth < 4 && disk::plain(&p) {
                            todo.push((p, depth + 1))
                        }
                        continue;
                    }
                    let entry = folders.entry(d.clone()).or_default();
                    if p.file_name()
                        .is_some_and(|n| n.eq_ignore_ascii_case("desktop.ini"))
                    {
                        continue;
                    }
                    entry.0 += 1;
                    if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                        continue;
                    }
                    let link = self.scope.once(&format!("link {}", p.display()), || {
                        // While batching the result serves every product, so nothing is skipped.
                        if self.scope.is_batch() || self.may_open(&p) {
                            shortcut(&p)
                        } else {
                            None
                        }
                    });
                    if let Some((target, args)) = link.as_ref()
                        && self
                            .judge(&format!("\"{}\" {args}", target.display()))
                            .is_some()
                        && let Ok(i) = engine::inspect(&p)
                        && i.links == 1
                    {
                        entry.1.push(i)
                    }
                }
            }
        }
        let mut rows: Vec<_> = folders.into_iter().filter(|f| !f.1.1.is_empty()).collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        for (dir, (total, items)) in rows {
            let whole = total == items.len();
            let base = self
                .scope
                .links
                .iter()
                .any(|f| lower(&f.path) == lower(&dir));
            for (i, item) in items.iter().enumerate() {
                let mut ops = vec![Op::File(item.clone())];
                if whole && !base && i + 1 == items.len() {
                    ops.push(Op::Dir(dir.clone(), 0))
                }
                self.out.push(small(
                    format!("Shortcut {}", item.path.display()),
                    vec![ev("target", "Opens a product file", 90)],
                    ops,
                    self.scope,
                ))
            }
        }
    }
    fn processes(&mut self) {
        for p in system::processes() {
            if self.roots.iter().any(|r| within(&p.image, r)) && p.pid != std::process::id() {
                self.out.push(small(
                    format!("Running program {} (PID {})", p.image.display(), p.pid),
                    vec![ev("target", "Runs from the product folder", 90)],
                    vec![Op::Stop(p)],
                    self.scope,
                ))
            }
        }
    }
}
/// Target and arguments of a shell link, without resolving or searching for moved files.
pub fn shortcut(p: &Path) -> Option<(PathBuf, String)> {
    use windows::{
        Win32::{System::Com::*, UI::Shell::*},
        core::{HSTRING, Interface},
    };
    init_runtime().ok()?;
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        l.cast::<IPersistFile>()
            .ok()?
            .Load(&HSTRING::from(p.as_os_str()), STGM_READ)
            .ok()?;
        let mut b = [0u16; 1024];
        l.GetPath(&mut b, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .ok()?;
        let text = |b: &[u16]| String::from_utf16_lossy(b.split(|c| *c == 0).next().unwrap());
        let path = expand(&text(&b));
        let mut b = [0u16; 1024];
        l.GetArguments(&mut b).ok()?;
        (!path.is_empty()).then(|| (path.into(), text(&b)))
    }
}

fn rank(op: &Op) -> u8 {
    match op {
        Op::Stop(_) => 0,
        Op::Service(_) => 1,
        Op::Task(_) => 2,
        Op::Value(..) | Op::Segment(..) => 3,
        Op::Key(..) => 4,
        Op::File(_) => 5,
        Op::Dir(..) => 6,
    }
}
/// Why the independent engine must not touch this product at all.
pub fn refusal(a: &App) -> Option<&'static str> {
    if removal::blocked(a) {
        return Some("Protected component, driver, runtime or security product");
    }
    match a.kind.as_str() {
        "MSIX" => Some("Windows manages this package. Use Uninstall to remove it for this user."),
        "MSI" if removal::installer_known(a) => Some(
            "Windows Installer still manages this product. Deleting its files would corrupt the installer database. Use Uninstall. If its cached package is missing, repair it from the original installer first.",
        ),
        "EXE" | "MSI" | "Historical" => None,
        _ => Some("Managed by its own launcher or package manager"),
    }
}
pub fn same_product(a: &App, b: &App) -> bool {
    let n = names(a);
    names(b).iter().any(|x| is_one_of(x, &n))
}
/// The per-user list has one physical key for both views, so the bits in the ID may differ.
pub fn same_registration(a: &App, b: &App) -> bool {
    let key = |x: &App| {
        let (h, k) = x.id.split_once('\\').unwrap_or(("", &x.id));
        let h = if h.starts_with("User") { "User" } else { h };
        (h.to_owned(), k.to_lowercase())
    };
    key(a) == key(b)
}
pub fn scan(
    scope: &Scope,
    app: &App,
    all: &[App],
    mem: &Memory,
    mode: Mode,
    deep: bool,
) -> Result<Plan, String> {
    if let Some(why) = refusal(app) {
        return Err(why.into());
    }
    if mode == Mode::Leftover && all.iter().any(|b| same_registration(app, b)) {
        return Err("The product is still registered".into());
    }
    let cx = Context::new(scope, app, all, mem);
    let mut plan = Plan {
        app: app.clone(),
        mode,
        candidates: vec![],
        preserved: vec![],
        deep,
    };
    for b in &cx.companions {
        plan.preserved.push(Preserved {
            resource: format!("Windows package {}", b.name),
            class: Class::Shared,
            why: "Registered from this folder. Remove it with its own Uninstall entry.".into(),
        })
    }
    let install = cx.install_roots();
    let related = cx.related_roots(&install);
    let mut owned: Vec<PathBuf> = vec![];
    let mut trees = vec![];
    for r in install.iter().chain(&related) {
        let c = class(&r.evidence);
        let text = r.path.display().to_string();
        if let Err((class, why)) = cx.vet(r) {
            // Shared or protected roots still tell which exact files the installer wrote.
            if r.path.exists() {
                plan.preserved.push(Preserved {
                    resource: text,
                    class,
                    why,
                })
            }
            continue;
        }
        if r.install && c == Class::Confirmed {
            owned.push(r.path.clone())
        }
        if !r.path.is_dir() {
            continue;
        }
        if c == Class::Ambiguous {
            plan.preserved.push(Preserved {
                resource: text,
                class: c,
                why: r
                    .evidence
                    .iter()
                    .map(|e| e.detail.clone())
                    .collect::<Vec<_>>()
                    .join(" · "),
            });
            continue;
        }
        trees.push(r.clone())
    }
    let mut taken: HashSet<PathBuf> = HashSet::new();
    let mut folders = vec![];
    for r in &trees {
        let w = walk(&cx, r).map_err(|e| format!("{}: {e}", r.path.display()))?;
        plan.preserved.extend(w.preserved);
        for (g, (why, files)) in w.groups {
            let mut evidence = r.evidence.clone();
            evidence.extend(why);
            // Unexplained files in a certain folder stay at Probable at most.
            let class = match g {
                3 | 7 if class(&r.evidence) == Class::Confirmed => Class::Probable,
                3 | 7 => {
                    plan.preserved.extend(files.iter().map(|f| Preserved {
                        resource: f.path.display().to_string(),
                        class: Class::Ambiguous,
                        why: "Unexplained file in a folder that is only probable".into(),
                    }));
                    continue;
                }
                4.. => Class::Probable,
                _ => Class::Confirmed,
            };
            let what = match g % 4 {
                _ if g == 8 => "files the installer replaced",
                0 => "installed files",
                1 if r.install => "product files",
                1 => "data files",
                2 => "cache and log files",
                _ => "files without a known origin",
            };
            taken.extend(files.iter().map(|f| lower(&f.path)));
            let ops: Vec<Op> = files.into_iter().map(Op::File).collect();
            plan.candidates.push(Candidate {
                title: format!("{} • {} {what}", r.path.display(), ops.len()),
                class,
                machine: ops.iter().any(|o| o.machine(scope)),
                bytes: ops.iter().map(Op::bytes).sum(),
                evidence,
                ops,
            })
        }
        folders.push((r.clone(), w.dirs));
    }
    // Exact files the installer recorded outside the product folders.
    // Grouped by folder. Every path is lowered once because records list thousands of files.
    let mut stray: BTreeMap<PathBuf, Vec<Op>> = BTreeMap::new();
    let low = |v: &[PathBuf]| v.iter().map(|p| lower(p)).collect::<Vec<_>>();
    let (deny, personal) = (low(&scope.deny), low(&scope.personal));
    let done: Vec<_> = trees.iter().map(|r| lower(&r.path)).collect();
    let foreign: Vec<_> = cx
        .others
        .iter()
        .filter(|b| !b.dir.is_empty() && scope.refuse(b.path()).is_none())
        .map(|b| lower(b.path()))
        .collect();
    let mut plain: HashMap<PathBuf, bool> = HashMap::new();
    for f in &mem.manifest.files {
        let key = lower(f);
        let under = |v: &[PathBuf]| v.iter().any(|d| key.starts_with(d));
        if taken.contains(&key) || under(&done) || !local(f) || !f.is_file() {
            continue;
        }
        let parent = f.parent().unwrap_or(f);
        let why = if under(&deny) {
            Some("Installed into a protected Windows location")
        } else if under(&personal) {
            Some("In a personal folder")
        } else if !*plain
            .entry(parent.to_owned())
            .or_insert_with(|| disk::plain(parent))
        {
            Some("Behind a link")
        } else if ownership::dependency(f).is_some() {
            Some("Shared component")
        } else if under(&foreign) {
            Some("Inside another installed product")
        } else {
            None
        };
        match (why, engine::inspect(f)) {
            (None, Ok(i)) if i.links == 1 => stray
                .entry(parent.to_owned())
                .or_default()
                .push(Op::File(i)),
            (why, _) => plan.preserved.push(Preserved {
                resource: f.display().to_string(),
                class: Class::Shared,
                why: why.unwrap_or("Linked or unreadable").into(),
            }),
        }
    }
    for (d, ops) in stray {
        let title = match ops.as_slice() {
            [one] => one.label(),
            _ => format!("{} • {} installed files", d.display(), ops.len()),
        };
        plan.candidates.push(small(
            title,
            vec![ev("manifest", "Listed in the installer record", 90)],
            ops,
            scope,
        ))
    }
    let mut refs = Refs {
        scope,
        roots: owned.clone(),
        plain: owned
            .iter()
            .map(|p| lower(p).to_string_lossy().trim_end_matches('\\').to_owned())
            .collect(),
        out: vec![],
        preserved: vec![],
    };
    if !refs.roots.is_empty() {
        if mode == Mode::Force || refs.roots.iter().any(|r| r.is_dir()) {
            refs.processes()
        }
        refs.startup();
        refs.environment();
        refs.services();
        refs.tasks();
        refs.shortcuts();
        if deep {
            refs.classes()
        }
    }
    for (hive, view) in scope.views() {
        for (l, e) in product_keys(scope, app, all, hive, view) {
            let mut evidence = vec![e];
            let mut foreign = None;
            if let Ok(t) = scope.open(&l, KEY_READ).and_then(|k| reg::Tree::read(&k)) {
                let mut s = vec![];
                t.strings(&mut s);
                if s.iter().any(|s| link(s, &owned) != Link::None) {
                    evidence.push(ev("content", "Values point into the product folder", 45))
                }
                foreign = s.iter().find_map(|s| {
                    let t = targets(s);
                    cx.others
                        .iter()
                        .find(|b| {
                            !b.dir.is_empty()
                                && scope.refuse(b.path()).is_none()
                                && t.iter().any(|p| within(p, b.path()))
                        })
                        .map(|b| b.name.clone())
                })
            }
            if mem
                .traced
                .iter()
                .any(|x| x.eq_ignore_ascii_case(&l.label()))
            {
                evidence.push(ev("tracker", "Appeared when the product was installed", 45))
            }
            if mem
                .manifest
                .keys
                .iter()
                .any(|k| k.hive == l.hive && k.path.eq_ignore_ascii_case(&l.path))
            {
                evidence.push(ev("manifest", "Listed in the installer record", 90))
            }
            if let Some(b) = foreign {
                refs.preserved.push(Preserved {
                    resource: l.label(),
                    class: Class::Shared,
                    why: format!("Also refers to {b}"),
                })
            } else if class(&evidence) == Class::Ambiguous {
                refs.keep(l.label(), "Only the name matches")
            } else {
                refs.key(l, evidence)
            }
        }
    }
    let recorded: Vec<_> = mem.manifest.keys.clone();
    for l in recorded {
        // Never trust a log for broad keys. Three levels name one product.
        if l.path.split('\\').count() < 3
            || !l.path.to_lowercase().starts_with(r"software\")
            || l.path.to_lowercase().starts_with(r"software\microsoft\")
            || l.path.to_lowercase().starts_with(r"software\policies\")
            || Some(&l) == own_key(app).as_ref()
            || refs.out.iter().any(|c| {
                c.ops.iter().any(|o| matches!(o, Op::Key(k, _) if k.hive==l.hive&&l.path.to_lowercase().starts_with(&k.path.to_lowercase())))
            })
            || scope.open(&l, KEY_READ).is_err()
        {
            continue;
        }
        refs.key(
            l,
            vec![ev("manifest", "Listed in the installer record", 90)],
        )
    }
    // Crash dumps are named after the program that failed.
    let programs: HashSet<String> = mem
        .images
        .iter()
        .filter_map(|p| Path::new(p).file_name())
        .map(|n| n.to_string_lossy().to_lowercase())
        .filter(|n| n.ends_with(".exe") && !GENERIC.contains(&n.trim_end_matches(".exe")))
        .collect();
    let mut dumps = vec![];
    for e in fs::read_dir(&scope.dumps).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_lowercase();
        if n.ends_with(".dmp")
            && programs.iter().any(|p| {
                n.strip_prefix(p.as_str())
                    .is_some_and(|r| r.starts_with('.'))
            })
            && let Ok(i) = engine::inspect(&e.path())
            && i.links == 1
        {
            dumps.push(Op::File(i))
        }
    }
    if !dumps.is_empty() {
        refs.out.push(small(
            format!("{} • {} crash dumps", scope.dumps.display(), dumps.len()),
            vec![ev("image", "Named after the product program", 85)],
            dumps,
            scope,
        ))
    }
    plan.candidates.extend(refs.out);
    plan.preserved.extend(refs.preserved);
    // Shared component records that count only this installation.
    let counts = shared_files(scope);
    for f in &mem.manifest.files {
        if counts.get(&lower(f)) == Some(&1) && taken.contains(&lower(f)) {
            for view in [64, 32] {
                let l = Loc::new(
                    Hive::Machine,
                    view,
                    r"SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs",
                );
                let name = f.to_string_lossy().into_owned();
                if let Ok(raw) = scope.open(&l, KEY_READ).and_then(|k| reg::get(&k, &name)) {
                    let op = Op::Value(l, name, raw);
                    plan.candidates.push(small(
                        op.label(),
                        vec![ev("manifest", "Counts only this installation", 90)],
                        vec![op],
                        scope,
                    ))
                }
            }
        }
    }
    // Folders go last, deepest first, and only when empty. Each side of an elevation boundary
    // removes its own.
    for (r, mut dirs) in folders {
        dirs.sort_by_key(|o| match o {
            Op::Dir(p, _) => std::cmp::Reverse(p.components().count()),
            _ => unreachable!(),
        });
        if let Some(v) = r.path.parent()
            && v.file_name()
                .is_some_and(|n| is_one_of(&n.to_string_lossy(), &cx.vendors))
            && scope.refuse(v).is_none()
            && cx.claimed(v).is_none()
        {
            dirs.push(Op::Dir(v.to_owned(), 0))
        }
        // Attached to the strongest group of that folder.
        let prefix = format!("{} • ", r.path.display());
        if let Some(c) = plan
            .candidates
            .iter_mut()
            .filter(|c| c.title.starts_with(&prefix))
            .max_by_key(|c| (c.recommended(), c.files()))
        {
            c.ops.extend(dirs)
        } else if fs::read_dir(&r.path).is_ok_and(|mut d| d.next().is_none())
            || dirs.len() > 1
                && !plan
                    .preserved
                    .iter()
                    .any(|p| within(Path::new(&p.resource), &r.path))
        {
            plan.candidates.push(small(
                format!("{prefix}empty folders"),
                r.evidence.clone(),
                dirs,
                scope,
            ))
        }
    }
    if mode == Mode::Force
        && let Some(l) = own_key(app)
        && let Ok(k) = scope.open(&l, KEY_READ)
    {
        let t = reg::Tree::read(&k).map_err(|e| format!("Registration: {e}"))?;
        plan.candidates.push(small(
            format!("Uninstall registration {}", l.label()),
            vec![ev("registration", "The selected product", 100)],
            vec![Op::Key(l, t)],
            scope,
        ))
    }
    plan.candidates.sort_by_key(|c| {
        (
            c.ops.first().map_or(9, rank),
            std::cmp::Reverse(c.recommended()),
        )
    });
    let mut seen = HashSet::new();
    plan.preserved
        .retain(|p| seen.insert(p.resource.to_lowercase()));
    Ok(plan)
}
impl Plan {
    /// Splits the selection into (user, machine) transactions in a safe order.
    pub fn transactions(&self, scope: &Scope, selected: &HashSet<usize>) -> Vec<Transaction> {
        let own = own_key(&self.app);
        let mut ops: Vec<Op> = self
            .candidates
            .iter()
            .enumerate()
            .filter(|(i, _)| selected.contains(i))
            .flat_map(|(_, c)| c.ops.iter().cloned())
            .collect();
        ops.sort_by_key(|o| {
            let last = matches!((o, &own), (Op::Key(l, _), Some(k)) if l == k);
            let depth = match o {
                Op::Dir(p, _) => usize::MAX - p.components().count(),
                _ => 0,
            };
            (last, rank(o), depth)
        });
        let mut dirs = HashSet::new();
        ops.retain(|o| !matches!(o, Op::Dir(p, _) if !dirs.insert(lower(p))));
        let (machine, user): (Vec<_>, Vec<_>) = ops.into_iter().partition(|o| o.machine(scope));
        let mode = match self.mode {
            Mode::Force => "Force uninstall",
            Mode::Leftover => "Leftover cleanup",
        };
        // Machine first: declining the elevation prompt then leaves everything unchanged.
        [(true, machine), (false, user)]
            .into_iter()
            .filter(|(_, o)| !o.is_empty())
            .map(|(m, o)| Transaction::new(scope, &self.app, mode, m, o))
            .collect()
    }
    pub fn recommended(&self) -> HashSet<usize> {
        self.candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.recommended())
            .map(|x| x.0)
            .collect()
    }
}
/// Cheap eligibility check for showing the action. The full plan is built on demand.
pub fn available(a: &App) -> bool {
    refusal(a).is_none()
        && own_key(a).is_some()
        && (!a.dir.is_empty() || !a.command.is_empty() || !a.icon.is_empty())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_targets() {
        let t = |s: &str| {
            targets(s)
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            t(r#""C:\A b\x.exe" --f "D:\y z\q.txt""#),
            [r"C:\A b\x.exe", r"D:\y z\q.txt"]
        );
        assert_eq!(
            t(r"C:\Program Files\A\x.exe /s"),
            [r"C:\Program Files\A\x.exe"]
        );
        assert_eq!(t(r"\??\C:\A\d.sys"), [r"C:\A\d.sys"]);
        assert_eq!(t(r"C:\A\x.dll,-101"), [r"C:\A\x.dll"]);
        assert!(t("https://example.com").is_empty());
        let r = [PathBuf::from(r"C:\Acme")];
        assert_eq!(link(r#""C:\Acme\a.exe" -x"#, &r), Link::Owned);
        assert_eq!(link(r#""C:\Acme2\a.exe" -x"#, &r), Link::None);
        assert_eq!(
            link(r#""C:\Other\a.exe" "C:\Acme\doc""#, &r),
            Link::Mentioned
        );
        assert_eq!(
            link(r#"rundll32.exe "C:\Acme\a.dll",Run"#, &r),
            Link::Hosted
        );
        assert_eq!(
            link(
                r#"%SystemRoot%\System32\rundll32.exe "C:\Acme\a.dll",Run"#,
                &r
            ),
            Link::Hosted
        );
        assert_eq!(link(r"rundll32 C:\Acme\a.dll,Run", &r), Link::Hosted);
        assert_eq!(link(r"backup.exe C:\Acme\doc", &r), Link::Mentioned);
        assert_eq!(link(r"\??\C:\Acme\d.sys", &r), Link::Owned);
        assert_eq!(link(r"C:\Acme\a.exe,0", &r), Link::Owned);
    }
    #[test]
    fn naming() {
        let a = App {
            name: "Acme Editor 2.1.0 (x64)".into(),
            version: "2.1.0".into(),
            ..Default::default()
        };
        assert!(names(&a).contains(&"Acme Editor".to_owned()));
        assert_eq!(
            vendors("Acme Software, Inc."),
            ["Acme Software, Inc", "Acme Software", "Acme"][..]
                .iter()
                .filter(|s| vendors("Acme Software, Inc.").iter().any(|v| v == *s))
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        );
        assert!(
            vendors("Microsoft Corporation")
                .iter()
                .all(|v| v != "Microsoft")
        );
        assert_eq!(unversioned("Acme 1.2"), "acme");
        assert_eq!(unversioned("app-1.0.22"), "app");
        assert_eq!(unversioned("Python310"), "python310");
        let generic = App {
            name: "Update".into(),
            ..Default::default()
        };
        assert!(names(&generic).is_empty());
    }
}
