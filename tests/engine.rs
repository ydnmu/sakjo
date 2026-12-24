use sakjo::{disk::*, removal::*, *};
use std::{fs, io, os::windows::fs::OpenOptionsExt};
#[test]
fn commands() {
    for s in [
        "cmd /c anything",
        "C:\\Program Files\\uninstall.exe /S",
        "\"C:\\x.exe\"bad",
        r"\\server\bin.exe",
        r"C:\foo\..\x.exe",
        "",
    ] {
        assert!(parse(s).is_err())
    }
    assert_eq!(
        parse(r#""C:\Program Files\测试\unins.exe" /x"#).unwrap().1,
        "/x"
    );
    assert!(guid("{12345678-0123-4567-89ab-abcdef012345}"));
    assert!(!guid("{abcd}"));
    assert_eq!(status(1602), "Cancelled");
    assert!(status(3010).contains("Reboot"));
    assert!(status(1).contains("Nonzero"))
}
#[test]
fn inventory_rules() {
    let mut a = App {
        id: r"User 64\Test".into(),
        dir: r"C:\Programs\Company".into(),
        ..Default::default()
    };
    a.kind = "EXE".into();
    a.assess();
    assert!(a.issue.contains("Missing"));
    let mut b = a.clone();
    b.id = r"User 32\Test".into();
    assert_eq!(dedup(vec![a.clone(), b.clone()]).len(), 1);
    let mut separate = b.clone();
    separate.dir.push_str(r"\Other");
    assert_eq!(dedup(vec![a.clone(), separate]).len(), 2);
    b.version = "2".into();
    assert_eq!(dedup(vec![a.clone(), b.clone()]).len(), 2);
    b.dir.push_str(r"\Other");
    assert!(overlap(&a, &[b]));
    a.name = "Shared Runtime".into();
    assert!(blocked(&a))
}
#[test]
fn usage() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let p = dir
        .path()
        .join("日本語")
        .join("x".repeat(140))
        .join("y".repeat(130));
    fs::create_dir_all(&p)?;
    let f = p.join("one.exe");
    fs::write(&f, [0; 8192])?;
    fs::hard_link(&f, p.join("alias"))?;
    let m = measure(dir.path(), || false)?;
    assert_eq!((m.files, m.logical, m.skipped), (1, 8192, 0));
    assert_eq!(m.categories[9], m.allocated);
    let _lock = fs::OpenOptions::new().read(true).share_mode(0).open(&f)?;
    assert!(measure(dir.path(), || true).is_err());
    assert_eq!(
        category(std::path::Path::new(r"Documents\cache\app.exe")),
        8
    );
    Ok(())
}
#[test]
fn large() {
    let mut a: Vec<_> = (0..50000)
        .map(|i| App {
            name: format!("Product {i}"),
            id: i.to_string(),
            ..Default::default()
        })
        .collect();
    for x in &mut a {
        x.index()
    }
    let t = std::time::Instant::now();
    assert_eq!(
        a.iter()
            .filter(|x| x.search.contains("product 49999"))
            .count(),
        1
    );
    println!("50k search {:?}", t.elapsed())
}
