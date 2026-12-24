<img src="assets/sakjo.svg" width="76" alt="Sakjo logo">

# Sakjo

Sakjo is a lightweight Windows uninstaller built in Rust. It runs as a portable executable and lets you review what remains after an uninstall.

[Download the Windows x64 beta](https://github.com/ydnmu/sakjo/releases/download/v0.7.0-beta.1/Sakjo-0.7.0-beta.1-windows-x64.zip) · [Release notes and checksums](https://github.com/ydnmu/sakjo/releases/tag/v0.7.0-beta.1)

![Sakjo showing the application list and actions menu](docs/sakjo.png)

## Features

- Search and filter applications, compare disk usage and export an inventory.
- Run registered uninstallers individually or in batches.
- Review files, registry entries and integrations associated with a broken installation.
- Restore quarantined items from History.

Extract the ZIP and start **Sakjo.exe** as a regular user. The beta is unsigned. Back up important files before removal. Sakjo cannot undo changes made by a vendor's uninstaller.

## Build

Use stable Rust for x86_64-pc-windows-msvc, Visual Studio C++ Build Tools and the Windows SDK. From the repository root, run

~~~powershell
cargo build --locked --release --bin sakjo
~~~

The executable is in `target/release`. See the [usage and recovery guide](docs/usage.md) for keyboard shortcuts, known limitations and tests.

## License

[MIT](LICENSE) · [Third-party notices](THIRD-PARTY-NOTICES.md) · [Security reporting](SECURITY.md)
