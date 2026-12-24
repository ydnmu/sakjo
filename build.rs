use std::{collections::HashMap, env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=identity.ini");
    println!("cargo:rerun-if-env-changed=RC");
    let id: HashMap<_, _> = include_str!("identity.ini")
        .lines()
        .filter_map(|s| s.split_once('='))
        .collect();
    let (name, title, exe, icon) = (id["name"], id["title"], id["executable"], id["icon"]);
    for s in [name, title, exe, icon] {
        assert!(!s.is_empty() && !s.contains(['"', '\\', '\r', '\n']));
    }
    println!("cargo:rustc-env=PRODUCT_NAME={name}");
    println!("cargo:rustc-env=PRODUCT_TITLE={title}");
    println!("cargo:rerun-if-changed={icon}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let res = out.join("product.res");
    let version = env!("CARGO_PKG_VERSION");
    let num = version.split('-').next().unwrap().replace('.', ",");
    println!("cargo:rerun-if-changed=assets/windows.manifest");
    println!("cargo:rustc-link-arg-bin=sakjo=/MANIFEST:NO");
    fs::copy("assets/windows.manifest", out.join("windows.manifest")).unwrap();
    fs::copy(icon, out.join("product.ico")).unwrap();
    fs::write(
        out.join("product.rc"),
        format!(
            r#"#pragma code_page(65001)
101 ICON "product.ico"
1 24 "windows.manifest"
1 VERSIONINFO
 FILEVERSION {num},0
 PRODUCTVERSION {num},0
 FILEOS 0x40004
 FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904B0"
  BEGIN
   VALUE "FileDescription", "{title}"
   VALUE "FileVersion", "{version}"
   VALUE "ProductName", "{name}"
   VALUE "ProductVersion", "{version}"
   VALUE "OriginalFilename", "{exe}"
   VALUE "InternalName", "{name}"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x409, 1200
 END
END
"#
        ),
    )
    .unwrap();
    let rc = env::var_os("RC")
        .map(PathBuf::from)
        .or_else(|| {
            let sdk = PathBuf::from(env::var_os("ProgramFiles(x86)")?).join("Windows Kits/10/bin");
            fs::read_dir(sdk)
                .ok()?
                .flatten()
                .map(|e| e.path().join("x64/rc.exe"))
                .filter(|p| p.is_file())
                .max()
        })
        .unwrap_or_else(|| "rc.exe".into());
    let status = Command::new(rc)
        .current_dir(out)
        .args(["/nologo", "/fo", "product.res", "product.rc"])
        .status()
        .expect("Install Windows SDK or set RC to rc.exe");
    assert!(status.success(), "Resource compilation failed");
    println!("cargo:rustc-link-arg-bin=sakjo={}", res.display());
}
