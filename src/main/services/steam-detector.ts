import { execSync, execFileSync } from 'child_process'
import { join, relative, resolve, sep } from 'path'
import fs from 'fs'
import { net } from 'electron'
import configStore from './config-store'
import type { GameVersionInfo } from '../ipc/types'

const HUMANITZ_APP_ID = '1766060' // 遊戲本體 app id：appmanifest / 啟動 / news 同一個
const HUMANITZ_FOLDER_NAME = 'HumanitZ'

// undefined = not probed yet; null = probed, Steam not found.
let cachedSteamPath: string | null | undefined = undefined

function getSteamPath(): string | null {
  if (cachedSteamPath !== undefined) return cachedSteamPath

  // Try reading from registry (64-bit and 32-bit)
  const regPaths = [
    'HKLM\\SOFTWARE\\WOW6432Node\\Valve\\Steam',
    'HKLM\\SOFTWARE\\Valve\\Steam',
    'HKCU\\SOFTWARE\\Valve\\Steam'
  ]
  for (const regPath of regPaths) {
    try {
      const output = execSync(`reg query "${regPath}" /v InstallPath`, {
        encoding: 'utf-8',
        windowsHide: true
      })
      const match = output.match(/InstallPath\s+REG_SZ\s+(.+)/)
      if (match) {
        cachedSteamPath = match[1].trim()
        return cachedSteamPath
      }
    } catch {
      continue
    }
  }

  // Registry miss or reg.exe unavailable — probe common install dirs
  const common = [
    'C:\\Program Files (x86)\\Steam',
    'C:\\Program Files\\Steam',
    'D:\\Steam',
    'D:\\Program Files (x86)\\Steam'
  ]
  for (const p of common) {
    if (fs.existsSync(p)) {
      cachedSteamPath = p
      return cachedSteamPath
    }
  }

  cachedSteamPath = null
  return null
}

function parseLibraryFolders(steamPath: string): string[] {
  const vdfPath = join(steamPath, 'steamapps', 'libraryfolders.vdf')
  if (!fs.existsSync(vdfPath)) return [steamPath]

  const content = fs.readFileSync(vdfPath, 'utf-8')
  const paths = [steamPath]

  // Simple VDF parser - extract "path" values
  const pathMatches = content.matchAll(/"path"\s+"([^"]+)"/g)
  for (const m of pathMatches) {
    const p = m[1].replace(/\\\\/g, '\\')
    if (!paths.includes(p)) paths.push(p)
  }

  return paths
}

function detectGamePath(): string | null {
  const steamPath = getSteamPath()
  if (!steamPath) return null

  const libraryPaths = parseLibraryFolders(steamPath)

  for (const libPath of libraryPaths) {
    const gamePath = join(libPath, 'steamapps', 'common', HUMANITZ_FOLDER_NAME)
    if (fs.existsSync(gamePath)) {
      // Verify it's the right game by checking for exe or Content folder
      const hasExe = fs.readdirSync(gamePath).some(f => f.endsWith('.exe'))
      if (hasExe) return gamePath
    }
  }

  return null
}

// Whether gamePath is the Steam-managed copy (under a Steam library's
// steamapps/common). Only then is launching via steam:// correct — a
// manually-set non-Steam copy must be spawned directly.
function isSteamGame(gamePath: string | null | undefined): boolean {
  const steamPath = getSteamPath()
  if (!steamPath || !gamePath) return false
  const norm = resolve(gamePath).toLowerCase()
  for (const lib of parseLibraryFolders(steamPath)) {
    const common = resolve(join(lib, 'steamapps', 'common')).toLowerCase()
    if (norm === common || norm.startsWith(common + sep)) return true
  }
  return false
}

// Whether a folder is a HumanitZ install: it holds the game's content folder,
// <folder>/HumanitZ/Content. An exe in the folder says nothing — a downloads
// folder has one too, and taken for the game it had mods "installed" into it
// and its exe started by Launch.
function isGameFolder(gamePath: string): boolean {
  try {
    return fs.statSync(join(gamePath, 'HumanitZ', 'Content')).isDirectory()
  } catch {
    return false
  }
}

