//! Records written by installers: Inno Setup logs, Windows Installer components,
//! image metadata and signer names. All read-only.
use super::*;
use scope::{Hive, Loc, Scope};
use std::{collections::HashMap, io};

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub files: Vec<PathBuf>,
    pub shared: Vec<PathBuf>,
    /// Replaced by the installer. The vendor uninstaller deletes them, but they may predate it.
    pub replaced: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
    /// Keys removed as a whole by the vendor uninstaller.
    pub keys: Vec<Loc>,
    pub values: Vec<(Loc, String)>,
}
fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Damaged installer log")
}
fn crc(b: &[u8]) -> u32 {
    !b.iter().fold(!0u32, |mut c, x| {
        c ^= *x as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb88320 & (c & 1).wrapping_neg())
        }
        c
    })
}
fn word(b: &[u8], at: usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        b.get(at..at + 4).ok_or_else(bad)?.try_into().unwrap(),
    ))
}
/// Layout per jrsoftware/issrc Setup.UninstallLog.pas. Reimplemented from the format.
pub fn inno(b: &[u8]) -> io::Result<Manifest> {
    let wide64 = b.starts_with(b"Inno Setup Uninstall Log (b) 64-bit\0");
    if !wide64 && !b.starts_with(b"Inno Setup Uninstall Log (b)\0") {
        return Err(bad());
    }
    let head = |at: usize| -> io::Result<String> {
        let s = b.get(at..at + 128).ok_or_else(bad)?;
        Ok(String::from_utf8_lossy(s.split(|c| *c == 0).next().unwrap()).into_owned())
    };
    if word(b, 444)? != crc(b.get(..444).ok_or_else(bad)?) {
        return Err(bad());
    }
    let mut m = Manifest {
        id: head(64)?,
        name: head(192)?,
        ..Default::default()
    };
    let (count, end) = (word(b, 324)?, word(b, 328)? as usize);
    let mut data = Vec::with_capacity(b.len());
    let mut at = 448;
    while at < end.min(b.len()) {
        let size = word(b, at)?;
        let block = b.get(at + 12..at + 12 + size as usize).ok_or_else(bad)?;
        if size != !word(b, at + 4)? || size > 4096 || word(b, at + 8)? != crc(block) {
            return Err(bad());
        }
        data.extend_from_slice(block);
        at += 12 + size as usize
    }
    let mut at = 0;
    for _ in 0..count {
        let ty = u16::from_le_bytes(data.get(at..at + 2).ok_or_else(bad)?.try_into().unwrap());
        let flags = word(&data, at + 2)?;
        let size = word(&data, at + 6)? as usize;
        let body = data.get(at + 10..at + 10 + size).ok_or_else(bad)?;
        at += 10 + size;
        if !(0x81..=0x8a).contains(&ty) {
            continue;
        }
        let s = strings(body)?;
        // Newer versions of Inno Setup record some paths in the extended form.
        let Some(first) = s
            .first()
            .map(|s| s.strip_prefix(r"\\?\").unwrap_or(s).to_owned())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let key = || {
            // The low bits name the predefined key, bit 24 selects the 64-bit view.
            let view = if flags & 0x01000000 != 0 { 64 } else { 32 };
            match flags & 0x80ffffff {
                0x80000001 => Some(Loc::new(Hive::User, 64, first.as_str())),
                0x80000002 => Some(Loc::new(Hive::Machine, view, first.as_str())),
                _ => None,
            }
        };
        match ty {
            0x82 if flags & 8 != 0 => m.shared.push(first.into()),
            0x82 if flags & 1 != 0 => m.replaced.push(first.into()),
            0x82 => m.files.push(first.into()),
            0x81 if flags & 2 != 0 => m.dirs.push(first.trim_end_matches('\\').into()),
            0x81 => m.files.push(first.into()),
            0x86 => m.keys.extend(key()),
            0x89 => {
                if let (Some(k), Some(v)) = (key(), s.get(1)) {
                    m.values.push((k, v.clone()))
                }
            }
            0x8a => m.shared.push(first.into()),
            _ => (),
        }
    }
    for v in [&mut m.files, &mut m.shared, &mut m.replaced, &mut m.dirs] {
        v.sort();
        v.dedup()
    }
    Ok(m)
}
fn strings(b: &[u8]) -> io::Result<Vec<String>> {
    let mut v = vec![];
    let mut at = 0;
    while let Some(&tag) = b.get(at) {
        at += 1;
        let n = match tag {
            0xff => break,
            0xfe => {
                at += 4;
                word(b, at - 4)? as i32
            }
            0xfd => {
                at += 2;
                let s = b.get(at - 2..at).ok_or_else(bad)?;
                u16::from_le_bytes([s[0], s[1]]) as i32
            }
            n => n as i32,
        };
        let s = b.get(at..at + n.unsigned_abs() as usize).ok_or_else(bad)?;
        v.push(if n < 0 {
            let u: Vec<u16> = s
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&u)
        } else {
            String::from_utf8_lossy(s).into_owned()
        });
        at += s.len()
    }
    Ok(v)
}
/// Every readable log directly inside a folder.
pub fn logs(dir: &Path) -> Vec<Manifest> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.starts_with("unins") && n.ends_with(".dat")
        })
        .filter(|e| {
            e.metadata()
                .is_ok_and(|m| m.is_file() && m.len() < 64 << 20)
        })
        .filter_map(|e| inno(&fs::read(e.path()).ok()?).ok())
        .collect()
}

