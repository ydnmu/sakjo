//! Exact HKCU references only. All mutations enlist in the uninstall key transaction.
use super::*;
use std::io;
use winreg::transaction::Transaction;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Binding {
    Run { name: String, command: String },
    AppPath { name: String, command: String },
    Verb { name: String, command: String },
}
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPS: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths";
const VERBS: &str = r"Software\Classes\*\shell";
fn invalid() -> io::Error {
    io::Error::other("Integration is ambiguous, changed or unavailable")
}
fn root() -> io::Result<RegKey> {
    #[cfg(test)]
    {
        registration::base()
    }
    #[cfg(not(test))]
    {
        Ok(RegKey::predef(HKEY_CURRENT_USER))
    }
}
fn exact(k: &RegKey, name: &str) -> io::Result<String> {
    let raw = k.get_raw_value(name)?;
    let value = k.get_value::<String, _>(name)?;
    let bytes: Vec<u8> = wide(&value)
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
    if raw.vtype != REG_SZ || raw.bytes.as_ref() != bytes.as_slice() {
        return Err(invalid());
    }
    Ok(value)
}
fn sole(k: &RegKey) -> io::Result<String> {
    if k.enum_values().count() != 1 || k.enum_keys().next().is_some() {
        return Err(invalid());
    }
    exact(k, "")
}
fn read(root: &RegKey, base: &str, name: &str) -> io::Result<String> {
    let parent = root.open_subkey_with_options_flags(
        base,
        REG_OPTION_OPEN_LINK,
        KEY_READ | KEY_WOW64_64KEY,
    )?;
    if base == RUN {
        return exact(&parent, name);
    }
    let key = parent.open_subkey_with_options_flags(name, REG_OPTION_OPEN_LINK, KEY_READ)?;
    if base == APPS {
        return sole(&key);
    }
    if key.enum_values().next().is_some() || key.enum_keys().count() != 1 {
        return Err(invalid());
    }
    sole(&key.open_subkey_with_options_flags("command", REG_OPTION_OPEN_LINK, KEY_READ)?)
}
impl Binding {
    fn fields(&self) -> (&'static str, &str, &str) {
        match self {
            Self::Run { name, command } => (RUN, name, command),
            Self::AppPath { name, command } => (APPS, name, command),
            Self::Verb { name, command } => (VERBS, name, command),
        }
    }
    pub fn label(&self) -> String {
        let (base, n, _) = self.fields();
        if base == RUN {
            format!("User Run • {n}")
        } else {
            format!(r"User Shell • {base}\{n}")
        }
    }
    pub fn describe(&self) -> String {
        format!("{} → {}", self.label(), self.fields().2)
    }
    fn validate(&self, exe: &Path) -> io::Result<()> {
        let (base, n, c) = self.fields();
        if n.is_empty()
            || n.contains(['\\', '/', '\0'])
            || n == "."
            || n == ".."
            || c.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let p = exe.to_str().ok_or_else(invalid)?;
        let quoted = format!("\"{p}\"");
        let expected = if base == APPS {
            exe.file_name()
        } else {
            exe.file_stem()
        }
        .ok_or_else(invalid)?;
        let allowed = match base {
            RUN => {
                c == quoted || (c == p && !p.contains(' ')) || c == format!("{quoted} --startup")
            }
            APPS => c == p || c == quoted,
            _ => c == format!("{quoted} \"%1\""),
        };
        if !expected.eq_ignore_ascii_case(n) || !allowed {
            return Err(invalid());
        }
        Ok(())
    }
    pub fn stage(&self, exe: &Path, undo: bool, tx: &Transaction) -> io::Result<()> {
        self.validate(exe)?;
        let (base, n, c) = self.fields();
        let root = root()?;
        let parent = root.open_subkey_transacted_with_options_flags(
            base,
            tx,
            REG_OPTION_OPEN_LINK,
            KEY_WOW64_64KEY
                | KEY_READ
                | if base == RUN {
                    KEY_SET_VALUE
                } else {
                    KEY_CREATE_SUB_KEY
                },
        )?;
        if base == RUN {
            if undo {
                if !parent
                    .get_raw_value(n)
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                {
                    return Err(invalid());
                }
                parent.set_value(n, &c)
            } else {
                if exact(&parent, n)? != c {
                    return Err(invalid());
                }
                parent.delete_value(n)
            }
        } else if undo {
            let (dest, disp) = parent.create_subkey_transacted_with_flags(
                n,
                tx,
                KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY,
            )?;
            if disp != REG_CREATED_NEW_KEY {
                return Err(invalid());
            }
            if base == VERBS {
                let (child, disp) =
                    dest.create_subkey_transacted_with_flags("command", tx, KEY_SET_VALUE)?;
                if disp != REG_CREATED_NEW_KEY {
                    return Err(invalid());
                }
                child.set_value("", &c)
            } else {
                dest.set_value("", &c)
            }
        } else {
            let current = parent.open_subkey_transacted_with_options_flags(
                n,
                tx,
                REG_OPTION_OPEN_LINK,
                KEY_READ,
            )?;
            if base == VERBS {
                if current.enum_values().next().is_some() || current.enum_keys().count() != 1 {
                    return Err(invalid());
                }
                let cmd = current.open_subkey_transacted_with_options_flags(
                    "command",
                    tx,
                    REG_OPTION_OPEN_LINK,
                    KEY_READ,
                )?;
                if sole(&cmd)? != c {
                    return Err(invalid());
                }
                drop(cmd);
                current.delete_subkey_transacted("command", tx)?;
            } else if sole(&current)? != c {
                return Err(invalid());
            }
            drop(current);
            parent.delete_subkey_transacted(n, tx)
        }
    }
    pub fn check(&self, undo: bool) -> io::Result<()> {
        let (base, n, c) = self.fields();
        match read(&root()?, base, n) {
            Ok(s) if undo && s == c => Ok(()),
            Err(e) if !undo && e.kind() == io::ErrorKind::NotFound => Ok(()),
            _ => Err(invalid()),
        }
    }
}
pub fn capture(exe: &Path) -> io::Result<Vec<Binding>> {
    let root = root()?;
    let mut result = vec![];
    for base in [RUN, APPS, VERBS] {
        let name = if base == APPS {
            exe.file_name()
        } else {
            exe.file_stem()
        }
        .and_then(|s| s.to_str())
        .ok_or_else(invalid)?
        .to_owned();
        if let Ok(command) = read(&root, base, &name) {
            let b = match base {
                RUN => Binding::Run { name, command },
                APPS => Binding::AppPath { name, command },
                _ => Binding::Verb { name, command },
            };
            if b.validate(exe).is_ok() {
                result.push(b)
            }
        }
    }
    Ok(result)
}
#[test]
fn isolated_integrations() -> io::Result<()> {
    let hive = RegKey::predef(HKEY_CURRENT_USER);
    let branch = format!(
        r"Software\SakjoFixture-bindings-{}",
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    );
    let (k, disp) = hive.create_subkey(&branch)?;
    assert_eq!(disp, REG_CREATED_NEW_KEY);
    registration::FIXTURE.with(|s| *s.borrow_mut() = Some(branch.clone()));
    let exe = Path::new(r"C:\Fixture Folder\Sample.exe");
    let path = exe.display();
    let run = k.create_subkey(RUN)?.0;
    run.set_value("Sample", &format!("\"{path}\" --startup"))?;
    run.set_value("Other", &"keep")?;
    k.create_subkey(format!(r"{APPS}\Sample.exe"))?
        .0
        .set_value("", &path.to_string())?;
    k.create_subkey(format!(r"{VERBS}\Sample\command"))?
        .0
        .set_value("", &format!("\"{path}\" \"%1\""))?;
    let b = capture(exe)?;
    assert_eq!(b.len(), 3);
    let change = |undo| -> io::Result<()> {
        let tx = Transaction::new()?;
        for x in &b {
            x.stage(exe, undo, &tx)?
        }
        tx.commit()
    };
    run.set_value("Sample", &"changed")?;
    assert!(change(false).is_err());
    run.set_value("Sample", &format!("\"{path}\" --startup"))?;
    change(false)?;
    for x in &b {
        x.check(false)?
    }
    assert_eq!(run.get_value::<String, _>("Other")?, "keep");
    change(true)?;
    assert_eq!(capture(exe)?, b);
    assert!(change(true).is_err());
    drop(run);
    drop(k);
    registration::FIXTURE.with(|s| *s.borrow_mut() = None);
    hive.delete_subkey_all(branch)
}
