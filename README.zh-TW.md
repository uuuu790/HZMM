<p align="center">
  <img src="resources/icon.png" width="120" alt="HZMM Logo">
</p>

<h1 align="center">HZMM Manager</h1>

<p align="center">
  <strong>HumanitZ 的一站式模組管理器。</strong><br>
  安裝、設定、整理你的所有 mod —— 全程不用碰遊戲資料夾。
</p>

<p align="center">
  <a href="https://github.com/uuuu790/HZMM/releases/latest">
    <img src="https://img.shields.io/github/v/release/uuuu790/HZMM?style=flat-square&color=4ade80" alt="最新版本">
  </a>
  <a href="https://github.com/uuuu790/HZMM/releases">
    <img src="https://img.shields.io/github/downloads/uuuu790/HZMM/total?style=flat-square&color=38bdf8" alt="總下載數">
  </a>
  <img src="https://img.shields.io/badge/platform-Windows-blue?style=flat-square" alt="平台">
  <img src="https://img.shields.io/badge/rust-Dioxus%200.7-B7410E?style=flat-square&logo=rust" alt="Rust">
  <img src="https://img.shields.io/badge/license-All%20rights%20reserved-lightgrey?style=flat-square" alt="授權">
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>繁體中文</strong>
</p>

<p align="center">
  <img src="docs/screenshots/demo.gif" width="90%" alt="HZMM 操作示範">
</p>

---

## 目錄

