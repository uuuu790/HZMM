import { app, BrowserWindow, shell, ipcMain, Tray, Menu, nativeImage, screen, dialog, type IpcMainInvokeEvent } from 'electron'
import { join } from 'path'
import windowStateKeeper from 'electron-window-state'

import { registerModsIpc } from './ipc/mods'
import { registerModsConfigIpc } from './ipc/mods-config'
import { registerModsProfilesIpc } from './ipc/mods-profiles'
import { registerModsReadmeIpc } from './ipc/mods-readme'
import { registerSavesIpc } from './ipc/saves'
import { registerUe4ssIpc } from './ipc/ue4ss'
import { registerGameIpc, startGameRunningPolling } from './ipc/game'
import { registerSettingsIpc } from './ipc/settings'
import { registerLocaleIpc, currentLocale, onLocaleChange } from './ipc/locale'
import { registerAppUpdateIpc, resolvePortableExePath, noteUpdateFailedLaunch, cleanupUpdaterLeftovers } from './ipc/app-update'
import { registerConflictsIpc } from './ipc/conflicts'
import { registerNexusIpc } from './ipc/nexus'
import { registerSteamWorkshopIpc } from './ipc/steam-workshop-ipc'
import { registerNxmIpc, initNxmHandler, handleNxmUrl, findNxmUrlInArgv, ensureNxmRegistration } from './ipc/nxm'
import { registerReportIpc, offerStartupFailureReport } from './ipc/report'
import { cleanupStaleDownloadTemp } from './ipc/mods-download'
import { cleanupStaleRollback } from './ipc/mods-install'
import logger from './services/logger'
import configStore from './services/config-store'
import { mainText } from './services/main-text'
import { sweepStalePortableUnpacks } from './services/portable-cleanup'
import { prefetchLatestRelease } from './services/github-release'

const is = { dev: !app.isPackaged }

// Single source of truth for the app icon path (dev vs packaged resource layout)
const ICON_PATH = is.dev
  ? join(__dirname, '../../resources/icon.ico')
  : join(process.resourcesPath, 'icon.ico')

let mainWindow: BrowserWindow | undefined
let tray: Tray | null = null
let ipcRegistered = false
let isQuitting = false
// Set once startup threw: the error / report dialogs are up and the app quits
// after them, so a second launch meanwhile must not try to build a window.
let startupFailed = false

// The exe Windows should start for HZMM (login item, taskbar pin). In the
// portable build process.execPath is the copy unpacked into %TEMP%, which the
// launcher deletes as soon as the app exits; the launcher the user
// double-clicked is PORTABLE_EXECUTABLE_FILE.
const launchExePath = (): string => resolvePortableExePath(process.env, process.execPath)

function setAutoStart(enabled: boolean): void {
  app.setLoginItemSettings({ openAtLogin: enabled, path: launchExePath() })
}

function registerAllIpc(mainWindow: BrowserWindow): void {
  if (ipcRegistered) return
  ipcRegistered = true

  registerModsIpc(mainWindow)
  registerModsConfigIpc()
  registerModsProfilesIpc()
  registerModsReadmeIpc()
  registerSavesIpc(mainWindow)
  registerUe4ssIpc(mainWindow)
  registerGameIpc()
  registerSettingsIpc()
  registerLocaleIpc()
  registerAppUpdateIpc(mainWindow)
  registerConflictsIpc()
  registerNexusIpc(mainWindow)
  registerSteamWorkshopIpc()
  registerNxmIpc()
  registerReportIpc(mainWindow)

  // Logger IPC
  ipcMain.handle('logger:get-path', () => logger.getPath())
  ipcMain.handle('logger:read-recent', () => logger.readRecent())

  // Title bar overlay theme
  ipcMain.handle('app:set-titlebar-theme', (_: IpcMainInvokeEvent, isDark: unknown) => {
    const dark = isDark === true
    if (mainWindow && !mainWindow.isDestroyed()) {
      mainWindow.setTitleBarOverlay({
        color: dark ? '#02061700' : '#f8fafc00',
        symbolColor: dark ? '#94a3b8' : '#6b7280',
      })
    }
  })

  // Tray IPC
  ipcMain.handle('app:quit', () => {
    isQuitting = true
    app.quit()
  })

  // Auto-start setting
  ipcMain.handle('app:get-auto-start', () => {
    return app.getLoginItemSettings({ path: launchExePath() }).openAtLogin
  })

  ipcMain.handle('app:set-auto-start', (_: IpcMainInvokeEvent, enabled: unknown) => {
    // Coerce to a real boolean — the renderer is the trust boundary, and the
    // sibling app:set-titlebar-theme handler applies the same `=== true` guard.
    const on = enabled === true
    setAutoStart(on)
    // Remember the choice so launch can re-point the entry if the exe moves.
    configStore.set('autoStart', on)
  })

  // Grow the window just enough to fit the zoomed content, clamped to the
  // screen work area. Grow-only: the renderer calls this after a zoom change
  // when its content area overflows horizontally; we never shrink the window
  // (the user can do that manually). Skipped while maximized/fullscreen.
  ipcMain.handle('ui:fit-window', (_e: IpcMainInvokeEvent, neededContentWidth: unknown) => {
    if (!mainWindow || mainWindow.isDestroyed()) return
    if (typeof neededContentWidth !== 'number' || !Number.isFinite(neededContentWidth)) return
    if (mainWindow.isMaximized() || mainWindow.isFullScreen()) return
    const { workArea } = screen.getDisplayMatching(mainWindow.getBounds())
    const [curW, curH] = mainWindow.getContentSize()
    const target = Math.min(Math.max(curW, Math.ceil(neededContentWidth)), workArea.width)
    if (target <= curW + 1) return
    mainWindow.setContentSize(target, curH)
    // If widening pushed the window past the right edge, nudge it back in.
    const b = mainWindow.getBounds()
    if (b.x + b.width > workArea.x + workArea.width) {
      mainWindow.setPosition(Math.max(workArea.x, workArea.x + workArea.width - b.width), b.y)
    }
  })

}

