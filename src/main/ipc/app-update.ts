import { ipcMain, app, type BrowserWindow, type IpcMainInvokeEvent } from 'electron'
import { spawn, type ChildProcess } from 'child_process'
import { checkForUpdate, downloadUpdate, computeFileHash, getVerifiedUpdate } from '../services/app-updater'
import configStore from '../services/config-store'
import crypto from 'crypto'
import path from 'path'
import fs from 'fs'
import logger from '../services/logger'

// Characters that break batch-script quoting or line structure.
// Double-quote and single-quote would terminate the surrounding "..."
// CR / LF would inject new batch lines.
// % and ! are variable-expansion sigils.
// & | < > ^ are shell metacharacters.
// Null byte would truncate the string in native APIs.
const UNSAFE_BATCH_PATH_CHARS = /[%!^&|<>"'\r\n\0]/

export function assertSafeBatchPath(label: string, value: unknown): asserts value is string {
  if (typeof value !== 'string' || !value) {
    throw new Error(`${label}: path must be a non-empty string`)
  }
  if (UNSAFE_BATCH_PATH_CHARS.test(value)) {
    throw new Error(`${label}: path contains characters unsafe for batch execution`)
  }
  if (!path.isAbsolute(value)) {
    throw new Error(`${label}: path must be absolute`)
  }
}

// Portable target (electron-builder) extracts the app to a temp/cache dir
// on every launch; `app.getPath('exe')` points there, NOT to the .exe the
// user double-clicked. Overwriting the temp path "succeeds" but is wiped
// on next launch, so the update never sticks. `PORTABLE_EXECUTABLE_FILE`
// is injected by the portable launcher and points to the persistent .exe.
export function resolvePortableExePath(env: Record<string, string | undefined>, runningExePath: string): string {
  return env.PORTABLE_EXECUTABLE_FILE || runningExePath
}

// updater.bat starts the old exe again with this argument when it could not
// replace it, so that version can tell the player the update didn't install.
export const UPDATE_FAILED_FLAG = '--hzmm-update-failed'

// What updater.bat writes in its own folder (the config folder) when it gives
// up, before it tries to start the old version: the next start of HZMM tells
// the player even if that start fails and HZMM is opened by hand later.
const UPDATE_FAILED_FILE = 'update-failed.txt'

// How many times updater.bat tries the swap: first after 2 s, then once a second.
const COPY_ATTEMPTS = 11

// Windows' own programs, by their full path: a program of the same name
// earlier on PATH must not run in their place.
const SYSTEM32_IN_BATCH = '%SystemRoot%\\System32'

// A wait in updater.bat. timeout returns at once in the windowless console
// the batch runs in (it wants a console it can read keys from), so ping
// waits instead: -n N takes about N-1 s and reads no input. If ping fails
// (blocked by security software, say), waitfor waits as long for a signal
// nobody sends. On one line with ||, no block; | can't come from a path
// (assertSafeBatchPath).
const batchWait = (seconds: number): string =>
  `"${SYSTEM32_IN_BATCH}\\PING.EXE" -n ${seconds + 1} 127.0.0.1 >nul || "${SYSTEM32_IN_BATCH}\\waitfor.exe" /t ${seconds} HzmmUpdaterWait >nul 2>&1`

// Set by updater.bat for the copy of itself it relaunches (see
// generateUpdaterBatch). Never handed down from here: a batch that finds it
// set without its "run" argument refuses to relaunch again.
const RELAUNCH_FUSE = 'HZMM_UPDATER_RELAUNCHED'

// What updater.bat works on reaches it in these variables, never in its text:
// cmd reads a batch file in the console's code page, so a path with Chinese,
// Korean or Russian letters written into the (UTF-8) file names nothing,
// while %VAR% expands to the path exactly as Windows has it.
const UPDATE_VAR_PREFIX = 'HZMM_UPDATE_'
const UPDATE_NEW_VAR = 'HZMM_UPDATE_NEW' // the verified download
const UPDATE_TARGET_VAR = 'HZMM_UPDATE_TARGET' // the exe to replace
const UPDATE_STAGED_VAR = 'HZMM_UPDATE_STAGED' // the download, copied beside the target
const UPDATE_ID_VAR = 'HZMM_UPDATE_ID' // this attempt; names its go and ready files

// How long updater.bat's worker may take to report, from the start of cmd.
const HANDOFF_TIMEOUT_MS = 10_000
// How often the app looks for that report.
const READY_POLL_MS = 50
// After the report: just long enough for this invoke's answer to reach the window.
const QUIT_DELAY_MS = 200
// What an update attempt leaves behind is cleared at startup once it is this
// old; an attempt still under way never is.
const LEFTOVER_AGE_MS = 10 * 60 * 1000

/** true when it had to clear the read-only attribute; throws when the exe can't be made writable. */
export function makeExeWritable(exePath: string): boolean {
  try {
    fs.accessSync(exePath, fs.constants.W_OK)
    return false
  } catch (err) {
    // On Windows a refused W_OK means the read-only attribute is set. Anything
    // else (the file is gone, a bad path) is the answer as it is.
    const code = (err as NodeJS.ErrnoException).code
    if (code !== 'EPERM' && code !== 'EACCES') throw err
  }
  // Windows maps chmod's owner-write bit to the read-only attribute and leaves
  // the file's other attributes alone; keeping the rest of the mode keeps the
  // change that narrow on other systems too. Works while the exe is running.
  fs.chmodSync(exePath, (fs.statSync(exePath).mode & 0o7777) | 0o200)
  fs.accessSync(exePath, fs.constants.W_OK)
  return true
}

// Fixed text: what it works on comes in through the HZMM_UPDATE_* variables
// (see startUpdater, which checks the paths).
//
// Flat on purpose: labels and goto only, no ( ) blocks. A path expanded into a
// line may contain parentheses ("HZMM Manager (1).exe"), and %tries% inside a
// block would be expanded once when the block is read, not on every pass.
export function generateUpdaterBatch(): string {
  const id = `%${UPDATE_ID_VAR}%`
  const go = `"%~dp0updater-${id}.go"`
  const ready = `"%~dp0updater-${id}.ready"`
  const newExe = `"%${UPDATE_NEW_VAR}%"`
  const staged = `"%${UPDATE_STAGED_VAR}%"`
  const target = `"%${UPDATE_TARGET_VAR}%"`

  // First, hand over: the cmd the app starts would be killed when the app
  // exits, so it relaunches this batch with "run" in the same windowless
  // console (start /b) and exits: 0, or 8 if that start failed. The fuse: a
  // relaunched copy that somehow lost its "run" must not relaunch again
  // (exit 9), and the copy that runs clears it so the HZMM it starts doesn't
  // inherit it.
  //
  // The worker (:run) acts only while this attempt's go file is there, and
  // looks again before every swap: the app takes it back when it gives up on
  // the attempt, and a worker that turns up late then does nothing
  // (:cancelled). It writes its ready file first: that tells the app it runs.
  //
  // Then the exe stays locked until the app (and the portable launcher around
  // it) has exited, and Windows Defender may hold it a little longer: wait
  // 2 s, then try the swap once a second. The swap moves the copy the app
  // staged beside the exe over it: a rename on the same drive, so the exe is
  // never left half written. When it never goes through, record the failure
  // first (starting the old version may fail too), then start the old version
  // with UPDATE_FAILED_FLAG; the download stays for the next try. Every end
  // deletes the batch itself, and each ends in its own exit so a failed
  // self-delete can't run on into the next end.
  return [
    '@echo off',
    'if "%~1"=="run" goto run',
    `if defined ${RELAUNCH_FUSE} exit /b 9`,
    `set ${RELAUNCH_FUSE}=1`,
    `start "" /b "${SYSTEM32_IN_BATCH}\\cmd.exe" /d /e:on /v:off /c call "%~f0" run`,
    'if errorlevel 1 exit /b 8',
    'exit /b 0',
    ':run',
    `set ${RELAUNCH_FUSE}=`,
    `if not exist ${go} goto cancelled`,
    `> ${ready} echo ready`,
    batchWait(2),
    'set /a tries=0',
    ':retry',
    `if not exist ${go} goto cancelled`,
    `move /y ${staged} ${target} >nul 2>&1`,
    'if not errorlevel 1 goto replaced',
    'set /a tries+=1',
    `if %tries% geq ${COPY_ATTEMPTS} goto failed`,
    batchWait(1),
    'goto retry',
    ':replaced',
    `del /f ${newExe} >nul 2>&1`,
    `del /f ${go} >nul 2>&1`,
    `del /f ${ready} >nul 2>&1`,
    `start "" ${target}`,
    'del /f "%~f0" >nul 2>&1',
    'exit /b 0',
    ':failed',
    `> "%~dp0${UPDATE_FAILED_FILE}" echo failed`,
    `del /f ${staged} >nul 2>&1`,
    `del /f ${go} >nul 2>&1`,
    `del /f ${ready} >nul 2>&1`,
    `start "" ${target} ${UPDATE_FAILED_FLAG}`,
    'del /f "%~f0" >nul 2>&1',
    'exit /b 1',
    ':cancelled',
    `del /f ${ready} >nul 2>&1`,
    'del /f "%~f0" >nul 2>&1',
    'exit /b 2',
  ].join('\r\n')
}

/** One update attempt: its id, its batch and the copy staged beside the exe. */
export interface UpdaterAttempt { id: string; batPath: string; stagedPath: string }

interface AttemptFiles { batPath: string; goPath: string; readyPath: string; stagedPath: string }

function removeQuietly(file: string): void {
  try { fs.rmSync(file, { force: true }) } catch { /* locked: the startup cleanup takes it later */ }
}

// The environment for updater.bat: this process's, minus the fuse and any
// stale HZMM_UPDATE_* (names in any case: cmd reads them either way), plus
// this attempt's variables. The batch names its programs by %SystemRoot%.
function updaterEnv(vars: Record<string, string>, windowsDir: string): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => {
      const upper = name.toUpperCase()
      return upper !== RELAUNCH_FUSE && !upper.startsWith(UPDATE_VAR_PREFIX)
    })
  )
  if (!Object.keys(env).some(name => name.toUpperCase() === 'SYSTEMROOT')) env.SystemRoot = windowsDir
  return Object.assign(env, vars)
}

