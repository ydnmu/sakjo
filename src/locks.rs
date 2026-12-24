use super::*;
use std::ptr::null;
use windows_sys::Win32::System::RestartManager::*;
// Concurrent Restart Manager and WinTrust calls caused intermittent native
// access violations on the test host. Keep both inspections on workers and serialize them.
pub(crate) static NATIVE_INSPECTION: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub fn holders(path: &Path) -> Result<Vec<String>, u32> {
    let _inspection = NATIVE_INSPECTION.lock().unwrap_or_else(|e| e.into_inner());
    let mut session = 0;
    let mut key = [0u16; 33];
    let p = wide(&path.to_string_lossy());
    unsafe {
        let code = RmStartSession(&mut session, 0, key.as_mut_ptr());
        if code != 0 {
            return Err(code);
        }
        struct Guard(u32);
        impl Drop for Guard {
            fn drop(&mut self) {
                unsafe {
                    RmEndSession(self.0);
                }
            }
        }
        let _guard = Guard(session);
        let code = RmRegisterResources(session, 1, &p.as_ptr(), 0, null(), 0, null());
        if code != 0 {
            return Err(code);
        }
        let mut rows = vec![RM_PROCESS_INFO::default(); 16];
        loop {
            let mut needed = 0;
            let mut count = rows.len() as u32;
            let mut reasons = 0;
            let code = RmGetList(
                session,
                &mut needed,
                &mut count,
                rows.as_mut_ptr(),
                &mut reasons,
            );
            if code == 234 && needed <= 512 && needed > count {
                rows.resize(needed as usize, RM_PROCESS_INFO::default());
                continue;
            }
            if code != 0 {
                return Err(code);
            }
            return Ok(rows
                .iter()
                .take(count as usize)
                .map(|r| {
                    let n = r
                        .strAppName
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(r.strAppName.len());
                    format!(
                        "{} (PID {})",
                        String::from_utf16_lossy(&r.strAppName[..n]),
                        r.Process.dwProcessId
                    )
                })
                .collect());
        }
    }
}
pub fn explain(p: &Path, e: std::io::Error) -> std::io::Error {
    if matches!(e.raw_os_error(), Some(32 | 33))
        && let Ok(v) = holders(p)
        && !v.is_empty()
    {
        return std::io::Error::other(format!(
            "Locked by {}. Close it before retrying.",
            v.join(", ")
        ));
    }
    e
}
