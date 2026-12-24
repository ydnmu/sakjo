//! Registry trees with raw values and permissions. Restoration merges and never overwrites.
use super::*;
use scope::{Loc, Scope};
use std::io;
use windows_sys::Win32::{
    Security::DACL_SECURITY_INFORMATION,
    System::Registry::{RegGetKeySecurity, RegSetKeySecurity},
};
use winreg::RegValue;

pub type Raw = (u32, Vec<u8>);
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tree {
    pub values: Vec<(String, u32, Vec<u8>)>,
    pub children: Vec<(String, Tree)>,
    /// Self-relative security descriptor holding the DACL.
    pub security: Vec<u8>,
}
fn fail(s: impl Into<String>) -> io::Error {
    io::Error::other(s.into())
}
fn kind(t: u32) -> io::Result<RegType> {
    Ok(match t {
        0 => REG_NONE,
        1 => REG_SZ,
        2 => REG_EXPAND_SZ,
        3 => REG_BINARY,
        4 => REG_DWORD,
        5 => REG_DWORD_BIG_ENDIAN,
        7 => REG_MULTI_SZ,
        8 => REG_RESOURCE_LIST,
        9 => REG_FULL_RESOURCE_DESCRIPTOR,
        10 => REG_RESOURCE_REQUIREMENTS_LIST,
        11 => REG_QWORD,
        _ => return Err(fail("Registry link or unsupported value type")),
    })
}
fn security(k: &RegKey) -> Vec<u8> {
    let mut n = 0;
    unsafe {
        RegGetKeySecurity(
            k.raw_handle() as _,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            &mut n,
        );
        // u32 storage keeps the descriptor aligned.
        let mut b = vec![0u32; (n as usize).div_ceil(4)];
        if n == 0
            || RegGetKeySecurity(
                k.raw_handle() as _,
                DACL_SECURITY_INFORMATION,
                b.as_mut_ptr().cast(),
                &mut n,
            ) != 0
        {
            return vec![];
        }
        b.iter()
            .flat_map(|x| x.to_le_bytes())
            .take(n as usize)
            .collect()
    }
}
pub fn get(k: &RegKey, name: &str) -> io::Result<Raw> {
    let v = k.get_raw_value(name)?;
    Ok((v.vtype as u32, v.bytes.into_owned()))
}
pub fn put(k: &RegKey, name: &str, raw: &Raw) -> io::Result<()> {
    k.set_raw_value(
        name,
        &RegValue {
            vtype: kind(raw.0)?,
            bytes: raw.1.clone().into(),
        },
    )
}
pub fn text(raw: &Raw) -> String {
    let units: Vec<u16> = raw
        .1
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
        .trim_end_matches('\0')
        .to_owned()
}
pub fn encode(s: &str) -> Vec<u8> {
    wide(s).into_iter().flat_map(u16::to_le_bytes).collect()
}
impl Tree {
    pub fn read(k: &RegKey) -> io::Result<Self> {
        Self::walk(k, 0, &mut 4096)
    }
    fn walk(k: &RegKey, depth: u8, budget: &mut usize) -> io::Result<Self> {
        if depth > 24 || *budget == 0 {
            return Err(fail("Registry tree is too large to back up"));
        }
        *budget -= 1;
        let mut t = Tree {
            security: security(k),
            ..Default::default()
        };
        for v in k.enum_values() {
            let (name, v) = v?;
            kind(v.vtype.clone() as u32)?;
            t.values.push((name, v.vtype as u32, v.bytes.into_owned()))
        }
        for name in k.enum_keys() {
            let name = name?;
            let child = k.open_subkey_with_options_flags(&name, REG_OPTION_OPEN_LINK, KEY_READ)?;
            t.children
                .push((name, Self::walk(&child, depth + 1, budget)?))
        }
        t.values.sort();
        t.children.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(t)
    }
    pub fn count(&self) -> usize {
        1 + self.children.iter().map(|c| c.1.count()).sum::<usize>()
    }
    /// All string data, used to find references.
    pub fn strings(&self, out: &mut Vec<String>) {
        for (_, t, b) in &self.values {
            if matches!(t, 1 | 2 | 7) {
                out.push(text(&(*t, b.clone())))
            }
        }
        for c in &self.children {
            c.1.strings(out)
        }
    }
    /// True when everything still present on disk is part of this snapshot.
    fn covers(&self, now: &Tree) -> bool {
        now.values.iter().all(|v| self.values.contains(v))
            && now.children.iter().all(|(n, c)| {
                self.children
                    .iter()
                    .any(|(m, d)| n.eq_ignore_ascii_case(m) && d.covers(c))
            })
    }
    /// Removes the key. A partial earlier removal is completed, any new data stops it.
    pub fn remove(&self, scope: &Scope, loc: &Loc) -> io::Result<()> {
        let now = match scope.open(loc, KEY_READ) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            k => Tree::read(&k?)?,
        };
        if !self.covers(&now) {
            return Err(fail("Registry key changed after review"));
        }
        now.erase(scope, loc)
    }
    fn erase(&self, scope: &Scope, loc: &Loc) -> io::Result<()> {
        for (name, c) in &self.children {
            c.erase(scope, &loc.child(name))?
        }
        scope.erase(loc)
    }
    /// Recreates whatever is missing. Existing different values are conflicts and stay.
    pub fn restore(&self, scope: &Scope, loc: &Loc) -> io::Result<()> {
        let k = scope.create(loc)?;
        for (name, t, b) in &self.values {
            match get(&k, name) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => put(&k, name, &(*t, b.clone()))?,
                Err(e) => return Err(e),
                Ok(raw) if raw.0 == *t && raw.1 == *b => (),
                Ok(_) => return Err(fail(format!("{} has a newer value", loc.label()))),
            }
        }
        for (name, c) in &self.children {
            c.restore(scope, &loc.child(name))?
        }
        if !self.security.is_empty() && security(&k) != self.security {
            use windows_sys::Win32::Storage::FileSystem::WRITE_DAC;
            let k = scope.open(loc, KEY_READ | WRITE_DAC)?;
            let mut b = vec![0u32; self.security.len().div_ceil(4)];
            for (i, c) in self.security.chunks(4).enumerate() {
                let mut w = [0; 4];
                w[..c.len()].copy_from_slice(c);
                b[i] = u32::from_le_bytes(w)
            }
            let code = unsafe {
                RegSetKeySecurity(
                    k.raw_handle() as _,
                    DACL_SECURITY_INFORMATION,
                    b.as_mut_ptr().cast(),
                )
            };
            if code != 0 {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
        }
        Ok(())
    }
    pub fn matches(&self, scope: &Scope, loc: &Loc) -> bool {
        scope
            .open(loc, KEY_READ)
            .and_then(|k| Tree::read(&k))
            .is_ok_and(|t| t.same(self))
    }
    fn same(&self, o: &Tree) -> bool {
        self.values == o.values
            && self.children.len() == o.children.len()
            && self
                .children
                .iter()
                .zip(&o.children)
                .all(|(a, b)| a.0 == b.0 && a.1.same(&b.1))
    }
}
