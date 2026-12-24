//! Transactional recovery of a bounded current-user uninstall registration.
use super::*;
use std::io;
use winreg::{RegValue, transaction::Transaction};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    key: String,
    #[serde(default)]
    children: Vec<Snapshot>,
    values: Vec<(String, u32, Vec<u8>)>,
}
#[cfg(not(test))]
const ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
fn invalid() -> io::Error {
    io::Error::other("Registration has changed or is outside the supported scope")
}
fn decode(t: u32) -> io::Result<RegType> {
    Ok(match t {
        0 => REG_NONE,
        1 => REG_SZ,
        2 => REG_EXPAND_SZ,
        3 => REG_BINARY,
        4 => REG_DWORD,
        7 => REG_MULTI_SZ,
        11 => REG_QWORD,
        _ => return Err(invalid()),
    })
}
fn values(k: &RegKey) -> io::Result<Vec<(String, u32, Vec<u8>)>> {
    let mut entries = vec![];
    for e in k.enum_values() {
        let (n, v) = e?;
        let ty = v.vtype as u32;
        decode(ty)?;
        entries.push((n, ty, v.bytes.into_owned()))
    }
    entries.sort();
    Ok(entries)
}
fn leaf(s: &str) -> io::Result<&str> {
    if s.is_empty() || s.contains(['\\', '/', '\0']) || s == "." || s == ".." {
        return Err(invalid());
    }
    Ok(s)
}
#[cfg(test)]
thread_local! {pub(crate) static FIXTURE:std::cell::RefCell<Option<String>>=const{std::cell::RefCell::new(None)};}
#[cfg(test)]
pub(crate) fn base() -> io::Result<RegKey> {
    let name = FIXTURE.with(|s| s.borrow().clone()).ok_or_else(invalid)?;
    if !name.starts_with(r"Software\SakjoFixture-") {
        return Err(invalid());
    }
    RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(name, KEY_READ | KEY_CREATE_SUB_KEY)
}
#[cfg(not(test))]
pub(crate) fn base() -> io::Result<RegKey> {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(ROOT, KEY_READ | KEY_WOW64_64KEY | KEY_CREATE_SUB_KEY)
}
impl Snapshot {
    pub fn capture(a: &App) -> io::Result<Self> {
        let key = leaf(a.id.strip_prefix("User 64\\").ok_or_else(invalid)?)?;
        let k = base()?.open_subkey_with_options_flags(key, REG_OPTION_OPEN_LINK, KEY_READ)?;
        let mut observed = a.clone();
        observed.dir = expand(
            k.get_value::<String, _>("InstallLocation")
                .or_else(|e| {
                    if e.kind() == io::ErrorKind::NotFound {
                        Ok(String::new())
                    } else {
                        Err(e)
                    }
                })?
                .trim_matches('"'),
        );
        observed.icon = expand(&k.get_value::<String, _>("DisplayIcon")?);
        metadata::repair_location(&mut observed);
        if k.get_value::<String, _>("DisplayName")? != a.name
            || k.get_value::<String, _>("Publisher")? != a.publisher
            || observed.dir != a.dir
            || observed.icon != a.icon
            || k.get_value::<String, _>("UninstallString")
                .unwrap_or_default()
                != a.command
            || k.get_value::<u32, _>("WindowsInstaller")
                .unwrap_or_default()
                != 0
        {
            return Err(invalid());
        }
        Self::read(key, &k, 0, &mut 256)
    }
    pub(crate) fn read(key: &str, k: &RegKey, depth: u8, budget: &mut usize) -> io::Result<Self> {
        if depth > 8 || *budget == 0 {
            return Err(invalid());
        }
        *budget -= 1;
        let mut children = vec![];
        for n in k.enum_keys() {
            let name = n?;
            let child =
                k.open_subkey_with_options_flags(leaf(&name)?, REG_OPTION_OPEN_LINK, KEY_READ)?;
            children.push(Self::read(&name, &child, depth + 1, budget)?);
        }
        children.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(Self {
            key: key.into(),
            values: values(k)?,
            children,
        })
    }
    fn prepare(&self, k: &RegKey, undo: bool) -> io::Result<Transaction> {
        let tx = Transaction::new()?;
        self.change(k, undo, &tx)?;
        Ok(tx)
    }
    fn change(&self, k: &RegKey, undo: bool, tx: &Transaction) -> io::Result<()> {
        let key = leaf(&self.key)?;
        if undo {
            let (dest, disposition) = k.create_subkey_transacted_with_flags(
                key,
                tx,
                KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY,
            )?;
            if disposition != REG_CREATED_NEW_KEY {
                return Err(invalid());
            }
            for (name, t, bytes) in &self.values {
                if name.contains('\0') {
                    return Err(invalid());
                }
                dest.set_raw_value(
                    name,
                    &RegValue {
                        vtype: decode(*t)?,
                        bytes: bytes.clone().into(),
                    },
                )?
            }
            for child in &self.children {
                child.change(&dest, true, tx)?;
            }
            if values(&dest)? != self.values {
                return Err(invalid());
            }
        } else {
            let current = k.open_subkey_transacted_with_options_flags(
                key,
                tx,
                REG_OPTION_OPEN_LINK,
                KEY_READ,
            )?;
            if values(&current)? != self.values {
                return Err(invalid());
            }
            for child in &self.children {
                child.change(&current, false, tx)?;
            }
            if current.enum_keys().next().is_some() {
                return Err(invalid());
            }
            drop(current);
            k.delete_subkey_transacted(key, tx)?
        }
        Ok(())
    }
    pub fn stage(&self, undo: bool) -> io::Result<Transaction> {
        self.prepare(&base()?, undo)
    }
    pub fn check(&self, undo: bool) -> io::Result<()> {
        match base()?.open_subkey_with_options_flags(
            leaf(&self.key)?,
            REG_OPTION_OPEN_LINK,
            KEY_READ,
        ) {
            Err(e) if !undo && e.kind() == io::ErrorKind::NotFound => Ok(()),
            Ok(k) if undo && Self::read(&self.key, &k, 0, &mut 256)? == *self => Ok(()),
            _ => Err(invalid()),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registry_round_trip() -> io::Result<()> {
        let hive = RegKey::predef(HKEY_CURRENT_USER);
        let name = format!(
            r"Software\SakjoFixture-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        );
        let (fixture, disp) = hive.create_subkey(&name)?;
        assert_eq!(disp, REG_CREATED_NEW_KEY);
        let (k, _) = fixture.create_subkey("OnlyFixture")?;
        k.set_value("DisplayName", &"Fixture 工具")?;
        k.create_subkey("Options")?.0.set_value("Mode", &42u32)?;
        let snap = Snapshot::read("OnlyFixture", &k, 0, &mut 256)?;
        drop(k);
        drop(snap.prepare(&fixture, false)?);
        assert!(fixture.open_subkey("OnlyFixture").is_ok());
        snap.prepare(&fixture, false)?.commit()?;
        assert!(fixture.open_subkey("OnlyFixture").is_err());
        snap.prepare(&fixture, true)?.commit()?;
        assert!(snap.prepare(&fixture, true).is_err());
        let k = fixture.open_subkey_with_flags("OnlyFixture", KEY_READ | KEY_SET_VALUE)?;
        assert_eq!(values(&k)?, snap.values);
        k.set_value("Other", &1u32)?;
        assert!(snap.prepare(&fixture, false).is_err());
        drop(k);
        assert_eq!(
            fixture
                .open_subkey(r"OnlyFixture\Options")?
                .get_value::<u32, _>("Mode")?,
            42
        );
        fixture.delete_subkey(r"OnlyFixture\Options")?;
        fixture.delete_subkey("OnlyFixture")?;
        drop(fixture);
        hive.delete_subkey(&name)
    }
}
