# MacFiles

A native macOS **Liquid Glass** file explorer & automated **SharePoint / OneDrive airtight transfer bridge** written in **Rust** — built as part of the **MacSuites** family alongside **MacMouse**, **MacKeys**, **MacTunes**, **MacSweep**, and **MacBar**.

Inspired by and completely reworked from [`skyjuice/kotak`](https://github.com/skyjuice/kotak), **MacFiles** replaces Electron with a lightweight native Rust + `NSVisualEffectView` Liquid Glass app, fixes Kotak's watcher/OneDrive edge cases, and introduces end-to-end automation for **Mac → SharePoint/OneDrive → Windows PC (airtight, no app installed) → Target Server** transfers.

---

## How the Airtight Bridge Works

```
Mac (MacFiles)                         SharePoint / OneDrive                Windows PC (No App Needed)           Target Server
──────────────                         ─────────────────────                ──────────────────────────           ─────────────
1. Local build/export folder    ───►   <Outbound>/<Target>/<Date>/
   (Auto-Sync Pipeline or              • Sanitized files or .zip bundle
    one-click "Send to Staging")       • SHA256SUMS.txt + MANIFEST.json
                                       • deploy_to_server.ps1 + RUN_DEPLOY.bat
                                                        │
                                                        ▼  (OneDrive sync)
                                                                            2. Double-click RUN_DEPLOY.bat  ───►  3. SCP / Robocopy /
                                                                               • Verifies SHA-256 first              Copy-Item to Server
                                                                               • Copies to target server
                                                                               • Writes DEPLOY_RECEIPT.json
                                                        ▲  (OneDrive sync)
4. MacFiles detects receipt     ◄───   DEPLOY_RECEIPT.json
   → Ledger flips to "Deployed ✓"

Windows PC / Server Export      ───►   <SharePoint Inbound> / ~/Downloads
                                                        │
5. MacFiles Inbox / Auto-Route  ◄───────────────────────┘
   → Routes to <Projects>/<project>/data/ & opens Claude Code / Terminal
```

## Key Features & Fixes Over Kotak

- **Advanced Dual-Pane Liquid Glass Commander (FileZilla+, Native macOS)**:
  - Side-by-side **Left Pane (Local Mac)** and **Right Pane (SharePoint / OneDrive Bridge)** with **multi-tabs per pane**, **drag-and-drop** (including direct drops onto subfolders), and instant `Dual / Single` layout toggle (`⌘\`).
  - **Center Transfer Spine**: One-click `Copy →` (`F5`), `Move →` (`F6`), `Pull ←`, `Swap Panes` (`⌘U`), **Directory Compare & Diff** (`⌘D` with `NEW` / `NEWER` / `OLDER` / `DIFF` pills & 2s OneDrive timestamp tolerance), **Smart Sync Newer →**, and **Verified SharePoint Stage** (`⌘⇧S`).
  - **Collapsible FileZilla-Style Bottom Dock (`⌘J`)**: Tabbed **Transfer Queue & Ledger**, **Inbound Inbox**, **Auto-Sync & Rules**, and **Quick Inspector + SHA-256**.
- **Zero-Agent Windows → Server Handoff**: Define **Server Target Profiles** (`OpenSSH SCP`, `Windows Robocopy`, `PowerShell Copy-Item`, or `Verified Manual Copy`). Whenever MacFiles stages files into SharePoint/OneDrive, it automatically writes:
  - `SHA256SUMS.txt` & `MACFILES_MANIFEST.json`
  - `deploy_to_server.ps1` + double-click `RUN_DEPLOY.bat` (verifies every file's SHA-256 hash on Windows before pushing to the server, then writes `DEPLOY_RECEIPT.json` back into SharePoint!)
- **Two-Way Deploy Receipt Tracking**: OneDrive syncs `DEPLOY_RECEIPT.json` back to your Mac and MacFiles automatically marks the transfer **`Deployed ✓`** in the Ledger with Windows hostname and timestamp.
- **Automated Outbound Auto-Sync Pipelines**: Watch local Mac build/output directories with FSEvents + fingerprint tracking — automatically stages only changed files (raw, latest mirror, or `.zip` bundle) to SharePoint.
- **Automated Inbound Routing Rules**: Match incoming CSV/XLSX/JSON/ZIP files by glob pattern (`sales_*.csv,*.xlsx`) and auto-move/copy them into `<Projects>/<project>/data/` with optional Claude Code launch and macOS notification.
- **Kotak Bugs Fixed**:
  - Catches files that arrived while MacFiles was closed (startup scan + persistent dismissal fingerprints instead of `ignoreInitial: true`).
  - Strictly excludes `outbound_folder` from `inbound_folders` scanning to prevent inbound↔outbound infinite feedback loops.
  - Detects and auto-sanitizes SharePoint/Windows-illegal characters (`" * : < > ? / \ |`, trailing dots/spaces, reserved Windows names `CON`, `PRN`, `AUX`, `NUL`, `COM1-9`).
  - Verified cross-volume / macOS CloudStorage FileProvider moves (SHA-256 verified before removing source) for both files and directories.
  - Supports **Terminal.app**, **iTerm2**, **Warp**, and **Ghostty**.
- **Native Liquid Glass & Frosted Glass UI**: True macOS behind-window `NSVisualEffectView`, System/Light/Dark appearance, glass opacity slider, Dock badge counter, Menu Bar status item, Quick File Preview + SHA-256 inspector (`Space`), and CLI automation hooks.

## Build, Test & Install

```bash
# Run unit & integration tests
cargo test

# Run in development mode
cargo run

# Build & install /Applications/MacFiles.app with Launch at Login
chmod +x scripts/*.sh
./scripts/install.sh
```

## Useful CLI Automation Flags

Trigger MacFiles directly from Makefiles, build scripts, Raycast, or Claude Code hooks:

```bash
macfiles --probe                                   # Inspect detected OneDrive/SharePoint libraries & config
macfiles --scan                                    # Scan inbound folders & Windows deploy receipts
macfiles --sync-all                                # Run all enabled Mac -> SharePoint auto-sync pipelines
macfiles --stage ./dist/app.zip --target ProdApp   # Stage a file/folder directly to a Server Target profile
```
