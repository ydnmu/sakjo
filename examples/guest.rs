//! Drives the real removal paths inside a disposable virtual machine. See guest-validation.ps1.
//! It uses the same library calls as the window, including the administrator helper and its prompt.
use sakjo::{detect::*, *};
use std::collections::HashSet;

fn virtual_machine() -> bool {
    let k = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"HARDWARE\DESCRIPTION\System\BIOS");
    let Ok(k) = k else { return false };
    let read = |n| k.get_value::<String, _>(n).unwrap_or_default();
    let s = format!(
        "{} {}",
        read("SystemManufacturer"),
        read("SystemProductName")
    );
    [
        "VMware",
        "VirtualBox",
        "Virtual Machine",
        "QEMU",
        "KVM",
        "Xen",
    ]
    .iter()
    .any(|v| s.contains(v))
}
fn show(p: &Plan) {
    println!("PLAN {:?} | {} | {}", p.mode, p.app.name, p.app.id);
    for c in &p.candidates {
        let side = if c.machine { "machine" } else { "user" };
        println!("  {:?} | {side} | {} | {}", c.class, c.title, c.why())
    }
    for k in &p.preserved {
        println!("  kept {:?} | {} | {}", k.class, k.resource, k.why)
    }
}
fn choose(p: &Plan, how: &str) -> HashSet<usize> {
    if how == "all" {
        (0..p.candidates.len()).collect()
    } else {
        p.recommended()
    }
}
fn product(name: &str) -> Result<App, String> {
    let all = inventory()?;
    let mut v = all.into_iter().filter(|a| a.name.starts_with(name));
    v.next().ok_or(format!("{name} is not installed"))
}
fn plan(scope: &scope::Scope, a: &App, mode: Mode, mem: &Memory) -> Result<Plan, String> {
    scan(scope, a, &inventory()?, mem, mode, true)
}
fn execute(scope: &scope::Scope, p: &Plan, how: &str) -> Result<(), String> {
    let _guard = operation_guard().map_err(|e| e.to_string())?;
    let r = broker::execute(scope, p, &choose(p, how), &inventory()?).map_err(|e| e.to_string())?;
    println!("REPORT {}", r.text());
    Ok(())
}
fn run(a: &[String]) -> Result<(), String> {
    let scope = scope::Scope::system();
    let arg = |i: usize| a.get(i).map(String::as_str).unwrap_or("");
    let last = |id: &str| {
        let h = engine::history(&scope);
        h.into_iter()
            .find(|e| e.tx.id == id || (id.is_empty() && e.status != engine::Status::Purged))
            .map(|e| e.tx.id)
            .ok_or("No transaction".to_owned())
    };
    match arg(0) {
        "--broker" => broker::main(arg(1), arg(2)).map_err(|e| e.to_string())?,
        "list" => {
            for x in inventory()? {
                println!(
                    "{} | {} | {} | {} | {}",
                    x.name, x.id, x.kind, x.dir, x.issue
                )
            }
        }
        "review" => {
            let x = product(arg(1))?;
            let mem = remember(&scope, &x, &inventory()?);
            show(&plan(&scope, &x, Mode::Force, &mem)?)
        }
        "force" => {
            let x = product(arg(1))?;
            let mem = remember(&scope, &x, &inventory()?);
            let p = plan(&scope, &x, Mode::Force, &mem)?;
            show(&p);
            execute(&scope, &p, arg(2))?
        }
        // The vendor's own removal, then the leftovers that Sakjo offers afterwards.
        "native" => {
            let x = product(arg(1))?;
            let done = removal::run(&x, arg(3) == "quiet")?;
            println!("VENDOR {}", done.text);
            if x.kind == "MSIX" {
                if inventory()?.iter().any(|a| a.id == x.id) {
                    return Err("Package still registered".into());
                }
                return Ok(());
            }
            let p = plan(&scope, &x, Mode::Leftover, &done.memory)?;
            show(&p);
            if !p.candidates.is_empty() && arg(2) != "none" {
                execute(&scope, &p, arg(2))?
            }
        }
        "leftovers" => {
            for (_, p) in history::leftovers(scope.clone(), &inventory()?, true) {
                show(&p);
                if arg(1) == p.app.name && !p.candidates.is_empty() {
                    execute(&scope, &p, arg(2))?
                }
            }
        }
        "history" => {
            for e in engine::history(&scope) {
                println!(
                    "{} | {:?} | {} | {} | machine={} | {} items",
                    e.tx.id,
                    e.status,
                    e.tx.name,
                    e.tx.mode,
                    e.tx.machine,
                    e.tx.ops.len()
                )
            }
        }
        "undo" => {
            let r = broker::undo(&scope, &last(arg(1))?).map_err(|e| e.to_string())?;
            println!("REPORT {}", r.text())
        }
        "purge" => {
            let n = broker::purge(&scope, &last(arg(1))?).map_err(|e| e.to_string())?;
            println!("FREED {n}")
        }
        _ => {
            return Err(
                "list | review NAME | force NAME HOW | native NAME HOW [quiet] | leftovers [NAME HOW] | history | undo [ID] | purge [ID]   (HOW is all, recommended or none)"
                    .into(),
            );
        }
    }
    Ok(())
}
fn main() {
    let a: Vec<_> = std::env::args().skip(1).collect();
    if !virtual_machine() {
        eprintln!("Only for a disposable virtual machine");
        std::process::exit(2)
    }
    if let Err(e) = run(&a) {
        println!("ERROR {e}");
        std::process::exit(1)
    }
}
