<div align="center">

<img src="assets/sakjo.svg" width="88" alt="Sakjo logo">

# Sakjo

**See what an uninstall leaves behind. Remove it, or put it back.**

A small, open-source uninstaller for Windows, written in Rust.<br>One portable file of about 1.2 MB. No installer, no background service, no telemetry.

[![Release](https://img.shields.io/github/v/release/ydnmu/sakjo?include_prereleases&label=release&color=2b2c31)](https://github.com/ydnmu/sakjo/releases) [![Windows x64](https://img.shields.io/badge/Windows-x64-2b2c31)](#requirements) [![MIT license](https://img.shields.io/badge/license-MIT-2b2c31)](LICENSE)

[**Download the beta**](https://github.com/ydnmu/sakjo/releases/download/v0.7.0-beta.1/Sakjo-0.7.0-beta.1-windows-x64.zip) · [Release notes](https://github.com/ydnmu/sakjo/releases) · [Usage guide](docs/usage.md)

<img src="docs/sakjo.png" width="820" alt="Sakjo listing installed applications, with the actions menu open on one of them">

</div>

## What it does

- **Finds your software.** Desktop programs, Microsoft Store apps, Steam and Epic games, and selected portable, WinGet and Scoop folders in one searchable list.
- **Runs the real uninstaller.** One application or several in a row. Sakjo then checks with Windows whether the program is really gone.
- **Shows the leftovers.** Files, registry entries, shortcuts, services and scheduled tasks, each with the reason it was matched.
- **Handles broken installations.** *Force uninstall* helps when the original uninstaller is missing or fails.
- **Lets you change your mind.** Leftovers go to quarantine first and can be restored from History.
- **Measures disk space.** See which applications take the most room.

## You review before anything is removed

<div align="center">
<img src="docs/review.png" width="820" alt="Force uninstall review with confirmed items, their registry paths and the reason for each match">
</div>

Nothing is ticked in advance.

| Group | Meaning |
|---|---|
| **Confirmed** | Strong evidence, such as an entry that runs a file of the product. Can be ticked together. |
| **Probable** | Weaker evidence, such as a matching name. Ticked one by one. |
| **Kept** | Stays on your PC, with the reason. For example, another program uses it or it looks like a key or wallet. |

### What can be restored?

| Action | Restore from History |
|---|:---:|
| Files, folders and registry entries moved by Sakjo | Yes |
| Services and scheduled tasks removed by Sakjo | Yes |
| Changes made by the program's own uninstaller | No |
| Items deleted with *Free space* | No |

Quarantined files keep using disk space until you choose *Free space*.

## Get started

1. [Download the ZIP](https://github.com/ydnmu/sakjo/releases/download/v0.7.0-beta.1/Sakjo-0.7.0-beta.1-windows-x64.zip) and extract it.
2. Start **Sakjo.exe** as a regular user. It asks for administrator approval only when a removal needs it.
3. Right-click an application and choose **Uninstall**.

> [!IMPORTANT]
> This is a beta. Back up important files before removing software.
> The program is not code-signed yet, so Windows SmartScreen may show a warning. You can compare the file with the [published checksums](https://github.com/ydnmu/sakjo/releases/download/v0.7.0-beta.1/SHA256SUMS.txt):
>
> ```powershell
> Get-FileHash .\Sakjo.exe -Algorithm SHA256
> ```

### Requirements

Windows on a 64-bit Intel or AMD processor. The beta has been tested on Windows 11.

## Build from source

You need stable Rust for `x86_64-pc-windows-msvc`, the Visual Studio C++ Build Tools and the Windows SDK.

```powershell
git clone https://github.com/ydnmu/sakjo.git
cd sakjo
cargo build --locked --release --bin sakjo
```

The program is written to `target\release\sakjo.exe`. The [usage guide](docs/usage.md) covers keyboard shortcuts, recovery, known limits and tests.

## Help and contributing

Found a bug or a leftover that Sakjo missed? [Open an issue](https://github.com/ydnmu/sakjo/issues) with your Windows version and the steps. Please remove personal paths and names first. Report security problems [privately](SECURITY.md).

## License

[MIT](LICENSE) · [Third-party notices](THIRD-PARTY-NOTICES.md)