// A cmd that could not be started at all, as the install reports it; the
// handler also tells the window's install-failed listener about this one.
const startErrorMessage = (err: Error): string => `UPDATE_START_FAILED: Failed to start updater: ${err.message}`
type StartFailure = Error & { spawnFailed?: boolean }

/** Resolves once the worker's ready file appears; rejects with UPDATE_START_FAILED otherwise. */
function waitForWorker(child: ChildProcess, readyPath: string): Promise<void> {
  return new Promise((resolve, reject) => {
    let settled = false
    // One last look at the limit: a report written since the last poll counts.
    const deadline = setTimeout(
      () => settle(fs.existsSync(readyPath)
        ? null
        : new Error(`UPDATE_START_FAILED: updater.bat did not report within ${HANDOFF_TIMEOUT_MS / 1000} s (timed out)`)),
      HANDOFF_TIMEOUT_MS
    )
    const poll = setInterval(() => { if (fs.existsSync(readyPath)) settle(null) }, READY_POLL_MS)
    function settle(failure: Error | null): void {
      if (settled) return
      settled = true
      clearTimeout(deadline)
      clearInterval(poll)
      if (failure) reject(failure)
      else resolve()
    }
    // Exit 0 only means the worker was started: its report decides.
    child.once('exit', (code, signal) => {
      if (code !== 0) {
        settle(new Error(`UPDATE_START_FAILED: updater.bat exited with ${code !== null ? `code ${code}` : `signal ${signal}`}`))
      }
    })
    child.once('error', (err) => {
      const failure: StartFailure = new Error(startErrorMessage(err))
      failure.spawnFailed = true
      settle(failure)
    })
  })
}