function createWindow(): void {
  const mainWindowState = windowStateKeeper({
    defaultWidth: 1280,
    defaultHeight: 800
  })

  // The splash follows the saved mode from the first frame: the window
  // background matches it, and the preload gets the mode as an argument.
  const darkMode = configStore.get('darkMode', false) === true
  mainWindow = new BrowserWindow({
    x: mainWindowState.x,
    y: mainWindowState.y,
    width: mainWindowState.width,
    height: mainWindowState.height,
    minWidth: 900,
    minHeight: 600,
    // show: true from the start so the HTML splash (rendered by index.html)
    // is visible the moment the window opens. Old behavior used
    // `show:false` + `ready-to-show`, but on Windows that event sometimes
    // fires *after* React has mounted and the 3s-minimum init finishes —
    // in which case App.jsx calls splash.remove() before the window is
    // ever shown, and the user sees zero splash. Pairing `show: true`
    // with a matching backgroundColor avoids the white flash that
    // originally motivated `show: false`.
    show: true,
    backgroundColor: darkMode ? '#020617' : '#f8fafc',
    icon: ICON_PATH,
    frame: false,
    titleBarStyle: 'hidden',
    titleBarOverlay: {
      color: '#00000000',
      symbolColor: '#6b7280',
      height: 36
    },
    webPreferences: {
      preload: join(__dirname, '../preload/index.js'),
      // The splash's mode, and the version it plays in full once (preload).
      additionalArguments: [`--hzmm-dark=${darkMode ? 1 : 0}`, `--hzmm-version=${app.getVersion()}`],
      // sandbox: true is Electron's secure default — it runs the renderer in an
      // OS-level sandbox so a renderer-side exploit (e.g. a Chromium bug) can't
      // directly touch the filesystem/OS. The preload only uses sandbox-safe
      // electron APIs (contextBridge / ipcRenderer / webUtils / webFrame), so it
      // keeps working; all privileged work already goes through IPC to main.
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      navigateOnDragDrop: false
    }
  })

  mainWindowState.manage(mainWindow)

  // Force the window / taskbar / jump list to use the HZMM icon instead of electron's default
  const windowIconPath = ICON_PATH
  console.log('[icon] using:', windowIconPath)
  try {
    const img = nativeImage.createFromPath(windowIconPath)
    if (!img.isEmpty()) {
      mainWindow.setIcon(img)
    } else {
      console.warn('[icon] nativeImage is empty, path may be wrong')
    }
    // A taskbar pin relaunches with these. Portable build: point them at the
    // launcher (whose own icon is the app icon) — the %TEMP% copy and its
    // icon.ico are gone once the app exits, leaving a blank, dead pin.
    const portableExe = process.env.PORTABLE_EXECUTABLE_FILE
    mainWindow.setAppDetails(portableExe
      ? {
          appId: 'com.hzmm.mod-manager',
          appIconPath: portableExe,
          appIconIndex: 0,
          relaunchCommand: `"${portableExe}"`,
          relaunchDisplayName: 'HZMM Manager'
        }
      : {
          appId: 'com.hzmm.mod-manager',
          appIconPath: windowIconPath,
          relaunchDisplayName: 'HZMM Manager'
        })
  } catch (err) {
    console.warn('[icon] set failed:', (err as Error).message)
  }

  // No ready-to-show / 5s fallback anymore — window shows immediately with
  // a matching splash-colored background, so the HTML splash is guaranteed
  // visible before React ever mounts.

  // 捕獲渲染器錯誤 — persist to the file logger so they survive in packaged
  // builds (no attached console) and surface in the in-app log viewer.
  mainWindow.webContents.on('render-process-gone', (_, details) => {
    logger.error(`Renderer crashed: ${details.reason} (exitCode ${details.exitCode})`)
  })

  mainWindow.webContents.on('did-fail-load', (_, errorCode, errorDescription) => {
    logger.error(`Failed to load renderer: ${errorCode} ${errorDescription}`)
  })

  // Apply the saved UI zoom once the renderer has loaded (avoids a flash).
  mainWindow.webContents.on('did-finish-load', () => {
    const z = Number(configStore.get('uiZoom', 1))
    // mainWindow is assigned above and never reset to undefined.
    if (Number.isFinite(z) && z > 0) mainWindow!.webContents.setZoomFactor(z)
  })

  mainWindow.webContents.setWindowOpenHandler((details) => {
    // Only hand http(s) URLs to the OS shell. Mirrors the shell:open-external
    // IPC guard (settings.ts) — without this, a window.open / target=_blank of
    // file:// , SMB \\host\share , ms-msdt:, etc. would be launched by the shell
    // (a known Electron XSS→code-execution pivot if the renderer is ever
    // compromised). Deny the popup regardless.
    try {
      const u = new URL(details.url)
      if (u.protocol === 'https:' || u.protocol === 'http:') {
        // openExternal is async — a shell failure must not surface as an
        // unhandled rejection in the main process.
        shell.openExternal(details.url).catch(() => {})
      }
    } catch { /* invalid URL — deny silently */ }
    return { action: 'deny' }
  })

  // 關閉按鈕 → 根據設定決定最小化到系統匣或直接退出
  mainWindow.on('close', (e) => {
    if (!isQuitting) {
      const minimizeToTray = configStore.get('minimizeToTray', true)
      if (minimizeToTray) {
        e.preventDefault()
        mainWindow!.hide() // assigned above, never reset
      } else {
        isQuitting = true
      }
    }
  })

  // 防止拖放導航
  mainWindow.webContents.on('will-navigate', (e) => { e.preventDefault() })

  // Register all IPC handlers (guarded against duplicate registration)
  registerAllIpc(mainWindow)

  // nxm toast events are window-scoped — re-bind on every createWindow so a
  // window rebuilt from the tray keeps receiving them.
  initNxmHandler(mainWindow)

  // Game-running polling is window-scoped — (re)start it on every createWindow
  // so a window rebuilt from the tray keeps receiving updates (registerAllIpc is
  // one-time-guarded and won't re-bind it).
  startGameRunningPolling(mainWindow)

  logger.info(`HZMM Manager started — version ${app.getVersion()}`)

  // Load the renderer
  if (is.dev && process.env['ELECTRON_RENDERER_URL']) {
    mainWindow.loadURL(process.env['ELECTRON_RENDERER_URL'])
  } else {
    mainWindow.loadFile(join(__dirname, '../renderer/index.html'))
  }
}

