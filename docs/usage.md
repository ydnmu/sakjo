# Usage and validation

## Interface

Click a row to select it. Ctrl+click adds rows. Right-click opens the actions, and dimmed actions are not available for that application. With several rows selected, Uninstall opens one review for all of them. Confirm it once. A failed or unverified result stops the sequence.

The ⋯ menu holds Leftovers, Storage, Installation tracker, History, Settings and Export inventory. The round arrow refreshes the list.

| Key | Effect |
|---|---|
| Up, Down, Home, End, Page Up, Page Down | Move the selection. Ctrl adds rows. |
| Menu key or Shift+F10 | Actions of the selected row |
| Enter | Properties |
| F10 | The ⋯ menu |
| Ctrl+F | Search |
| F5 | Refresh |
| Esc | Close, cancel a measurement or go back |

Dark is the default theme. Choose Settings → Theme → Liquid Glass to adjust transparency up to 80%. Zero switches back to Dark. Sakjo remembers the theme and last nonzero level, including explicit choices from beta 1. Show system components and Quiet uninstall apply until Sakjo is closed. Windows shows a solid background when its own transparency effects are off, in high contrast, and usually while the window is inactive. --opaque and --glass override the setting for one start.

The data folder contains the cached inventory, export files, installation baseline, receipts and operation records. Set optional portable parent directories in roots.txt there, one absolute path per line. Records and screenshots contain local paths and software names. Review before sharing.

## Inventory and storage

Both Windows registry views and scopes, current-user packages, Steam and Epic manifests and selected portable, WinGet and Scoop directories feed the inventory. The first view can use a cached snapshot. Expensive metadata, icons, action eligibility and disk scans run on workers. Install dates use YYYY-MM-DD when available. Some package identifiers cannot be mapped to a friendly name. Generic symbols cover missing images.

Visible rows request allocated space. Opening Storage queues the filtered list. A dash means no measurement is available. A lower bound marks skipped entries. For a missing installation directory, a matching product, executable stem and parent folder can supply an inferred measurement. Properties identifies that source. Do not add values across overlapping application folders.

The automatic worker retains up to 200,000 file and folder identities per session. It checks unprivileged USN changes on refresh, invalidates matching roots and rescans on journal errors, gaps or unsupported records. No journal is created. The NTFS path reads directory metadata in batches and deduplicates file IDs within each tree. Unsupported queries fall back to handle enumeration. Manual storage scans use file handles and distinguish hard links. Quick scans do not know the external link count, so category totals can differ. Reclaimable cache estimates apply only to individually validated single-link files. In-place quarantine frees zero bytes. Category names describe heuristics. Shared ownership across independent roots remains incomplete.

## Review and recovery

**Uninstall** runs the vendor's own uninstaller (MSI, MSIX, Inno Setup, NSIS and other registered products) and follows the copies it starts. The result combines the exit code with what Windows reports afterwards: completed, cancelled, failed, waiting for a restart, or closed without removing anything. After a completed removal Sakjo looks for leftovers and opens a preview. Vendor actions cannot be undone by Sakjo.

**Force uninstall** is for missing or broken uninstallers. It collects installation folders, data folders, shortcuts, startup entries, file types, shell and COM registrations, environment variables, services, scheduled tasks, running programs and the product registration. Products managed by Windows Installer or MSIX are refused, because deleting their files would damage Windows' own records.

Files that were in the product's folder before it was installed are kept when the installer's record is complete. Files of unknown origin that look like keys, wallets or sign-ins are kept as personal data.

**Leftovers → Scan folders** checks products that are gone: those Sakjo removed, those missing since an earlier inventory, and Inno Setup records whose product is registered nowhere.

Every item shows its evidence. *Confirmed* items can be ticked together. *Probable* items must be ticked one by one. Everything else is listed under Kept with the reason. Nothing is ticked in advance.

| Action | Can be restored |
|---|---|
| Files and folders | Yes. Moved to quarantine on the same drive. No space is freed until you choose Free space in History. |
| Registry keys and values, environment entries | Yes, including types and key permissions. Newer values are never overwritten. |
| Services | Yes, with configuration. Drivers, shared hosts and services that store a password are kept. |
| Scheduled tasks | Yes. Tasks that store a password are kept. |
| Closed programs | No. They are not started again. |
| Vendor uninstallers | No. |
| Free space permanently | No. |