// Calls an attempt off. The go file first: a worker that starts, or reaches
// its next look, after that does nothing. Then the first cmd if it still
// runs, then the attempt's other files.
function abandonAttempt(child: ChildProcess | null, files: AttemptFiles): void {
  removeQuietly(files.goPath)
  if (child && child.pid !== undefined && child.exitCode === null && child.signalCode === null) {
    try { child.kill() } catch { /* already gone */ }
  }
  for (const file of [files.stagedPath, files.readyPath, files.batPath]) removeQuietly(file)
}

/** Stages the new exe beside the one to replace, starts updater.bat, and resolves once its worker reports it is running. */
export async function startUpdater(opts: {
  newExePath: string // the verified download
  currentExePath: string // the exe to replace
  workDir: string // where the batch and its small files go (HZMM's config folder)
  expectedHash: string // the download's SHA-256 as computeFileHash gives it: the staged copy must have it too
}): Promise<UpdaterAttempt> {
  const { newExePath, currentExePath, workDir, expectedHash } = opts
  const id = crypto.randomBytes(8).toString('hex')
  const files: AttemptFiles = {
    batPath: path.join(workDir, `updater-${id}.bat`),
    goPath: path.join(workDir, `updater-${id}.go`),
    readyPath: path.join(workDir, `updater-${id}.ready`),
    stagedPath: `${currentExePath}.${id}.hzmm-new`,
  }
  // batPath goes on cmd's command line, the rest into the batch's lines.
  assertSafeBatchPath('batPath', files.batPath)
  assertSafeBatchPath('newExePath', newExePath)
  assertSafeBatchPath('currentExePath', currentExePath)
  assertSafeBatchPath('stagedPath', files.stagedPath)

  // The new version goes beside the exe now, while the app can still say why
  // it can't: a folder that takes no new file shows here, not after the app
  // has quit. The copy keeps the download's modified time; stamp it with now
  // so the startup cleanup sees how old this attempt really is. It is this
  // copy, not the download, that becomes the exe: it has to be the same bytes
  // that were verified.
  try {
    await fs.promises.copyFile(newExePath, files.stagedPath)
    const now = new Date()
    await fs.promises.utimes(files.stagedPath, now, now).catch(() => { /* the cleanup just sees it older */ })
    if ((await computeFileHash(files.stagedPath)) !== expectedHash) {
      throw new Error('the copy does not match the verified download')
    }
  } catch (err) {
    removeQuietly(files.stagedPath)
    throw new Error(`UPDATE_EXE_NOT_WRITABLE: Cannot place the new version beside the current executable: ${(err as Error).message}`)
  }

  // Not detached: a detached cmd has no console, so Windows opens a visible
  // console window for every console program it runs (each wait), and a
  // click into one pauses the batch for good. Not detached, windowsHide gives
  // cmd a console without a window that those programs share. The catch: such
  // a child is killed when the app exits, which is why the batch relaunches
  // itself first and the app waits for its worker's report.
  //
  // cmd from the Windows folder, not ComSpec. /d: no AutoRun commands from
  // the registry; /e:on /v:off: the extensions the batch needs on and delayed
  // expansion off, whatever the registry says. /s with the path in two pairs
  // of quotes, passed verbatim so Node adds none of its own: cmd strips only
  // the outer pair, whatever the path holds (Node's own shell: true runs cmd
  // the same way).
  const windowsDir = process.env.SystemRoot || process.env.windir || 'C:\\Windows'
  let child: ChildProcess
  try {
    fs.writeFileSync(files.goPath, 'go')
    fs.writeFileSync(files.batPath, generateUpdaterBatch(), 'utf-8')
    child = spawn(path.join(windowsDir, 'System32', 'cmd.exe'), ['/d', '/e:on', '/v:off', '/s', '/c', `""${files.batPath}""`], {
      windowsVerbatimArguments: true,
      stdio: 'ignore',
      windowsHide: true,
      env: updaterEnv({
        [UPDATE_NEW_VAR]: newExePath,
        [UPDATE_TARGET_VAR]: currentExePath,
        [UPDATE_STAGED_VAR]: files.stagedPath,
        [UPDATE_ID_VAR]: id,
      }, windowsDir),
    })
  } catch (err) {
    abandonAttempt(null, files)
    throw new Error(`UPDATE_START_FAILED: Could not start updater.bat: ${(err as Error).message}`)
  }

  try {
    await waitForWorker(child, files.readyPath)
  } catch (err) {
    abandonAttempt(child, files)
    throw err
  }
  removeQuietly(files.readyPath)
  return { id, batPath: files.batPath, stagedPath: files.stagedPath }
}