function buildTrayMenu(): Menu {
  const text = mainText(currentLocale())
  return Menu.buildFromTemplate([
    {
      label: text.trayShow,
      click: () => {
        if (mainWindow && !mainWindow.isDestroyed()) {
          mainWindow.show()
          mainWindow.focus()
        } else {
          createWindow()
        }
      }
    },
    { type: 'separator' },
    {
      label: text.trayQuit,
      click: () => {
        isQuitting = true
        app.quit()
      }
    }
  ])
}

function createTray(): void {
  tray = new Tray(nativeImage.createFromPath(ICON_PATH))
  tray.setToolTip('HZMM Manager')
  tray.setContextMenu(buildTrayMenu())
  onLocaleChange(() => tray?.setContextMenu(buildTrayMenu()))

  // 點擊匣圖標 → 顯示視窗（若已銷毀則重新建立）
  tray.on('click', () => {
    if (mainWindow && !mainWindow.isDestroyed()) {
      mainWindow.show()
      mainWindow.focus()
    } else {
      createWindow()
    }
  })
}

// Prevent multiple HZMM instances from racing on the mod cache and config.
// If we're the second instance, surface the existing window and quit.
const gotSingleInstanceLock = app.requestSingleInstanceLock()
if (!gotSingleInstanceLock) {
  app.quit()
} else {
  app.on('second-instance', (_event, commandLine) => {
    if (startupFailed) return
    if (mainWindow && !mainWindow.isDestroyed()) {
      if (mainWindow.isMinimized()) mainWindow.restore()
      if (!mainWindow.isVisible()) mainWindow.show()
      mainWindow.focus()
    } else {
      createWindow()
    }
    // A protocol click while we're running relaunches the exe; the OS single-
    // instance path delivers the nxm link in the second instance's argv.
    const nxmUrl = findNxmUrlInArgv(commandLine)
    if (nxmUrl) handleNxmUrl(nxmUrl)
  })

  app.whenReady().then(() => {
    // Ensure Windows taskbar / jump list uses the correct app identity and icon
    // (only matters in dev — packaged builds are handled by electron-builder)
    app.setAppUserModelId('com.hzmm.mod-manager')
    app.setName('HZMM Manager')

    // updater.bat started this version again, or left its failure record,
    // because it couldn't replace the exe: log it, and keep the message for
    // the renderer to show. Then clear what earlier update attempts left
    // behind. Neither may keep the app from starting.
    try {
      noteUpdateFailedLaunch(process.argv, configStore.getConfigDir())
    } catch (err) {
      logger.warn(`Checking for a failed update failed: ${(err as Error).message}`)
    }
    try {
      cleanupUpdaterLeftovers(configStore.getConfigDir(), launchExePath())
    } catch (err) {
      logger.warn(`Clearing updater leftovers failed: ${(err as Error).message}`)
    }

    // Re-point the login item at the current exe (it may have moved since the
    // user turned it on). Builds before the stored choice: an entry matching
    // the current exe still counts as on.
    const autoStart = configStore.get('autoStart', null)
    if (autoStart === true || (autoStart === null && app.getLoginItemSettings({ path: launchExePath() }).openAtLogin)) {
      setAutoStart(true)
    }

    // Same treatment for the opt-in nxm:// registration (portable exe moves)
    ensureNxmRegistration()

    // Sweep orphaned temp/rollback dirs left by a prior crash or hard-kill so
    // partial downloads and abandoned rollback backups don't accumulate.
    cleanupStaleDownloadTemp()
    cleanupStaleRollback()

    // The UE4SS card compares with GitHub's latest release once the window is
    // up (start-up itself waits on the disk alone, ue4ss:local-status): ask
    // now, so the answer is usually in by then.
    prefetchLatestRelease()

    createTray()
    createWindow()

    // Portable build: clear unpack folders a killed launcher left in %TEMP%.
    // Off the startup path — it can be hundreds of MB to delete.
    if (process.env.PORTABLE_EXECUTABLE_FILE) {
      setTimeout(() => { sweepStalePortableUnpacks().catch(() => {}) }, 30_000)
    }

    // Cold start FROM a protocol click: the link is in our own argv. Defer
    // until the renderer loaded so the started/done toasts aren't dropped.
    const coldNxmUrl = findNxmUrlInArgv(process.argv)
    if (coldNxmUrl && mainWindow) {
      mainWindow.webContents.once('did-finish-load', () => handleNxmUrl(coldNxmUrl))
    }
  }).catch(reportStartupFailure)
}