/// Windows Installer stores GUIDs with each field reversed.
pub fn packed(guid: &str) -> Option<String> {
    if !removal::guid(guid) {
        return None;
    }
    let hex: Vec<char> = guid.chars().filter(char::is_ascii_hexdigit).collect();
    let mut out = String::new();
    let mut at = 0;
    for n in [8, 4, 4, 2, 2, 2, 2, 2, 2, 2, 2] {
        out.extend(hex[at..at + n].iter().rev());
        at += n
    }
    Some(out.to_uppercase())
}
/// Component key files of one product. Components with other clients are shared.
/// `dir` is the registered folder. It helps when no component names a file.
pub fn components(scope: &Scope, product: &str, dir: &Path) -> Manifest {
    let mut m = Manifest {
        id: product.into(),
        ..Default::default()
    };
    let Some(code) = packed(product) else {
        return m;
    };
    let base = Loc::new(
        Hive::Machine,
        64,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData",
    );
    let Ok(users) = scope.open(&base, KEY_READ) else {
        return m;
    };
    for sid in users.enum_keys().flatten() {
        // Only the per-machine store and per-user stores that know this product.
        if users
            .open_subkey(format!(r"{sid}\Products\{code}"))
            .is_err()
        {
            continue;
        }
        let Ok(all) = users.open_subkey(format!(r"{sid}\Components")) else {
            continue;
        };
        // Read as a whole only when several products are compared.
        let rows = scope.once(&format!("components {sid} {}", scope.batch(&code)), || {
            let mut rows: Vec<(String, String, bool, String)> = vec![];
            for c in all.enum_keys().flatten() {
                let Ok(k) = all.open_subkey(&c) else { continue };
                if !scope.is_batch() {
                    if let Ok(path) = k.get_value::<String, _>(&code) {
                        let many = k.enum_values().flatten().take(2).count() > 1;
                        rows.push((code.clone(), path, many, c.clone()))
                    }
                    continue;
                }
                let names: Vec<_> = k.enum_values().flatten().map(|v| v.0).collect();
                for n in &names {
                    if let Ok(path) = k.get_value::<String, _>(n) {
                        rows.push((n.clone(), path, names.len() > 1, c.clone()))
                    }
                }
            }
            rows
        });
        let mut known = HashMap::new();
        for (_, path, many, component) in rows.iter().filter(|r| r.0 == code) {
            let shared = *many || path.get(1..2) == Some("?");
            let path = path.replacen('?', ":", 1);
            known.insert(component.to_uppercase(), (path.clone(), shared));
            if path.get(1..3) != Some(":\\") {
                continue;
            }
            if path.ends_with('\\') {
                m.dirs.push(path.trim_end_matches('\\').into())
            } else if shared {
                m.shared.push(path.into())
            } else {
                m.files.push(path.into())
            }
        }
        let cached = users
            .open_subkey(format!(r"{sid}\Products\{code}\InstallProperties"))
            .and_then(|k| k.get_value::<String, _>("LocalPackage"));
        if let Some(t) = cached.ok().and_then(|p| msi::read(Path::new(&p))) {
            let have: HashSet<_> = m.files.iter().map(|p| scope::lower(p)).collect();
            for (path, shared) in msi::locate(&t, &known, dir) {
                if shared {
                    m.shared.push(path)
                } else if !have.contains(&scope::lower(&path)) {
                    m.files.push(path)
                }
            }
        }
    }
    m
}
/// The package that Windows Installer keeps for every installed product. Opened read-only as a
/// database. Nothing in it is executed.
mod msi {
    use super::*;
    #[link(name = "msi")]
    unsafe extern "system" {
        fn MsiOpenDatabaseW(path: *const u16, mode: *const u16, db: *mut u32) -> u32;
        fn MsiDatabaseOpenViewW(db: u32, query: *const u16, view: *mut u32) -> u32;
        fn MsiViewExecute(view: u32, record: u32) -> u32;
        fn MsiViewFetch(view: u32, record: *mut u32) -> u32;
        fn MsiRecordGetStringW(record: u32, field: u32, text: *mut u16, len: *mut u32) -> u32;
        fn MsiCloseHandle(h: u32) -> u32;
    }
    struct Handle(u32);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                MsiCloseHandle(self.0);
            }
        }
    }
    #[derive(Default)]
    pub struct Tables {
        /// Id, parent and folder name.
        pub dirs: Vec<[String; 3]>,
        /// Id, GUID and folder id.
        pub components: Vec<[String; 3]>,
        /// Name, component id and size.
        pub files: Vec<[String; 3]>,
    }
    fn rows(db: &Handle, query: &str) -> Option<Vec<[String; 3]>> {
        let mut out = vec![];
        unsafe {
            let mut view = 0;
            if MsiDatabaseOpenViewW(db.0, wide(query).as_ptr(), &mut view) != 0 {
                return None;
            }
            let view = Handle(view);
            if MsiViewExecute(view.0, 0) != 0 {
                return None;
            }
            let mut buffer = vec![0u16; 1024];
            loop {
                let mut r = 0;
                match MsiViewFetch(view.0, &mut r) {
                    0 => (),
                    259 => return Some(out),
                    _ => return None,
                }
                let r = Handle(r);
                let mut row: [String; 3] = Default::default();
                for (i, cell) in row.iter_mut().enumerate() {
                    let mut n = buffer.len() as u32;
                    if MsiRecordGetStringW(r.0, i as u32 + 1, buffer.as_mut_ptr(), &mut n) != 0 {
                        return None;
                    }
                    *cell = String::from_utf16_lossy(&buffer[..n as usize]);
                }
                out.push(row);
                if out.len() > 400_000 {
                    return None;
                }
            }
        }
    }
    pub fn read(p: &Path) -> Option<Tables> {
        if !local(p) || !p.is_file() {
            return None;
        }
        let mut db = 0;
        // A null mode means read-only.
        if unsafe { MsiOpenDatabaseW(wide(p.to_str()?).as_ptr(), std::ptr::null(), &mut db) } != 0 {
            return None;
        }
        let db = Handle(db);
        Some(Tables {
            dirs: rows(
                &db,
                "SELECT `Directory`,`Directory_Parent`,`DefaultDir` FROM `Directory`",
            )?,
            components: rows(
                &db,
                "SELECT `Component`,`ComponentId`,`Directory_` FROM `Component`",
            )?,
            files: rows(&db, "SELECT `FileName`,`Component_`,`FileSize` FROM `File`")?,
        })
    }
    /// "short|long:source" names the target folder first. A dot means the folder of the parent.
    fn long(s: &str, folder: bool) -> &str {
        let s = if folder {
            s.split(':').next().unwrap_or(s)
        } else {
            s
        };
        s.rsplit('|').next().unwrap_or(s)
    }
    /// Full paths of all files that are present with the size in the package, and whether
    /// another product uses the same component.
    pub fn locate(
        t: &Tables,
        known: &HashMap<String, (String, bool)>,
        hint: &Path,
    ) -> Vec<(PathBuf, bool)> {
        let component: HashMap<_, _> = t
            .components
            .iter()
            .map(|[id, guid, dir]| {
                let k = packed(guid).and_then(|g| known.get(&g.to_uppercase()));
                (id.as_str(), (dir.as_str(), k))
            })
            .collect();
        let mut at: HashMap<&str, PathBuf> = HashMap::new();
        for (dir, k) in component.values() {
            if let Some((path, _)) = k
                && local(Path::new(path))
            {
                let p = Path::new(path);
                let folder = if path.ends_with('\\') {
                    Some(p)
                } else {
                    p.parent()
                };
                if let Some(f) = folder {
                    at.entry(dir).or_insert_with(|| f.to_owned());
                }
            }
        }
        let fits = |p: &Path, size: &str| {
            fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len().to_string() == size)
        };
        if at.is_empty() && local(hint) {
            // The registered folder is the one that holds most of its files.
            let mut by: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
            for [name, c, size] in &t.files {
                if let Some((dir, _)) = component.get(c.as_str()) {
                    by.entry(dir).or_default().push((long(name, false), size))
                }
            }
            let best = by
                .iter()
                .map(|(d, v)| {
                    (
                        d,
                        v.iter().filter(|(n, s)| fits(&hint.join(n), s)).count(),
                        v.len(),
                    )
                })
                // Settings may have changed since, so not every file has to match.
                .filter(|(_, n, all)| n * 2 >= *all && *n > 0)
                .max_by_key(|(d, n, _)| (*n, std::cmp::Reverse(**d)));
            if let Some((dir, ..)) = best {
                at.insert(dir, hint.to_owned());
            }
        }
        // Neighbouring folders follow from the names in the package, downwards and upwards.
        loop {
            let before = at.len();
            for [id, parent, name] in &t.dirs {
                let name = long(name, true);
                if parent.is_empty() || parent == id {
                    continue;
                }
                match (
                    at.get(id.as_str()).cloned(),
                    at.get(parent.as_str()).cloned(),
                ) {
                    (None, Some(p)) => {
                        let p = if name == "." { p } else { p.join(name) };
                        at.insert(id, p);
                    }
                    (Some(p), None) if name == "." => {
                        at.insert(parent, p);
                    }
                    (Some(p), None)
                        if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)) =>
                    {
                        at.insert(parent, p.parent().unwrap().to_owned());
                    }
                    _ => (),
                }
            }
            if at.len() == before {
                break;
            }
        }
        t.files
            .iter()
            .filter_map(|[name, c, size]| {
                let (dir, k) = component.get(c.as_str())?;
                let name = long(name, false);
                let p = at.get(dir)?.join(name);
                let plain = !name.contains(['\\', '/', ':']) && name != "..";
                (plain && local(&p) && fits(&p, size)).then(|| (p, k.is_some_and(|k| k.1)))
            })
            .collect()
    }
    #[test]
    fn folders_from_package() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("App");
        fs::create_dir_all(app.join("bin")).unwrap();
        for (f, n) in [
            ("a.exe", 3),
            (r"bin\b.dll", 4),
            (r"bin\changed.cfg", 9),
            ("extra.txt", 1),
        ] {
            fs::write(app.join(f), vec![0; n]).unwrap()
        }
        let row = |v: &[[&str; 3]]| v.iter().map(|r| r.map(String::from)).collect::<Vec<_>>();
        let (one, two) = (
            "{5A1EF1C5-0002-4C1E-8B7D-51A7E0F1C501}",
            "{5A1EF1C5-0002-4C1E-8B7D-51A7E0F1C502}",
        );
        let t = Tables {
            dirs: row(&[
                ["TARGETDIR", "", "SourceDir"],
                ["HOME", "TARGETDIR", "APP~1|App:src"],
                ["BIN", "HOME", "bin"],
                ["SAME", "BIN", "."],
            ]),
            components: row(&[["C1", one, "HOME"], ["C2", two, "SAME"]]),
            files: row(&[
                ["A.EXE|a.exe", "C1", "3"],
                ["b.dll", "C2", "4"],
                ["changed.cfg", "C2", "5"],
                [r"..\evil.dll", "C1", "1"],
            ]),
        };
        let want = |shared| vec![(app.join("a.exe"), false), (app.join(r"bin\b.dll"), shared)];
        // Known only from the registered folder, as with per-user packages.
        assert_eq!(locate(&t, &HashMap::new(), &app), want(false));
        // Known from a component in the deepest folder, and shared with another product.
        let known = HashMap::from([(
            packed(two).unwrap().to_uppercase(),
            (app.join(r"bin\b.dll").display().to_string(), true),
        )]);
        assert_eq!(locate(&t, &known, Path::new("")), want(true));
        assert!(
            locate(&t, &HashMap::new(), d.path()).is_empty(),
            "wrong folder"
        );
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub company: String,
    pub product: String,
}
pub fn image(p: &Path) -> Image {
    use windows_sys::Win32::Storage::FileSystem::*;
    let mut out = Image::default();
    let path = wide(&p.to_string_lossy());
    unsafe {
        let n = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if n == 0 || n > 1 << 20 {
            return out;
        }
        let mut b = vec![0u32; (n as usize).div_ceil(4)];
        if GetFileVersionInfoW(path.as_ptr(), 0, n, b.as_mut_ptr().cast()) == 0 {
            return out;
        }
        let query = |s: &str| {
            let (mut q, mut len) = (std::ptr::null_mut(), 0);
            (VerQueryValueW(b.as_ptr().cast(), wide(s).as_ptr(), &mut q, &mut len) != 0 && len > 0)
                .then_some((q.cast::<u16>(), len as usize))
        };
        let Some((t, len)) = query(r"\VarFileInfo\Translation") else {
            return out;
        };
        if len < 4 {
            return out;
        }
        let (lang, page) = (*t, *t.add(1));
        let read = |name: &str| {
            query(&format!(r"\StringFileInfo\{lang:04x}{page:04x}\{name}"))
                .map(|(p, n)| {
                    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
                        .trim_end_matches('\0')
                        .trim()
                        .to_owned()
                })
                .unwrap_or_default()
        };
        out.company = read("CompanyName");
        out.product = read("ProductName");
    }
    out
}
/// Subject name of a valid embedded signature.
pub fn signer(p: &Path) -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::*;
    if !evidence::signature(p).starts_with("Signature accepted") {
        return None;
    }
    let path = wide(&p.to_string_lossy());
    unsafe {
        let (mut store, mut msg) = (std::ptr::null_mut(), std::ptr::null_mut());
        if CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            path.as_ptr().cast(),
            CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut store,
            &mut msg,
            std::ptr::null_mut(),
        ) == 0
        {
            return None;
        }
        let mut name = None;
        let mut n = 0;
        CryptMsgGetParam(
            msg,
            CMSG_SIGNER_CERT_INFO_PARAM,
            0,
            std::ptr::null_mut(),
            &mut n,
        );
        let mut b = vec![0u64; (n as usize).div_ceil(8).max(1)];
        if n > 0
            && CryptMsgGetParam(
                msg,
                CMSG_SIGNER_CERT_INFO_PARAM,
                0,
                b.as_mut_ptr().cast(),
                &mut n,
            ) != 0
        {
            let cert = CertFindCertificateInStore(
                store,
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                0,
                CERT_FIND_SUBJECT_CERT,
                b.as_ptr().cast(),
                std::ptr::null(),
            );
            if !cert.is_null() {
                let mut s = [0u16; 256];
                let n = CertGetNameStringW(
                    cert,
                    CERT_NAME_SIMPLE_DISPLAY_TYPE,
                    0,
                    std::ptr::null(),
                    s.as_mut_ptr(),
                    256,
                );
                if n > 1 {
                    name = Some(String::from_utf16_lossy(&s[..n as usize - 1]))
                }
                CertFreeCertificateContext(cert);
            }
        }
        CryptMsgClose(msg);
        CertCloseStore(store, 0);
        name
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tech {
    Inno,
    Nsis,
    InstallShield,
    Squirrel,
    Other,
}
/// Reads the uninstaller itself. File names alone are weak evidence.
pub fn technology(p: &Path) -> Tech {
    use std::io::Read;
    let s = p.to_string_lossy().to_lowercase();
    if s.contains(r"\installshield installation information\") {
        return Tech::InstallShield;
    }
    let mut b = vec![];
    if fs::File::open(p)
        .and_then(|f| f.take(6 << 20).read_to_end(&mut b))
        .is_err()
    {
        return Tech::Other;
    }
    let has = |n: &[u8]| {
        b.iter()
            .enumerate()
            .any(|(i, c)| *c == n[0] && b[i..].starts_with(n))
    };
    if has(b"Nullsoft.NSIS") || has(b"NullsoftInst") {
        Tech::Nsis
    } else if p.with_extension("dat").is_file() && has(b"Inno Setup") {
        Tech::Inno
    } else if s.ends_with(r"\update.exe") && has(b"Squirrel") {
        Tech::Squirrel
    } else {
        Tech::Other
    }
}
#[cfg(test)]
pub fn write_inno(id: &str, name: &str, records: &[(u16, u32, Vec<&str>)]) -> Vec<u8> {
    let mut data = vec![];
    for (ty, flags, strings) in records {
        let mut body = vec![];
        for s in strings {
            let u: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
            body.push(0xfe);
            body.extend((-(u.len() as i32)).to_le_bytes());
            body.extend(u)
        }
        body.push(0xff);
        data.extend(ty.to_le_bytes());
        data.extend(flags.to_le_bytes());
        data.extend((body.len() as u32).to_le_bytes());
        data.extend(body)
    }
    let mut b = vec![0u8; 448];
    let mut set = |at: usize, s: &[u8]| b[at..at + s.len()].copy_from_slice(s);
    set(0, b"Inno Setup Uninstall Log (b) 64-bit");
    set(64, id.as_bytes());
    set(192, name.as_bytes());
    set(320, &1054u32.to_le_bytes());
    set(324, &(records.len() as u32).to_le_bytes());
    let blocks: Vec<_> = data.chunks(4096).collect();
    let end = 448 + data.len() + blocks.len() * 12;
    set(328, &(end as u32).to_le_bytes());
    let sum = crc(&b[..444]);
    b[444..448].copy_from_slice(&sum.to_le_bytes());
    for c in blocks {
        let n = c.len() as u32;
        b.extend(n.to_le_bytes());
        b.extend((!n).to_le_bytes());
        b.extend(crc(c).to_le_bytes());
        b.extend(c)
    }
    b
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inno_log() {
        let long = format!(r"C:\Acme\{}", "x".repeat(5000));
        let b = write_inno(
            "{ID}",
            "Acme",
            &[
                (0x10, 0, vec!["ignored"]),
                (0x82, 0, vec![r"C:\Acme\a.exe", ""]),
                (0x82, 1, vec![r"C:\Acme\existed.ini"]),
                (0x82, 8, vec![r"C:\Common\shared.dll"]),
                (0x82, 0, vec![&long]),
                (0x82, 0, vec![r"\\?\C:\Acme\z.dll"]),
                (0x81, 2, vec![r"C:\Acme\"]),
                (0x86, 0x80000001, vec![r"Software\Acme"]),
                (0x89, 0x81000002, vec![r"Software\X", "V"]),
            ],
        );
        let m = inno(&b).unwrap();
        assert_eq!((m.id.as_str(), m.name.as_str()), ("{ID}", "Acme"));
        assert_eq!(
            m.files,
            [r"C:\Acme\a.exe", &long, r"C:\Acme\z.dll"].map(PathBuf::from)
        );
        assert_eq!(m.replaced, [PathBuf::from(r"C:\Acme\existed.ini")]);
        assert_eq!(m.shared, [PathBuf::from(r"C:\Common\shared.dll")]);
        assert_eq!(m.dirs, [PathBuf::from(r"C:\Acme")]);
        assert_eq!(m.keys, [Loc::new(Hive::User, 64, r"Software\Acme")]);
        assert_eq!(m.values[0].0.view, 64);
        for i in (0..b.len()).step_by(7) {
            let mut c = b.clone();
            c[i] ^= 0x55;
            let _ = inno(&c); // Any corruption must return, never panic.
            assert!(inno(&b[..i]).is_err());
        }
    }
    #[test]
    fn guid_packing() {
        assert_eq!(
            packed("{12345678-9ABC-DEF0-1234-56789ABCDEF0}").unwrap(),
            "87654321CBA90FED21436587A9CBED0F"
        );
        assert!(packed("nonsense").is_none())
    }
    #[test]
    fn system_image() {
        let p = PathBuf::from(expand(r"%SystemRoot%\System32\msiexec.exe"));
        assert_eq!(image(&p).company, "Microsoft Corporation");
        assert_eq!(technology(&p), Tech::Other)
    }
}