// The failure updater.bat reported (UPDATE_FAILED_FLAG or its failure record),
// until the renderer takes it (once).
let pendingInstallFailure: string | null = null
// The modified time of a failure record that could not be removed. Stored in
// the config only when the renderer takes the notice: stored at startup, a
// start that ended before the notice showed would have used the notice up.
let unremovedRecordAt = 0

/** At startup: the flag, or updater.bat's failure record in workDir, means the last update didn't install. */
export function noteUpdateFailedLaunch(argv: readonly string[], workDir: string): void {
  const recordPath = path.join(workDir, UPDATE_FAILED_FILE)
  const flagged = argv.includes(UPDATE_FAILED_FLAG)
  unremovedRecordAt = 0
  // The record is a file updater.bat wrote; anything else of that name is not one.
  let recordedAt = 0
  try {
    const stat = fs.statSync(recordPath)
    if (stat.isFile()) recordedAt = stat.mtimeMs
  } catch { /* no record */ }
  // A record the player has been told about but that could not be removed: not again.
  const noted = recordedAt > 0 && configStore.get('updateFailureNotedAt', 0) === recordedAt
  const recorded = recordedAt > 0 && !noted
  if (flagged || recorded) {
    const how = [flagged && 'started with the failure flag', recorded && 'its failure record found'].filter(Boolean).join(', ')
    logger.error(`Update was not installed: updater.bat could not replace the program file (${how})`)
    pendingInstallFailure = 'UPDATE_COPY_FAILED: updater.bat could not replace the program file, so this is still the previous version'
  }
  if (recordedAt === 0) return
  removeQuietly(recordPath)
  if (!noted && fs.existsSync(recordPath)) unremovedRecordAt = recordedAt
}