function getPaksPath(gamePath: string): string | null {
  // HumanitZ UE 結構：<Game>/<GameName>/Content/Paks/
  // 安裝用：優先回傳 ~mods，其次 Paks 根目錄
  const candidates = [
    join(gamePath, 'HumanitZ', 'Content', 'Paks', '~mods'),
    join(gamePath, 'HumanitZ', 'Content', 'Paks'),
    join(gamePath, 'Content', 'Paks', '~mods'),
    join(gamePath, 'Content', 'Paks')
  ]

  for (const p of candidates) {
    if (fs.existsSync(p)) return p
  }

  // Fallback: 在正確的 UE 結構下建立 Paks 目錄 — in a game folder only. A
  // folder that isn't one (the game was moved or removed, or a wrong folder
  // was set by an earlier version) gets no HumanitZ tree made in it: an
  // install there would report success and reach no game.
  if (isGameFolder(gamePath)) {
    const defaultPaks = join(gamePath, 'HumanitZ', 'Content', 'Paks')
    fs.mkdirSync(defaultPaks, { recursive: true })
    return defaultPaks
  }

  return null
}

// The engine mounts every .pak anywhere under Content/Paks (UE4's pak search
// walks subfolders), so a mod in Paks/mods/, Paks/LogicMods/ or a wrapper
// folder inside ~mods is live in game. Scanning only ~mods and the Paks root
// hid those mods from the Library — and from toggle, remove, conflicts and
// vanilla launch, which all work through this list. The walk is bounded so an
// unpacked asset tree dropped under Paks can't stall a scan.
const PAKS_SUBDIR_MAX_DEPTH = 4
const PAKS_SUBDIR_MAX_DIRS = 256

function listSubdirs(root: string): string[] {
  const out: string[] = []
  const walk = (dir: string, depth: number): void => {
    if (depth > PAKS_SUBDIR_MAX_DEPTH) return
    let entries: fs.Dirent[]
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true })
    } catch {
      return // unreadable folder — skip it, keep the rest of the scan
    }
    // Dirent.isDirectory() is false for symlinks/junctions, so a link loop
    // can't recurse forever.
    const names = entries
      .filter(e => e.isDirectory() && !e.name.startsWith('.'))
      .map(e => e.name)
      .sort()
    for (const name of names) {
      if (out.length >= PAKS_SUBDIR_MAX_DIRS) return
      const full = join(dir, name)
      out.push(full)
      walk(full, depth + 1)
    }
  }
  walk(root, 1)
  return out
}

/** A folder that can hold pak mods, and where it sits under Content/Paks. */
export interface PaksDir {
  dir: string
  /** Path relative to Content/Paks, '/'-separated; '' for the Paks root. */
  rel: string
}

function listPaksDirs(gamePath: string): PaksDir[] {
  // 掃描用：回傳所有存在的 Paks 路徑（含子資料夾），避免漏掉 mod。
  // Order matters to callers that take the first match: ~mods, then the
  // Paks root, then every other subfolder.
  const roots = [
    join(gamePath, 'HumanitZ', 'Content', 'Paks'),
    join(gamePath, 'Content', 'Paks')
  ]
  const result: PaksDir[] = []
  const seen = new Set<string>()
  const add = (dir: string, rel: string): void => {
    const key = resolve(dir).toLowerCase()
    if (seen.has(key)) return
    seen.add(key)
    result.push({ dir, rel })
  }
  for (const root of roots) {
    if (!fs.existsSync(root)) continue
    const tildeMods = join(root, '~mods')
    if (fs.existsSync(tildeMods)) add(tildeMods, '~mods')
    add(root, '')
    for (const sub of listSubdirs(root)) add(sub, relative(root, sub).split(sep).join('/'))
  }
  return result
}

function getAllPaksPaths(gamePath: string): string[] {
  return listPaksDirs(gamePath).map(d => d.dir)
}

function getGameExe(gamePath: string | null | undefined): string | null {
  if (!gamePath || !fs.existsSync(gamePath)) return null
  const files = fs.readdirSync(gamePath)
  // Look for main exe (not crash reporter, not uninstaller)
  const exe = files.find(f =>
    f.endsWith('.exe') &&
    !f.toLowerCase().includes('crash') &&
    !f.toLowerCase().includes('unins') &&
    !f.toLowerCase().includes('ue4prereq') &&
    !f.toLowerCase().includes('redist')
  )
  return exe ? join(gamePath, exe) : null
}

// The folder holding UE4SS.dll: Win64/ue4ss in today's layout, Win64 itself in
// the flat one UE4SS used before (3.0.x and older). null = no UE4SS core.
function getUe4ssCoreDir(gamePath: string): string | null {
  const win64 = join(gamePath, 'HumanitZ', 'Binaries', 'Win64')
  for (const dir of [join(win64, 'ue4ss'), win64]) {
    if (fs.existsSync(join(dir, 'UE4SS.dll'))) return dir
  }
  return null
}

