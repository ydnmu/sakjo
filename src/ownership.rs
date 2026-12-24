//! Read-only resource decisions. Mutation has its own stricter, handle-based checks.
use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Class {
    Confirmed,
    Probable,
    Ambiguous,
    Shared,
    Runtime,
    Personal,
    Protected,
}
#[derive(Debug, Serialize)]
pub struct Finding {
    pub resource: String,
    pub class: Class,
    pub evidence: String,
    pub disposition: &'static str,
}
fn finding(resource: String, class: Class, why: &str) -> Finding {
    Finding {
        resource,
        class,
        evidence: why.into(),
        disposition: "Preserve",
    }
}
pub fn dependency(path: &Path) -> Option<Class> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    if [
        "runtime",
        "framework",
        "redistributable",
        "vcruntime",
        "msvcp",
        "webview",
        "shared",
        "commoncontrols",
        "dotnet",
        "ucrtbase",
    ]
    .iter()
    .any(|word| name.contains(word))
    {
        return Some(Class::Runtime);
    }
    if !path.is_file() {
        return None;
    }
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        let k = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs",
            KEY_READ | view,
        );
        match k.and_then(|k| k.get_raw_value(path)) {
            Ok(_) => return Some(Class::Shared),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Some(Class::Ambiguous),
            _ => (),
        }
    }
    None
}
pub fn classify(a: &App, all: &[App], p: &Path) -> Finding {
    let s = p.display().to_string();
    let result = |c, r| finding(s.clone(), c, r);
    let lower = s.to_lowercase();
    let personal = expand(r"%USERPROFILE%\Documents").to_lowercase();
    if Path::new(&lower).starts_with(personal) || disk::category(p) == 8 {
        return result(Class::Personal, "Potential user content");
    }
    if removal::blocked(a) || !disk::plain(p) {
        return result(Class::Protected, "Protected record or unverified path");
    }
    if let Some(class) = dependency(p) {
        return result(
            class,
            "Runtime name or system shared component record. Preserve.",
        );
    }
    let shared = all.iter().any(|b| {
        b.id != a.id && !b.dir.is_empty() && {
            let other = PathBuf::from(b.dir.to_lowercase());
            let cur = Path::new(&lower);
            other.starts_with(cur) || cur.starts_with(other)
        }
    });
    if shared {
        return result(Class::Shared, "Overlaps another installation");
    }
    if a.path() == p && vault::icon(a).parent() == Some(p) && !a.publisher.is_empty() {
        return result(
            Class::Probable,
            "Install location, publisher record and display file agree",
        );
    }
    if a.path() == p {
        return result(
            Class::Ambiguous,
            "Registered path alone cannot establish exclusive ownership",
        );
    }
    result(Class::Ambiguous, "Name or publisher match only")
}
pub fn review(a: &App, all: &[App]) -> Vec<Finding> {
    let mut out = vec![finding(
        a.id.clone(),
        if removal::blocked(a) {
            Class::Protected
        } else {
            Class::Confirmed
        },
        "Inventory identity only. Does not grant ownership of files.",
    )];
    for (p, _) in disk::remnants(a, true) {
        out.push(classify(a, all, &p))
    }
    if let Ok(plan) = vault::plan_in(a, false, all) {
        for item in &plan.files {
            out.push(Finding {
                resource: item.path.display().to_string(),
                class: Class::Probable,
                evidence: item.reason(&plan),
                disposition: "Quarantine only after explicit review",
            });
            for binding in &item.bindings {
                out.push(Finding {
                    resource: binding.label(),
                    class: Class::Confirmed,
                    evidence: binding.describe(),
                    disposition: "Transactional removal with product after explicit review",
                })
            }
        }
    }
    for reference in evidence::references(a) {
        if out.iter().any(|f| f.resource == reference) {
            continue;
        }
        out.push(finding(
            reference,
            Class::Ambiguous,
            "Command references installation path",
        ))
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separation() {
        let d = tempfile::tempdir().unwrap();
        let mut a = App {
            dir: d.path().display().to_string(),
            publisher: "Vendor".into(),
            id: "A".into(),
            ..Default::default()
        };
        assert_eq!(classify(&a, &[], a.path()).class, Class::Ambiguous);
        a.icon = d.path().join("tool.exe").display().to_string();
        assert_eq!(classify(&a, &[], a.path()).class, Class::Probable);
        let mut b = a.clone();
        b.id = "B".into();
        assert_eq!(classify(&a, &[b], a.path()).class, Class::Shared);
        assert_eq!(
            classify(&a, &[], &d.path().join("Documents")).class,
            Class::Personal
        );
        a.protected = true;
        assert_eq!(classify(&a, &[], a.path()).class, Class::Protected);
    }
}