/** At startup: removes what earlier update attempts left behind, once it is over 10 minutes old. Never throws. */
export function cleanupUpdaterLeftovers(workDir: string, currentExePath: string): void {
  const cutoff = Date.now() - LEFTOVER_AGE_MS
  const sweep = (dir: string, isLeftover: (lowerName: string) => boolean): void => {
    let names: string[]
    try { names = fs.readdirSync(dir) } catch { return }
    for (const name of names) {
      if (!isLeftover(name.toLowerCase())) continue
      const file = path.join(dir, name)
      try {
        if (fs.statSync(file).mtimeMs < cutoff) fs.rmSync(file, { force: true })
      } catch { /* gone or locked: next time */ }
    }
  }
  // Only names this app makes: an attempt id is 16 hex digits (startUpdater).
  // Each attempt's batch, go and ready files, and the fixed-name batch earlier versions used
  sweep(workDir, (n) => /^updater-[0-9a-f]{16}\.(bat|go|ready)$/.test(n) || n === 'updater.bat')
  // Copies staged beside the exe: <exe name>.<id>.hzmm-new
  const exeName = path.basename(currentExePath).toLowerCase()
  const stagedSuffix = '.hzmm-new'
  sweep(path.dirname(currentExePath), (n) =>
    n.startsWith(`${exeName}.`) && n.endsWith(stagedSuffix) &&
    /^[0-9a-f]{16}$/.test(n.slice(exeName.length + 1, n.length - stagedSuffix.length)))
}