// The Mods folder UE4SS reads: the one beside its UE4SS.dll (Win64/ue4ss/Mods,
// or Win64/Mods in the flat layout), and no other — a Mods folder of the other
// layout is never loaded, and installing into it or rotating out of it would
// lose the player's working copy. null = that folder doesn't exist.
function getUe4ssModsPath(gamePath: string): string | null {
  const core = getUe4ssCoreDir(gamePath)
  if (core) {
    const mods = join(core, 'Mods')
    return fs.existsSync(mods) ? mods : null
  }
  // No UE4SS.dll (removed, or quarantined by an antivirus): still list the
  // mods where they were.
  const win64 = join(gamePath, 'HumanitZ', 'Binaries', 'Win64')
  for (const p of [join(win64, 'ue4ss', 'Mods'), join(gamePath, 'ue4ss', 'Mods'), join(gamePath, 'Mods')]) {
    if (fs.existsSync(p)) return p
  }
  return null
}

// 從 Steam News API 抓取最新版本名稱（如 "1.02.A"）
function fetchGameVersionFromSteamNews(): Promise<string | null> {
  return new Promise<string | null>((resolve) => {
    const url = `https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid=${HUMANITZ_APP_ID}&count=20&maxlength=0`
    const request = net.request(url)
    let body = ''

    request.on('response', (response) => {
      response.on('data', (chunk: Buffer) => { body += chunk.toString() })
      response.on('end', () => {
        try {
          const data = JSON.parse(body)
          const items = data?.appnews?.newsitems || []
          // 找標題含版本號的公告，如 "HumanitZ 1.02.A Update"
          for (const item of items) {
            const match = item.title.match(/(\d+\.\d+(?:\.\w+)?)\s*(Update|Patch|Hotfix)/i)
            if (match) {
              resolve(match[1])
              return
            }
          }
          resolve(null)
        } catch {
          resolve(null)
        }
      })
    })

    request.on('error', () => resolve(null))
    request.end()

    // Electron net 沒有 setTimeout，用 setTimeout 手動超時
    setTimeout(() => { try { request.abort() } catch { /* already completed */ } resolve(null) }, 3000)
  })
}

function getGameVersionCached(): GameVersionInfo | null {
  const cached = configStore.get('cachedGameVersion')
  return cached || null
}

async function getGameVersion(gamePath: string | null | undefined): Promise<GameVersionInfo | null> {
  if (!gamePath) return null

  // 方法 1：從 Steam appmanifest 讀取 buildid（本地、快速）
  let buildId: string | null = null
  let lastUpdated: string | null = null
  const steamPath = getSteamPath()
  if (steamPath) {
    const libraryPaths = parseLibraryFolders(steamPath)
    for (const libPath of libraryPaths) {
      const manifestPath = join(libPath, 'steamapps', `appmanifest_${HUMANITZ_APP_ID}.acf`)
      if (fs.existsSync(manifestPath)) {
        const content = fs.readFileSync(manifestPath, 'utf-8')
        const buildMatch = content.match(/"buildid"\s+"(\d+)"/)
        const updatedMatch = content.match(/"LastUpdated"\s+"(\d+)"/)
        if (buildMatch) {
          buildId = buildMatch[1]
          lastUpdated = updatedMatch ? new Date(parseInt(updatedMatch[1]) * 1000).toLocaleDateString() : null
        }
        break
      }
    }
  }

  // 方法 2：從 Steam News API 讀取版本名稱（網路、慢）
  const versionName = await fetchGameVersionFromSteamNews()

  if (versionName || buildId) {
    const result = { versionName, buildId, lastUpdated }
    configStore.set('cachedGameVersion', result)
    return result
  }

  // 方法 3：從遊戲 exe 的 file version 讀取（Windows only）
  try {
    const exePath = getGameExe(gamePath)
    if (exePath) {
      // Pass the exe path via an env var, not string-interpolated into the
      // command — execFileSync skips cmd.exe entirely and PowerShell reads it as
      // data, so no path character (& ^ % ' ") can break quoting or inject.
      const output = execFileSync(
        'powershell',
        ['-NoProfile', '-Command', '(Get-Item -LiteralPath $env:HZMM_EXE_PATH).VersionInfo.FileVersion'],
        { encoding: 'utf-8', windowsHide: true, timeout: 5000, env: { ...process.env, HZMM_EXE_PATH: exePath } }
      ).trim()
      if (output && output !== '') {
        const result = { fileVersion: output }
        configStore.set('cachedGameVersion', result)
        return result
      }
    }
  } catch {
    // ignore
  }

  return null
}

export { detectGamePath, isGameFolder, getPaksPath, getAllPaksPaths, listPaksDirs, getGameExe, getUe4ssCoreDir, getUe4ssModsPath, getGameVersion, getGameVersionCached, isSteamGame, HUMANITZ_APP_ID }
