<p align="center">
  <img src="resources/icon.png" width="120" alt="HZMM Logo">
</p>

<h1 align="center">HZMM Manager</h1>

<p align="center">
  <strong>The all-in-one mod manager for HumanitZ.</strong><br>
  Install, configure, and organize your mods — without ever touching a game folder.
</p>

<p align="center">
  <a href="https://github.com/uuuu790/HZMM/releases/latest">
    <img src="https://img.shields.io/github/v/release/uuuu790/HZMM?style=flat-square&color=4ade80" alt="Latest Release">
  </a>
  <a href="https://github.com/uuuu790/HZMM/releases">
    <img src="https://img.shields.io/github/downloads/uuuu790/HZMM/total?style=flat-square&color=38bdf8" alt="Total Downloads">
  </a>
  <img src="https://img.shields.io/badge/platform-Windows-blue?style=flat-square" alt="Platform">
  <img src="https://img.shields.io/badge/rust-Dioxus%200.7-B7410E?style=flat-square&logo=rust" alt="Rust">
  <img src="https://img.shields.io/badge/license-All%20rights%20reserved-lightgrey?style=flat-square" alt="License">
</p>

<p align="center">
  <strong>English</strong> · <a href="README.zh-TW.md">繁體中文</a>
</p>

<p align="center">
  <img src="docs/screenshots/demo.gif" width="90%" alt="HZMM in action">
</p>

---

## Contents