Each removal writes its complete plan to disk before the first change. After a crash or power loss, History shows *Restore interrupted*. Restoring compares the plan with what is really there, so it can be repeated safely. If one item fails, the others continue, the product registration stays, and the report names the item and any program holding it.

Machine-wide items need administrator approval. Sakjo starts a second copy of itself for that one request. It scans again on its own, accepts only items that it finds itself and that you reviewed, and asks once more. Locked files in Program Files can be moved at the next restart.

Settings contains **Quiet uninstall** (off by default). It uses the vendor's quiet command or the known switch for MSI, Inno Setup, NSIS and Squirrel. Other uninstallers still show their window.

### Known limits

- Programs installed directly under a drive root, such as C:\Tool, are kept.
- Firewall rules, drivers, WMI and shell namespace extensions are not removed.
- A per-user uninstaller that demands administrator rights is not elevated. Use Windows Settings.
- InstallShield removal has not been verified.
- Quarantined files stay until you free them. There is no automatic expiry.
- Standard-user scans can miss protected SYSTEM tasks. Exact task security restoration remains unverified.

## Build

Run Cargo from the repository root so it picks up the static CRT configuration. Resource compilation requires the Windows SDK. Set RC to the full path of rc.exe for a nonstandard installation.

Stable Rust x86_64-pc-windows-msvc, MSVC Build Tools and Windows SDK. The library contains inventory, storage, ownership and removal logic. The binary implements Win32/GDI drawing, Desktop Window Manager composition and CLI handling. There is no web runtime, telemetry or background service.

~~~powershell
cargo fmt --check
cargo clippy --locked --release --all-targets -- -D warnings
cargo test --locked --release -- --nocapture
cargo build --locked --release --bin sakjo
~~~

For local release packaging, install the Rust documentation component and run `./scripts/package.ps1` with PowerShell 7. It includes the standard library notices, builds both archives and writes SHA-256 checksums under dist.

## Command line

Pipe console output in PowerShell to wait for the GUI subsystem executable.

~~~powershell
.\Sakjo.exe --bench | Out-String
$apps = .\Sakjo.exe --inventory | ConvertFrom-Json
.\Sakjo.exe --plan $apps[0].id | Out-String
.\Sakjo.exe --measure "$PWD" | Out-String
.\Sakjo.exe --journal "$PWD" | Out-String
.\Sakjo.exe --export .\inventory.json | Out-String
~~~

The read-only journal probe neither creates nor resizes a journal. --track replaces one inventory baseline. --diff compares identifiers and versions. --review ID prints a complete force plan without changing anything. --leftovers, --transactions and --evaluate are read-only too. --scan and --deep are the older name-based listings. --profile appends paint timings in the working directory. --profile --opaque forces the opaque comparison mode. Runtime state lives in %LOCALAPPDATA%\SakjoUninstaller.

Run benchmark.ps1 and storage-benchmark.ps1 from an empty scratch working directory with the release binary in the parent of the source directory. Both start and close their own Sakjo processes. The first script appends six runs to verified.txt. The second samples storage activity. Both write first-paint.txt through --profile.

See [release notes](../CHANGELOG.md) for tested scope and limitations.

## Engine validation

~~~powershell
cargo test --offline --release --locked -- --nocapture
python bench-hidden.py 5 ..\Sakjo.exe
~~~

Real packages, installed for the current user into a temporary folder and removed again. This needs NSIS and WiX, and downloads nothing.

~~~powershell
./packages/build.ps1 -Out C:\Temp\sakjo-packages
$env:SAKJO_PACKAGES='C:\Temp\sakjo-packages'
cargo test --offline --locked --test packages real_ -- --ignored
~~~

Tests use temporary folders, HKCU\Software\SakjoFixture-* branches, one disabled per-user task and, for the lifecycle tests, one HKCU uninstall entry each. All are removed again. Four older tests need registry transactions and fail with error 6801 where Windows does not provide them, for example inside some app containers. bench-hidden.py starts Sakjo on a hidden desktop with a temporary data folder. guest-validation.ps1 covers administrator, service and restart paths and is only for a disposable virtual machine.