function registerAppUpdateIpc(mainWindow: BrowserWindow | null | undefined): void {
  ipcMain.handle('app-update:get-version', () => {
    return app.getVersion()
  })

  ipcMain.handle('app-update:check', async () => {
    try {
      return await checkForUpdate()
    } catch (err) {
      logger.error(`Update check failed: ${(err as Error).message}`)
      return { hasUpdate: false, currentVersion: app.getVersion(), error: (err as Error).message }
    }
  })

  // Renderer-supplied URL/hash are IGNORED — re-fetch canonical release
  // info from GitHub. Trusting the renderer means an XSS-compromised
  // renderer could supply any github.com binary as the "update" plus
  // a null hash to skip integrity check, chaining to self-replace the
  // HZMM executable. The download host allow-list inside downloadUpdate()
  // only restricts to github.com, not specifically to our repo.
  // The two parameters stay declared (unused) only to mirror what the
  // window.api contract sends — see scripts/check-ipc-contract.mjs.
  ipcMain.handle('app-update:download', async (_: IpcMainInvokeEvent, _url?: unknown, _expectedHash?: unknown) => {
    try {
      const release = await checkForUpdate()
      if (!release.hasUpdate || !release.downloadUrl) {
        throw new Error('No update available')
      }

      const filePath = await downloadUpdate(release.downloadUrl, release.expectedHash, (progress: number) => {
        if (mainWindow && !mainWindow.isDestroyed()) {
          mainWindow.webContents.send('app-update:progress', progress)
        }
      })

      return { filePath }
    } catch (err) {
      logger.error(`Update download failed: ${(err as Error).message}`)
      throw err
    }
  })

  // Set by updater.bat's failed end (see noteUpdateFailedLaunch). Taken once,
  // so the player is told once, not again after a renderer reload.
  ipcMain.handle('app-update:take-install-failure', () => {
    const message = pendingInstallFailure
    pendingInstallFailure = null
    if (message && unremovedRecordAt > 0) {
      try { configStore.set('updateFailureNotedAt', unremovedRecordAt) } catch { /* then the player is told again next time */ }
    }
    unremovedRecordAt = 0
    return message
  })

  // Double-click protection: a second invoke would spawn a parallel cmd.exe
  // racing the first batch's swap + start, ending with two app instances.
  // Successful path quits the app, so we only reset on error. A second invoke
  // turned away here is not a failure of the install in flight: not logged.
  let installInFlight = false
  ipcMain.handle('app-update:install', async () => {
    if (installInFlight) {
      throw new Error('Update install already in progress')
    }
    installInFlight = true
    try {
      const newExePath = path.join(configStore.getConfigDir(), 'hzmm-update.exe')
      if (!fs.existsSync(newExePath)) {
        throw new Error('Update file not found. Please download first.')
      }

      // Re-verify the on-disk exe against the hash computed at download time.
      // download and install are independent IPC calls and the file lives at a
      // fixed, user-writable path — without this, a binary swapped in between
      // would be copied over the running app and executed (TOCTOU). A missing
      // record (e.g. app restarted since download) forces a fresh download.
      const verified = getVerifiedUpdate()
      const actualHash = await computeFileHash(newExePath)
      if (!verified || verified.path !== newExePath || verified.hash !== actualHash) {
        try { fs.unlinkSync(newExePath) } catch { /* best-effort */ }
        throw new Error('Update file failed re-verification. Please download the update again.')
      }

      const currentExePath = resolvePortableExePath(process.env, app.getPath('exe'))
      const workDir = configStore.getConfigDir()

      // Checks the paths (unsafe characters) before anything on disk changes,
      // the read-only attribute included; startUpdater checks them again.
      assertSafeBatchPath('workDir', workDir)
      assertSafeBatchPath('newExePath', newExePath)
      assertSafeBatchPath('currentExePath', currentExePath)

      // move /y can't replace a read-only exe (one saved from a chat app's
      // downloads, say), and once the app has quit nobody would hear why.
      // Clear that attribute now; if even that fails, say so while we can.
      let clearedReadOnly: boolean
      try {
        clearedReadOnly = makeExeWritable(currentExePath)
      } catch (err) {
        throw new Error(`UPDATE_EXE_NOT_WRITABLE: Cannot write to current executable: ${(err as Error).message}`)
      }
      if (clearedReadOnly) logger.info(`Cleared the read-only attribute of ${currentExePath}`)

      // Quit only once updater.bat's worker has reported: until then the cmd
      // would die with the app, and the update with it. A failed start rejects
      // (UPDATE_EXE_NOT_WRITABLE / UPDATE_START_FAILED) and the app stays
      // open, the guard reset by the catch below.
      const attempt = await startUpdater({ newExePath, currentExePath, workDir, expectedHash: verified.hash })
      logger.info(`Update script created: ${attempt.batPath}`)
      logger.info(`Replacing: ${currentExePath}`)
      logger.info('Update script handed over; quitting')
      setTimeout(() => {
        app.quit()
      }, QUIT_DELAY_MS)
    } catch (err) {
      installInFlight = false
      // A cmd that never started (e.g. AV blocks it): the window's
      // install-failed listener hears it as it always has.
      if ((err as StartFailure).spawnFailed && mainWindow && !mainWindow.isDestroyed()) {
        mainWindow.webContents.send('app-update:install-failed', (err as Error).message)
      }
      // The renderer only shows the error; this keeps it in hzmm.log for a report.
      logger.error(`Update install failed: ${(err as Error).message}`)
      throw err
    }
  })
}

export { registerAppUpdateIpc }