- [Why HZMM?](#why-hzmm)
- [Features](#features)
- [Screenshots](#screenshots)
- [Getting Started](#getting-started)
- [FAQ](#faq)
- [Tech Stack](#tech-stack)
- [Project Structure](#project-structure)
- [Development](#development)
- [License](#license)

## Why HZMM?

Modding HumanitZ usually means juggling `.pak` files by hand, hunting for the right install folder, editing config files in a text editor, and crossing your fingers that two mods don't clash. **HZMM does all of that for you.**

- **Drop a file, done.** No manual folder digging — HZMM detects the mod type and installs it in the right place.
- **Edit configs visually.** Toggles, sliders, and color pickers instead of raw text files.
- **Browse Nexus without leaving the app.** Find and install HumanitZ mods in one window.
- **Catch conflicts before they break your game.** HZMM scans for resource clashes and warns you up front.

A single, polished desktop app — no command line, no guesswork.

## Features

### 🧩 Mod Management
- **One-click install** — Drag & drop `.zip`, `.rar`, `.7z`, or `.pak` files to install mods instantly
- **PAK & UE4SS support** — Manage both resource mods (PAK) and script mods (UE4SS Lua/C++)
- **Inline rename** — Click any mod name to give it a custom display name
- **Conflict detection** — Scans PAK file indexes to detect resource-level conflicts between mods
- **Profile system** — Save, switch, and **share** mod configurations; importing a profile auto-downloads any Nexus mods you're missing

### ⚙️ Config Editor
- **Visual schema editor** — Auto-detected toggles, sliders, color pickers, keybinds, multi-select, string lists, and unified dropdowns ([schema spec](docs/CONFIG_SCHEMA.md))
- **Cross-key search** — Filter large schemas instantly across sections and descriptions
- **Reset to defaults** — Revert a single key (hover ↺) or the whole config in one click
- **Section-aware collapse** — Large schemas fold by section to stay navigable
- **Multi-language descriptions** — Config copy follows the app language
- **Description tokens** — `{value}` interpolation in descriptions for live previews

### 🌐 Nexus Mods Integration
- **In-app browser** — Browse, search, and sort (Trending / Added / Updated / Downloaded) without leaving the app
- **No-key browsing** — An API key is only required to install; browsing works anonymously
- **Multi-file picker** — Pick the exact file variant when a mod ships multiple downloads
- **Installed badge** — Cards and the detail modal show which Nexus mods you already have
- **Recognizes mods you installed by hand** — Finds most of them on Nexus by the name and size of their main file, and tells you about their updates
- **Installed-only filter** — Narrow the Nexus list to the mods you've installed or linked
- **Open on Nexus** — Linked mods in the Library open their Nexus page in one click
- **Per-file install state** — Tracks the specific file you installed, not just the mod
- **Persistent tracking** — Survives reinstall and rename

### 🎮 Engine & Game
- **One-click launch** — Start HumanitZ straight from the dashboard via Steam; if mod conflicts are detected, HZMM asks before launching
- **UE4SS engine management** — Auto-deploy and update the UE4SS scripting framework
- **Game detection** — Auto-detects the HumanitZ install path via the Steam registry
- **Game running alert** — Warns you before modifying files while the game is running

### 💾 Backup & Update
- **World save backup** — Back up world saves and restore them anytime; every world is also backed up automatically before a profile is applied (the newest 5 are kept)
- **Auto-update** — Checks GitHub for new releases, then downloads and replaces in place
- **Startup update pill** — Non-intrusive update notice on launch; opt-in "skip install preview" for fast updates

### ✨ User Experience
- **Splash screen** — Animated startup screen with logo and loading indicator
- **Multi-language** — 繁體中文, English, 日本語, 한국어, Русский, Deutsch, Français
- **6 theme presets** — Ember, Crimson, Toxic, Frost, Violet, Gold — each with Dark / Light mode
- **UI scaling** — Zoom the entire interface and text (Ctrl +/−/0), remembered across sessions
- **Logging** — All operations logged to `%APPDATA%/hzmm-manager/hzmm.log`
- **Report a problem** — Send your system info and the recent HZMM log to the author from Settings, from an install or update error, or from the error box when HZMM can't start. You see everything before it's sent and can untick any part; your Windows user name is masked out

## Screenshots

<table>
  <tr>
    <td align="center" width="50%"><strong>Dashboard</strong><br><img src="docs/screenshots/dashboard.png" width="100%"></td>
    <td align="center" width="50%"><strong>Library</strong><br><img src="docs/screenshots/library.png" width="100%"></td>
  </tr>
  <tr>
    <td align="center" width="50%"><strong>Profiles</strong><br><img src="docs/screenshots/profiles.png" width="100%"></td>
    <td align="center" width="50%"><strong>Settings</strong><br><img src="docs/screenshots/settings.png" width="100%"></td>
  </tr>
</table>

## Getting Started

### Requirements

- **Windows 10 / 11**
- **HumanitZ** installed via Steam (HZMM auto-detects the install path)
- The [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) — part of Windows 11, and on most Windows 10 PCs already; where it is missing, HZMM says so and opens Microsoft's download page
- UE4SS is **deployed automatically** by HZMM; you don't need to install it yourself
- A free [Nexus Mods](https://www.nexusmods.com/) API key is optional — only needed to install mods through the in-app Nexus browser or the site's **Mod Manager Download** button

### Download

1. Grab the latest portable `.exe` from [**Releases**](https://github.com/uuuu790/HZMM/releases/latest).
2. Run it — no installation required.
3. On first launch, HZMM detects your HumanitZ folder. If it can't, set the path manually in **Settings**.
4. Drag a mod onto the window, or open the **Nexus** tab to browse.

## FAQ

<details>
<summary><strong>Windows SmartScreen / my antivirus flags the .exe — is it safe?</strong></summary>

The portable build isn't code-signed, so Windows may show an "unknown publisher" warning. This is expected for an unsigned indie app — choose **More info → Run anyway**. The full source is in this repo if you'd rather build it yourself.
</details>

<details>
<summary><strong>HZMM can't find my game.</strong></summary>

HZMM looks up the install path through the Steam registry. If detection fails (e.g. a non-standard Steam library), open **Settings** and point it at your HumanitZ folder manually.
</details>

<details>
<summary><strong>Do I need to pay to use the Nexus browser?</strong></summary>

No. Browsing, searching, and sorting work anonymously and for free. Installing a mod *through the app* requires a Nexus API key — and Nexus restricts API-based downloads to Premium accounts. You can always download from the Nexus site in your browser and drag the file into HZMM instead. Or let a free account do it in one click: add your API key in Settings, turn on **One-click install from Nexus**, and **Mod Manager Download** on the Nexus site installs and updates mods in HZMM.
</details>

<details>
<summary><strong>I clicked "Launch Game" and got a conflict warning.</strong></summary>

When HZMM detects mod conflicts it asks before launching, so you don't boot into a broken save by accident. Check them in Conflict Scan (the pak that loads later wins; use Make it win to change that), then launch anyway.
</details>

<details>
<summary><strong>Which mod formats are supported?</strong></summary>

`.zip`, `.rar`, `.7z`, and raw `.pak` files — covering both resource mods (PAK) and script mods (UE4SS Lua/C++).
</details>

## Tech Stack

| Layer | Technology |
|-------|------------|
| Language | [Rust](https://www.rust-lang.org/) |
| UI | [Dioxus](https://dioxuslabs.com/) 0.7 on [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) + [Tailwind CSS](https://tailwindcss.com/) 4 |
| Archives | [zip](https://github.com/zip-rs/zip2), [UnRAR](https://github.com/muja/unrar.rs), [7-Zip](https://www.7-zip.org/) |
| Network | [reqwest](https://github.com/seanmonstar/reqwest) + [rustls](https://github.com/rustls/rustls) |
| Sanitizer | [Ammonia](https://github.com/rust-ammonia/ammonia) (Nexus description rendering) |
| Icons | [Lucide](https://lucide.dev/) |

## Project Structure

```
crates/
├── hzmm-core/              # Everything below the UI, without a window
│   └── src/
│       ├── mods*.rs, mod_versions.rs   # Scanning, installing, settings, profiles, updates, kept versions
│       ├── archive.rs, rar.rs, seven_zip.rs  # Archives and what kind of mod is in them
│       ├── pak.rs, conflicts.rs        # PAK index reader and conflict scan
│       ├── nexus*.rs, nxm.rs           # Nexus Mods API, cache, installed-file tracking, nxm links
│       ├── ue4ss.rs                    # UE4SS deploy and update
│       ├── game.rs, steam.rs, process.rs   # Game detection, launch, running check
│       ├── saves.rs                    # World save backup and restore
│       ├── app_update.rs, app_updater.rs   # HZMM's own updates
│       ├── report*.rs                  # Problem report
│       ├── lua_syntax.rs               # Checks a Lua settings file before it is saved
│       ├── path_safety.rs, fsx.rs, net.rs, config_store.rs, logger.rs  # Files, network, settings and log
│       └── ui_logic/                   # UI logic that needs no window
└── hzmm-app/               # The window
    ├── src/
    │   ├── main.rs, app.rs, bridge.rs  # Start-up, root component, calls into the core
    │   ├── shell.rs, tray.rs, webview.rs, single_instance.rs  # Window, tray icon, WebView2
    │   ├── components/     # layout, common/, tabs/, modals/
    │   └── hooks/          # State and actions the pages share
    ├── assets/             # Generated CSS, page script, splash screen
    ├── styles/             # Sources of the CSS
    └── i18n/               # UI texts (de, en, fr, ja, ko, ru, zh-TW)

resources/                  # Icons, 7-Zip
rust/                       # Generators for CSS, icons and notices
src/, tests/, e2e/          # The Electron version (1.x) this one was ported from
```

## Development

### Prerequisites

- [Rust](https://rustup.rs/) — `rust-toolchain.toml` picks the toolchain
- Visual Studio Build Tools with **Desktop development with C++**
- [Node.js](https://nodejs.org/) only to regenerate the CSS, the icons or the notices

### Run

```bash
git clone https://github.com/uuuu790/HZMM.git
cd HZMM
cargo run -p hzmm-app
```

### Build the portable exe

```bash
cargo build --release -p hzmm-app
```

Output: `target/release/hzmm-manager.exe`, released as `HZMM Manager.exe`. It needs no Visual C++ redistributable.

### Testing

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
```

The tests sit beside the code and run on made-up game folders in the temp folder, never on the installed game. Any code that builds a filesystem path from outside input (an archive, a profile, the page) **must** go through `path_safety.rs` and ship with a traversal test.

### Generated files

| After changing | Run |
|----------------|-----|
| Class names in the UI, `crates/hzmm-app/styles/` | `node rust/gen-css.mjs <node_modules with tailwindcss 4>` |
| The icons used | `node rust/gen-icons.mjs <node_modules with lucide-react>` |
| `Cargo.lock` | `node rust/gen-notices.mjs` |

UI texts live in `crates/hzmm-app/i18n/`; the build fails when a language misses a key.

## License

All rights reserved. The source is published for reference and transparency; it is not licensed for redistribution.

The third-party software inside HZMM keeps its own licenses: see [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt), which HZMM also writes to `%LOCALAPPDATA%/HZMM Manager`.
