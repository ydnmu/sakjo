# Sakjo 0.7.0-beta.2

- Dark is now the default. Choose Liquid Glass under Settings > Theme. Sakjo remembers the last transparency level when switching between themes.
- Search and filter controls have thinner borders and clearer focus states. Press Ctrl+F to search.

The executable remains unsigned. The installation and recovery limitations below still apply.

# Sakjo 0.7.0-beta.1

First public beta for Windows x64. Search installed applications, run registered uninstallers, review leftover files and registry entries, and restore quarantined items from History.

## Before you use it

- The executable is unsigned. Verify its SHA-256 against SHA256SUMS.txt. Start Sakjo without elevation.
- Back up important data before removal. Vendor changes are outside Sakjo's undo history. Quarantine retains files until you free the space.
- Standard-user scans can miss protected SYSTEM tasks. Exact task security restoration and InstallShield removal remain unverified. Shared resources and overlapping folders can affect size estimates.
- The portable build has been smoke-tested on Windows 11. A pristine Windows installation without the Visual C++ runtime remains unverified.