// A throw during startup is otherwise an unhandled rejection: no window, no
// message, the app just doesn't open — while the process lingers and every
// later launch is handed to it. Say what failed and where the log is, offer
// to send a problem report about it, then quit.
async function reportStartupFailure(err: unknown): Promise<void> {
  startupFailed = true
  const detail = err instanceof Error ? (err.stack || err.message) : String(err)
  logger.error(`Startup failed: ${detail}`)
  let logPath = ''
  try { logPath = logger.getPath() } catch { /* log dir unwritable — no path to show */ }
  try {
    await offerStartupFailureReport(detail, logPath)
  } catch (reportErr) {
    // The report flow itself broke: still say what failed before quitting.
    logger.error(`Startup report failed: ${(reportErr as Error).message}`)
    let lead = mainText('en').startupFailed
    try { lead = mainText(currentLocale()).startupFailed } catch { /* config unreadable — English */ }
    dialog.showErrorBox('HZMM Manager', [lead, detail, logPath].filter(Boolean).join('\n\n'))
  } finally {
    isQuitting = true
    app.exit(1)
  }
}

app.on('before-quit', () => {
  isQuitting = true
})

app.on('window-all-closed', () => {
  // minimizeToTray 開啟時保留 tray，否則完全退出
  const minimizeToTray = configStore.get('minimizeToTray', true)
  if (!minimizeToTray) {
    app.quit()
  }
})