- [為什麼用 HZMM？](#為什麼用-hzmm)
- [功能](#功能)
- [畫面截圖](#畫面截圖)
- [開始使用](#開始使用)
- [常見問題](#常見問題)
- [技術棧](#技術棧)
- [專案結構](#專案結構)
- [開發](#開發)
- [授權](#授權)

## 為什麼用 HZMM？

幫 HumanitZ 裝 mod，通常代表你得手動搬 `.pak` 檔、到處找正確的安裝資料夾、用文字編輯器改設定檔，還要祈禱兩個 mod 不會打架。**這些 HZMM 都幫你做好了。**

- **丟檔即裝。** 不用再手動翻資料夾 —— HZMM 自動辨識 mod 類型並裝到正確位置。
- **視覺化改設定。** 用 toggle、slider、調色盤取代直接編輯純文字設定檔。
- **不離開 App 就能逛 Nexus。** 在同一個視窗找 HumanitZ mod 並安裝。
- **遊戲壞掉前先攔住衝突。** HZMM 掃描資源衝突，提前警告你。

一個精緻的桌面 App —— 沒有指令列、不用瞎猜。

## 功能

### 🧩 模組管理
- **一鍵安裝** —— 拖放 `.zip`、`.rar`、`.7z`、`.pak` 檔即可立即安裝 mod
- **PAK 與 UE4SS 支援** —— 同時管理資源型 mod（PAK）與腳本型 mod（UE4SS Lua/C++）
- **行內重新命名** —— 點任一 mod 名稱即可設定自訂顯示名稱
- **衝突偵測** —— 掃描 PAK 檔索引，偵測 mod 之間的資源層級衝突
- **設定檔系統（Profile）** —— 一鍵儲存、切換與**分享**不同的 mod 組合；匯入時自動下載你缺少的 Nexus mod

### ⚙️ 設定編輯器
- **視覺化 schema 編輯器** —— 自動偵測 toggle、slider、調色盤、按鍵綁定、多選、字串清單與下拉選單（[schema 規格](docs/CONFIG_SCHEMA.md)）
- **跨欄位搜尋** —— 在大型 schema 中即時跨區段與描述篩選
- **還原預設值** —— 單一欄位（hover ↺）或整份設定一鍵還原
- **依區段折疊** —— 大型 schema 依區段收合，維持可瀏覽性
- **多語言描述** —— 設定說明文字跟隨 App 語言
- **描述變數** —— 描述中可用 `{value}` 內插做即時預覽

### 🌐 Nexus Mods 整合
- **App 內瀏覽器** —— 不離開 App 即可瀏覽、搜尋、排序（熱門 / 新增 / 更新 / 下載數）
- **免金鑰瀏覽** —— 只有「安裝」才需要 API 金鑰，瀏覽可匿名進行
- **多檔案選擇器** —— 當 mod 提供多個下載檔時，可挑選你要的版本
- **已安裝標記** —— 卡片與詳情視窗會標示你已擁有哪些 Nexus mod
- **認出手動安裝的 mod** —— 用主要檔案的名稱與大小在 Nexus 上比對，大多能認出，並提醒你更新
- **只看已安裝** —— Nexus 清單只列出你已安裝或關聯的 mod
- **在 Nexus 查看** —— 模組庫裡已關聯的 mod 一鍵開啟 Nexus 頁面
- **逐檔安裝狀態** —— 追蹤你安裝的「特定檔案」，不只是整個 mod
- **持久追蹤** —— 重裝與改名後仍保留紀錄

### 🎮 引擎與遊戲
- **一鍵啟動** —— 直接從主畫面透過 Steam 啟動 HumanitZ；若偵測到模組衝突，啟動前會先詢問你
- **UE4SS 引擎管理** —— 自動部署與更新 UE4SS 腳本框架
- **遊戲偵測** —— 透過 Steam 登錄檔自動偵測 HumanitZ 安裝路徑
- **遊戲執行中警告** —— 在遊戲執行時修改檔案前會先警告你

### 💾 備份與更新
- **世界存檔備份** —— 備份世界存檔，隨時還原；套用設定檔前也會自動備份所有世界（保留最新 5 份）
- **自動更新** —— 檢查 GitHub 新版本，下載後原地替換
- **啟動更新提示** —— 啟動時的非侵入式更新通知；可選「略過安裝預覽」以快速更新

### ✨ 使用體驗
- **啟動畫面** —— 帶 logo 與載入指示的動畫啟動畫面
- **多語言** —— 繁體中文、English、日本語、한국어、Русский、Deutsch、Français
- **6 種主題** —— Ember、Crimson、Toxic、Frost、Violet、Gold，每種都支援深色 / 淺色模式
- **介面縮放** —— 一鍵縮放整個介面與字體（Ctrl +/−/0），跨啟動記住
- **日誌** —— 所有操作記錄於 `%APPDATA%/hzmm-manager/hzmm.log`
- **回報問題** —— 從設定頁、安裝或更新失敗的錯誤訊息，或 HZMM 開不起來時的錯誤視窗，把電腦資訊和最近的 HZMM 記錄檔傳給作者。送出前可以看過全部內容、取消不想傳的項目，路徑裡的 Windows 使用者名稱會自動遮掉

## 畫面截圖

<table>
  <tr>
    <td align="center" width="50%"><strong>主畫面</strong><br><img src="docs/screenshots/dashboard.png" width="100%"></td>
    <td align="center" width="50%"><strong>模組庫</strong><br><img src="docs/screenshots/library.png" width="100%"></td>
  </tr>
  <tr>
    <td align="center" width="50%"><strong>設定檔</strong><br><img src="docs/screenshots/profiles.png" width="100%"></td>
    <td align="center" width="50%"><strong>設定</strong><br><img src="docs/screenshots/settings.png" width="100%"></td>
  </tr>
</table>

## 開始使用

### 系統需求

- **Windows 10 / 11**
- 透過 Steam 安裝的 **HumanitZ**（HZMM 會自動偵測安裝路徑）
- [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) —— Windows 11 內建，Windows 10 大多已安裝；缺少時 HZMM 會告訴你，並開啟微軟的下載頁面
- UE4SS 由 HZMM **自動部署**，你不需要自己安裝
- 免費的 [Nexus Mods](https://www.nexusmods.com/) API 金鑰為選用 —— 只有透過 App 內 Nexus 瀏覽器，或 Nexus 網站的 **Mod Manager Download** 按鈕安裝 mod 時才需要

### 下載

1. 到 [**Releases**](https://github.com/uuuu790/HZMM/releases/latest) 下載最新的免安裝 `.exe`。
2. 直接執行 —— 免安裝。
3. 首次啟動時 HZMM 會偵測你的 HumanitZ 資料夾；若偵測不到，可在**設定**中手動指定路徑。
4. 把 mod 拖進視窗，或開啟 **Nexus** 分頁瀏覽。

## 常見問題

<details>
<summary><strong>Windows SmartScreen / 防毒軟體把這個 .exe 標為可疑 —— 安全嗎？</strong></summary>

免安裝版未經數位簽章，所以 Windows 可能跳出「不明發行者」警告。對未簽章的個人開發 App 來說這是正常的 —— 選**其他資訊 → 仍要執行**即可。若你不放心，本 repo 提供完整原始碼，可自行建置。
</details>

<details>
<summary><strong>HZMM 找不到我的遊戲。</strong></summary>

HZMM 透過 Steam 登錄檔查詢安裝路徑。若偵測失敗（例如非標準的 Steam 媒體庫），請開啟**設定**手動指定你的 HumanitZ 資料夾。
</details>

<details>
<summary><strong>用 Nexus 瀏覽器要付費嗎？</strong></summary>

不用。瀏覽、搜尋、排序都可匿名且免費使用。但「透過 App 安裝」mod 需要 Nexus API 金鑰 —— 而 Nexus 將 API 下載限定給 Premium 帳號。你也可以改用瀏覽器從 Nexus 網站下載，再把檔案拖進 HZMM。免費帳號也能一鍵完成：在設定填入 API 金鑰、開啟「Nexus 網站一鍵安裝」，之後在 Nexus 網站按 **Mod Manager Download**，HZMM 就會自動安裝或更新。
</details>

<details>
<summary><strong>我按了「啟動遊戲」卻跳出衝突警告。</strong></summary>

當 HZMM 偵測到 mod 衝突時，啟動前會先詢問你，避免你不小心進到壞掉的存檔。請先在「衝突偵測」中確認（排序較後載入的 pak 勝出，可用「設為優先」調整），再選擇仍要啟動。
</details>

<details>
<summary><strong>支援哪些 mod 格式？</strong></summary>

`.zip`、`.rar`、`.7z` 與原始 `.pak` 檔 —— 涵蓋資源型 mod（PAK）與腳本型 mod（UE4SS Lua/C++）。
</details>

## 技術棧

| 層級 | 技術 |
|-------|------------|
| 語言 | [Rust](https://www.rust-lang.org/) |
| 介面 | [Dioxus](https://dioxuslabs.com/) 0.7（[WebView2](https://developer.microsoft.com/microsoft-edge/webview2/)）+ [Tailwind CSS](https://tailwindcss.com/) 4 |
| 壓縮檔 | [zip](https://github.com/zip-rs/zip2)、[UnRAR](https://github.com/muja/unrar.rs)、[7-Zip](https://www.7-zip.org/) |
| 網路 | [reqwest](https://github.com/seanmonstar/reqwest) + [rustls](https://github.com/rustls/rustls) |
| 淨化 | [Ammonia](https://github.com/rust-ammonia/ammonia)（Nexus 描述渲染） |
| 圖示 | [Lucide](https://lucide.dev/) |

## 專案結構

```
crates/
├── hzmm-core/              # 視窗以外的一切
│   └── src/
│       ├── mods*.rs, mod_versions.rs   # 掃描、安裝、設定、設定檔（Profile）、更新、保留的舊版本
│       ├── archive.rs, rar.rs, seven_zip.rs  # 壓縮檔與其中的 mod 類型
│       ├── pak.rs, conflicts.rs        # PAK 索引讀取與衝突掃描
│       ├── nexus*.rs, nxm.rs           # Nexus Mods API、快取、已安裝檔案追蹤、nxm 連結
│       ├── ue4ss.rs                    # UE4SS 部署與更新
│       ├── game.rs, steam.rs, process.rs   # 遊戲偵測、啟動、執行中檢查
│       ├── saves.rs                    # 世界存檔備份與還原
│       ├── app_update.rs, app_updater.rs   # HZMM 自己的更新
│       ├── report*.rs                  # 問題回報
│       ├── lua_syntax.rs               # 儲存前檢查 Lua 設定檔
│       ├── path_safety.rs, fsx.rs, net.rs, config_store.rs, logger.rs  # 檔案、網路、設定與記錄檔
│       └── ui_logic/                   # 不需要視窗的 UI 邏輯
└── hzmm-app/               # 視窗
    ├── src/
    │   ├── main.rs, app.rs, bridge.rs  # 啟動、根元件、對核心的呼叫
    │   ├── shell.rs, tray.rs, webview.rs, single_instance.rs  # 視窗、系統匣圖示、WebView2
    │   ├── components/     # layout、common/、tabs/、modals/
    │   └── hooks/          # 各頁共用的狀態與動作
    ├── assets/             # 產生的 CSS、頁面腳本、啟動畫面
    ├── styles/             # CSS 的來源
    └── i18n/               # UI 文字（de, en, fr, ja, ko, ru, zh-TW）

resources/                  # 圖示、7-Zip
rust/                       # CSS、圖示、授權聲明的產生器
src/, tests/, e2e/          # 移植前的 Electron 版（1.x）
```

## 開發

### 前置需求

- [Rust](https://rustup.rs/) —— 工具鏈版本由 `rust-toolchain.toml` 決定
- Visual Studio Build Tools，勾選**使用 C++ 的桌面開發**
- [Node.js](https://nodejs.org/) 只有重新產生 CSS、圖示或授權聲明時才需要

### 執行

```bash
git clone https://github.com/uuuu790/HZMM.git
cd HZMM
cargo run -p hzmm-app
```

### 建置免安裝 exe

```bash
cargo build --release -p hzmm-app
```

輸出：`target/release/hzmm-manager.exe`，發佈時命名為 `HZMM Manager.exe`。不需要 Visual C++ 可轉散發套件。

### 測試

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
```

測試和程式碼放在一起，只在暫存資料夾裡的假遊戲資料夾執行，不會碰到已安裝的遊戲。任何用外來輸入（壓縮檔、設定檔、頁面）組出檔案路徑的程式碼，**必須**經過 `path_safety.rs`，並附上一個 traversal 測試。

### 產生的檔案

| 改了什麼 | 執行 |
|----------|------|
| UI 的 class 名稱、`crates/hzmm-app/styles/` | `node rust/gen-css.mjs <含 tailwindcss 4 的 node_modules>` |
| 用到的圖示 | `node rust/gen-icons.mjs <含 lucide-react 的 node_modules>` |
| `Cargo.lock` | `node rust/gen-notices.mjs` |

UI 文字在 `crates/hzmm-app/i18n/`；任何語言少了一個 key，建置就會失敗。

## 授權

保留一切權利（All rights reserved）。原始碼公開僅供參考與透明之用，不授權再散布。

HZMM 內含的第三方軟體各自適用原本的授權：見 [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt)，HZMM 也會把它寫到 `%LOCALAPPDATA%/HZMM Manager`。
