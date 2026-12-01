import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { EventEmitter } from 'events'
import fs from 'fs'
import os from 'os'
import path from 'path'

// HZMM's self-update: the batch that swaps the exe, how it is started and
// handed over, making a read-only exe writable first, and what the player
// hears when any of it goes wrong. The batch is only ever read here, never
// run (spawn is mocked throughout).

// values: what the app has stored; failSet: config.json cannot be written.
const store = vi.hoisted(() => ({ dir: '', values: new Map(), failSet: false }))
vi.mock('../../src/main/services/config-store', () => ({
  default: {
    get: (k, d = null) => (store.values.has(k) ? store.values.get(k) : d),
    set: (k, v) => {
      if (store.failSet) throw new Error('EPERM: operation not permitted, rename config.json')
      store.values.set(k, v)
    },
    getConfigDir: () => store.dir,
  },
}))

const log = vi.hoisted(() => ({ lines: [] }))
vi.mock('../../src/main/services/logger', () => ({
  default: {
    info: (m) => log.lines.push(['info', String(m)]),
    warn: (m) => log.lines.push(['warn', String(m)]),
    error: (m) => log.lines.push(['error', String(m)]),
    getPath: () => '',
    readRecent: () => [],
  },
}))

// The downloaded update, as app-updater verified it at download time. hash is
// what every file hashes to; stagedHash, when set, what a copy staged beside
// the exe (*.hzmm-new) hashes to instead, or stagedHashError what reading it
// back fails with. hashed lists the files hashed.
const verified = vi.hoisted(() => ({ record: null, hash: 'hash-of-download', stagedHash: null, stagedHashError: null, hashed: [] }))
vi.mock('../../src/main/services/app-updater', () => ({
  checkForUpdate: async () => ({ hasUpdate: false }),
  downloadUpdate: async () => '',
  computeFileHash: async (p) => {
    verified.hashed.push(String(p))
    if (!String(p).endsWith('.hzmm-new')) return verified.hash
    if (verified.stagedHashError) throw verified.stagedHashError
    return verified.stagedHash ?? verified.hash
  },
  getVerifiedUpdate: () => verified.record,
}))

const spawned = vi.hoisted(() => ({ calls: [], child: null }))
vi.mock('child_process', async (importOriginal) => {
  const actual = await importOriginal()
  return {
    ...actual,
    spawn: (...args) => { spawned.calls.push(args); return spawned.child },
  }
})

const handlers = vi.hoisted(() => new Map())
const quits = vi.hoisted(() => ({ count: 0 }))
vi.mock('electron', () => ({
  app: {
    getVersion: () => '1.7.3',
    // The tests set PORTABLE_EXECUTABLE_FILE, which wins over this.
    getPath: () => 'C:\\unused\\HZMM Manager.exe',
    quit: () => { quits.count++ },
  },
  ipcMain: { handle: (channel, fn) => handlers.set(channel, fn) },
}))

const {
  assertSafeBatchPath,
  generateUpdaterBatch,
  resolvePortableExePath,
  makeExeWritable,
  startUpdater,
  noteUpdateFailedLaunch,
  cleanupUpdaterLeftovers,
  registerAppUpdateIpc,
  UPDATE_FAILED_FLAG,
} = await import('../../src/main/ipc/app-update')

const VALID_NEW = 'C:\\Users\\user\\AppData\\Roaming\\hzmm-app\\hzmm-update.exe'
const VALID_CUR = 'C:\\Program Files\\HZMM\\HZMM Manager.exe'
// A duplicate download's name, in folders with parentheses too.
const PAREN_NEW = 'C:\\Users\\user\\AppData\\Roaming\\hzmm-manager (2)\\hzmm-update.exe'
const PAREN_CUR = 'C:\\Users\\user\\Documents\\Chat Files (x86)\\HZMM Manager (1).exe'
// Paths outside plain English, which the batch can't hold in its own text.
const CJK_NEW = 'C:\\Users\\玩家\\AppData\\Roaming\\hzmm-manager\\hzmm-update.exe'
const CJK_CUR = 'D:\\遊戲\\模組 管理\\HZMM Manager (1).exe'
const KO_NEW = 'C:\\Users\\플레이어\\AppData\\Roaming\\hzmm-manager\\hzmm-update.exe'
const KO_CUR = 'C:\\Users\\플레이어\\다운로드\\HZMM Manager (1).exe'

const onWindows = process.platform === 'win32'
const errors = () => log.lines.filter(([level]) => level === 'error').map(([, m]) => m)
const infos = () => log.lines.filter(([level]) => level === 'info').map(([, m]) => m)
const canWrite = (p) => { try { fs.accessSync(p, fs.constants.W_OK); return true } catch { return false } }
const epermError = (p) => Object.assign(new Error(`EPERM: operation not permitted, chmod '${p}'`), { code: 'EPERM', errno: -4048, syscall: 'chmod', path: p })

const FUSE = 'HZMM_UPDATER_RELAUNCHED'
const NEW_VAR = 'HZMM_UPDATE_NEW'
const TARGET_VAR = 'HZMM_UPDATE_TARGET'
const STAGED_VAR = 'HZMM_UPDATE_STAGED'
const ID_VAR = 'HZMM_UPDATE_ID'
// The two waits: ping -n N waits about N-1 s; waitfor waits as long if ping fails.
const WAIT_2S = String.raw`"%SystemRoot%\System32\PING.EXE" -n 3 127.0.0.1 >nul || "%SystemRoot%\System32\waitfor.exe" /t 2 HzmmUpdaterWait >nul 2>&1`
const WAIT_1S = String.raw`"%SystemRoot%\System32\PING.EXE" -n 2 127.0.0.1 >nul || "%SystemRoot%\System32\waitfor.exe" /t 1 HzmmUpdaterWait >nul 2>&1`

// The batch of task update_fix_4, section 3.1, word for word.
const BATCH_3_1 = String.raw`@echo off
if "%~1"=="run" goto run
if defined HZMM_UPDATER_RELAUNCHED exit /b 9
set HZMM_UPDATER_RELAUNCHED=1
start "" /b "%SystemRoot%\System32\cmd.exe" /d /e:on /v:off /c call "%~f0" run
if errorlevel 1 exit /b 8
exit /b 0
:run
set HZMM_UPDATER_RELAUNCHED=
if not exist "%~dp0updater-%HZMM_UPDATE_ID%.go" goto cancelled
> "%~dp0updater-%HZMM_UPDATE_ID%.ready" echo ready
"%SystemRoot%\System32\PING.EXE" -n 3 127.0.0.1 >nul || "%SystemRoot%\System32\waitfor.exe" /t 2 HzmmUpdaterWait >nul 2>&1
set /a tries=0
:retry
if not exist "%~dp0updater-%HZMM_UPDATE_ID%.go" goto cancelled
move /y "%HZMM_UPDATE_STAGED%" "%HZMM_UPDATE_TARGET%" >nul 2>&1
if not errorlevel 1 goto replaced
set /a tries+=1
if %tries% geq 11 goto failed
"%SystemRoot%\System32\PING.EXE" -n 2 127.0.0.1 >nul || "%SystemRoot%\System32\waitfor.exe" /t 1 HzmmUpdaterWait >nul 2>&1
goto retry
:replaced
del /f "%HZMM_UPDATE_NEW%" >nul 2>&1
del /f "%~dp0updater-%HZMM_UPDATE_ID%.go" >nul 2>&1
del /f "%~dp0updater-%HZMM_UPDATE_ID%.ready" >nul 2>&1
start "" "%HZMM_UPDATE_TARGET%"
del /f "%~f0" >nul 2>&1
exit /b 0
:failed
> "%~dp0update-failed.txt" echo failed
del /f "%HZMM_UPDATE_STAGED%" >nul 2>&1
del /f "%~dp0updater-%HZMM_UPDATE_ID%.go" >nul 2>&1
del /f "%~dp0updater-%HZMM_UPDATE_ID%.ready" >nul 2>&1
start "" "%HZMM_UPDATE_TARGET%" --hzmm-update-failed
del /f "%~f0" >nul 2>&1
exit /b 1
:cancelled
del /f "%~dp0updater-%HZMM_UPDATE_ID%.ready" >nul 2>&1
del /f "%~f0" >nul 2>&1
exit /b 2`.split('\n').join('\r\n')

// ---------------------------------------------------------------------------
// A reader for the batch: walks the lines the way one cmd would for the few
// statements updater.bat uses (no blocks: a line with a parenthesis outside
// quotes is refused), given its arguments, environment and the files that
// exist. %~1, %~dp0 and %NAME% are replaced as cmd does, so the paths come in
// through the HZMM_UPDATE_* variables. opts:
//   env, args, files       what the cmd starts with (files: paths that exist)
//   batDir                 the batch's folder (%~dp0), default C:\cfg (x)
//   moveSucceedsOnAttempt  the move that goes through (Infinity: none)
//   startFails             the relaunch's start reports failure
//   revokeGoAfterReady     HZMM takes the go file back once the worker reports
//   revokeGoAfterMoves     ...or after this many moves
// Returns what that cmd did, in order (paths as NEW, STAGED, CUR, GO, READY,
// FAILED-RECORD, SELF), the copy it relaunched (arguments, environment,
// files) and the environment and files it ended with. A self-delete is
// recorded and walking goes on, as if the delete had failed: the line after
// it must end the batch. A start of HZMM while the fuse is still set is
// marked, so a leak shows.
// ---------------------------------------------------------------------------
function walkBatch(batch, {
  env = {}, args = [], files = [], batDir = 'C:\\cfg (x)',
  moveSucceedsOnAttempt = 1, startFails = false, revokeGoAfterReady = false, revokeGoAfterMoves = 0,
} = {}) {
  const lines = batch.split('\r\n')
  const dir = `${batDir}\\`
  const id = env[ID_VAR]
  const goPath = `${dir}updater-${id}.go`
  const named = new Map([
    [env[NEW_VAR], 'NEW'], [env[STAGED_VAR], 'STAGED'], [env[TARGET_VAR], 'CUR'],
    [goPath, 'GO'], [`${dir}updater-${id}.ready`, 'READY'], [`${dir}update-failed.txt`, 'FAILED-RECORD'],
    ['%~f0', 'SELF'],
  ])
  const name = (p) => named.get(p) ?? `?${p}`
  const sys = `${env.SystemRoot}\\System32`
  const labelAt = new Map()
  lines.forEach((l, i) => { if (l.startsWith(':')) labelAt.set(l.slice(1), i) })
  const at = (label) => {
    if (!labelAt.has(label)) throw new Error(`goto to a missing label: ${label}`)
    return labelAt.get(label)
  }
  const vars = { ...env }
  const exists = new Set(files)
  const did = []
  let relaunch = null
  let errorlevel = 0
  let moves = 0
  let pc = 0
  const result = () => ({ did, relaunch, env: vars, files: [...exists] })
  for (let steps = 0; steps < 1000; steps++) {
    if (pc >= lines.length) { did.push('end of file'); return result() }
    const raw = lines[pc++]
    if (/[()]/.test(raw.replace(/"[^"]*"/g, ''))) throw new Error(`block or bare parenthesis: ${raw}`)
    const line = raw
      .replace(/%~1/g, args[0] ?? '')
      .replace(/%~dp0/g, dir)
      .replace(/%(\w+)%/g, (_, v) => String(vars[v] ?? ''))
    let m
    if (line === '@echo off' || line.startsWith(':')) continue
    if ((m = line.match(/^if "([^"]*)"=="([^"]*)" goto (\w+)$/))) { if (m[1] === m[2]) pc = at(m[3]); continue }
    if ((m = line.match(/^if defined (\w+) exit \/b (\d+)$/))) {
      if (vars[m[1]] !== undefined) { did.push(`exit ${m[2]}`); return result() }
      continue
    }
    if ((m = line.match(/^if errorlevel (\d+) exit \/b (\d+)$/))) {
      if (errorlevel >= Number(m[1])) { did.push(`exit ${m[2]}`); return result() }
      continue
    }
    if ((m = line.match(/^if not exist "([^"]+)" goto (\w+)$/))) { if (!exists.has(m[1])) pc = at(m[2]); continue }
    if ((m = line.match(/^> "([^"]+)" echo \w+$/))) {
      exists.add(m[1])
      did.push(`write ${name(m[1])}`)
      if (name(m[1]) === 'READY' && revokeGoAfterReady) exists.delete(goPath)
      continue
    }
    // A wait: ping -n N waits about N-1 s; only if ping fails does waitfor wait instead, as long.
    if ((m = line.match(/^"([^"]+)\\PING\.EXE" -n (\d+) 127\.0\.0\.1 >nul \|\| "([^"]+)\\waitfor\.exe" \/t (\d+) HzmmUpdaterWait >nul 2>&1$/))) {
      if (m[1] !== sys || m[3] !== sys) throw new Error(`a wait not run from ${sys}: ${raw}`)
      if (Number(m[2]) - 1 !== Number(m[4])) throw new Error(`ping and waitfor wait for different times: ${raw}`)
      did.push(`wait ${m[4]}`)
      continue
    }
    if ((m = line.match(/^set \/a (\w+)=(\d+)$/))) { vars[m[1]] = Number(m[2]); continue }
    if ((m = line.match(/^set \/a (\w+)\+=(\d+)$/))) { vars[m[1]] = (vars[m[1]] ?? 0) + Number(m[2]); continue }
    if ((m = line.match(/^set (\w+)=(.*)$/))) { if (m[2] === '') delete vars[m[1]]; else vars[m[1]] = m[2]; continue }
    if ((m = line.match(/^move \/y "([^"]+)" "([^"]+)" >nul 2>&1$/))) {
      moves++
      did.push(`move ${name(m[1])} -> ${name(m[2])}`)
      errorlevel = moves >= moveSucceedsOnAttempt ? 0 : 1
      if (errorlevel === 0) exists.delete(m[1])
      if (moves === revokeGoAfterMoves) exists.delete(goPath)
      continue
    }
    if ((m = line.match(/^if not errorlevel (\d+) goto (\w+)$/))) { if (errorlevel < Number(m[1])) pc = at(m[2]); continue }
    if ((m = line.match(/^if (-?\d+) geq (\d+) goto (\w+)$/))) { if (Number(m[1]) >= Number(m[2])) pc = at(m[3]); continue }
    if ((m = line.match(/^goto (\w+)$/))) { pc = at(m[1]); continue }
    if ((m = line.match(/^del \/f "([^"]+)" >nul 2>&1$/))) { exists.delete(m[1]); did.push(`del ${name(m[1])}`); continue }
    if ((m = line.match(/^start "" \/b "([^"]+)" \/d \/e:on \/v:off \/c call "([^"]+)" (.+)$/))) {
      if (m[1] !== `${sys}\\cmd.exe`) throw new Error(`relaunch not through ${sys}\\cmd.exe: ${raw}`)
      did.push(`relaunch ${name(m[2])} ${m[3]}`)
      relaunch = { args: m[3].split(' '), env: { ...vars }, files: [...exists], batDir }
      errorlevel = startFails ? 1 : 0
      continue
    }
    if ((m = line.match(/^start "" "([^"]+)"(.*)$/))) {
      did.push(`start ${name(m[1])}${m[2]}${vars[FUSE] !== undefined ? ` [${FUSE} still set]` : ''}`)
      continue
    }
    if ((m = line.match(/^exit \/b (\d+)$/))) { did.push(`exit ${m[1]}`); return result() }
    throw new Error(`walkBatch does not know: ${raw}`)
  }
  throw new Error('batch never ended')
}

const ID = '0123456789abcdef'
const BAT_DIR = 'C:\\cfg (x)'
const GO_FILE = `${BAT_DIR}\\updater-${ID}.go`
// The environment startUpdater hands the batch.
const updaterEnv = (newExe, curExe) => ({
  SystemRoot: 'C:\\Windows',
  [NEW_VAR]: newExe,
  [TARGET_VAR]: curExe,
  [STAGED_VAR]: `${curExe}.${ID}.hzmm-new`,
  [ID_VAR]: ID,
})

// The batch as HZMM starts it: the first cmd (no arguments, no fuse) hands
// over to the copy it relaunches, which does the work. go: whether the
// attempt's go file is there.
function runUpdater(batch, { newExe = PAREN_NEW, curExe = PAREN_CUR, go = true, startFails = false, ...workerOpts } = {}) {
  const first = walkBatch(batch, { env: updaterEnv(newExe, curExe), files: go ? [GO_FILE] : [], startFails })
  const worker = first.relaunch ? walkBatch(batch, { ...first.relaunch, ...workerOpts }) : null
  return { first: first.did, second: worker?.did ?? null, worker }
}

describe('assertSafeBatchPath', () => {
  it('accepts a valid absolute Windows path', () => {
    expect(() => assertSafeBatchPath('test', VALID_CUR)).not.toThrow()
  })

  it('accepts path with spaces (they are quoted in the batch)', () => {
    expect(() => assertSafeBatchPath('test', 'C:\\Program Files\\foo bar\\app.exe')).not.toThrow()
  })

  it('accepts parentheses (quoted, and the batch has no blocks they could close)', () => {
    expect(() => assertSafeBatchPath('test', PAREN_CUR)).not.toThrow()
  })

  const attacks = [
    { name: 'double quote injection', value: 'C:\\x\\"&calc&".exe' },
    { name: 'single quote', value: "C:\\x\\'.exe" },
    { name: 'carriage return', value: 'C:\\x\\a\rb.exe' },
    { name: 'line feed', value: 'C:\\x\\a\nb.exe' },
    { name: 'percent sign (variable expansion)', value: 'C:\\x\\%PATH%.exe' },
    { name: 'exclamation (delayed expansion)', value: 'C:\\x\\!VAR!.exe' },
    { name: 'caret escape', value: 'C:\\x\\a^b.exe' },
    { name: 'ampersand chain', value: 'C:\\x\\a&calc.exe' },
    { name: 'pipe', value: 'C:\\x\\a|b.exe' },
    { name: 'redirect <', value: 'C:\\x\\a<b.exe' },
    { name: 'redirect >', value: 'C:\\x\\a>b.exe' },
    { name: 'null byte', value: 'C:\\x\\a\0b.exe' },
  ]

  for (const a of attacks) {
    it(`rejects ${a.name}`, () => {
      expect(() => assertSafeBatchPath('test', a.value)).toThrow(/unsafe/i)
    })
  }

  it('rejects non-string', () => {
    expect(() => assertSafeBatchPath('test', null)).toThrow()
    expect(() => assertSafeBatchPath('test', 42)).toThrow()
    expect(() => assertSafeBatchPath('test', undefined)).toThrow()
  })

  it('rejects empty string', () => {
    expect(() => assertSafeBatchPath('test', '')).toThrow()
  })

  it('rejects relative path', () => {
    expect(() => assertSafeBatchPath('test', 'subdir\\app.exe')).toThrow(/absolute/i)
  })
})

describe('generateUpdaterBatch', () => {
  it('is the batch of task 3.1 word for word, with CRLF line endings', () => {
    const batch = generateUpdaterBatch()
    expect(batch).toBe(BATCH_3_1)
    expect(batch.replace(/\r\n/g, '')).not.toMatch(/[\r\n]/)
    expect(generateUpdaterBatch()).toBe(batch)
  })

  it('has no path of its own, no parentheses, no timeout; | only in the two waits', () => {
    const batch = generateUpdaterBatch()
    expect(batch).not.toMatch(/[A-Za-z]:\\/)
    expect(batch).not.toMatch(/[()]/)
    expect(batch).not.toMatch(/\btimeout\b/i)
    const lines = batch.split('\r\n')
    expect(lines.filter(l => l.includes('|'))).toEqual([WAIT_2S, WAIT_1S])
  })

  it('runs cmd, ping and waitfor only by their full path under %SystemRoot%\\System32, cmd with /e:on /v:off', () => {
    const lines = generateUpdaterBatch().split('\r\n')
    expect(lines.filter(l => /\bcmd(\.exe)?\b/i.test(l))).toEqual([
      String.raw`start "" /b "%SystemRoot%\System32\cmd.exe" /d /e:on /v:off /c call "%~f0" run`,
    ])
    for (const l of lines.filter(l => /ping|waitfor/i.test(l))) {
      expect(l, l).toMatch(/^"%SystemRoot%\\System32\\PING\.EXE" .* \|\| "%SystemRoot%\\System32\\waitfor\.exe" /)
    }
  })

  it('the first cmd only hands over: relaunches itself with "run" and exits 0, nothing else', () => {
    const { first, worker } = runUpdater(generateUpdaterBatch())
    expect(first).toEqual(['relaunch SELF run', 'exit 0'])
    // The worker gets the variables, the fuse, and runs in the batch's folder
    expect(worker.env[FUSE]).toBeUndefined() // cleared by the worker itself
    expect(walkBatch(generateUpdaterBatch(), { env: updaterEnv(PAREN_NEW, PAREN_CUR), files: [GO_FILE] }).relaunch.env)
      .toEqual({ ...updaterEnv(PAREN_NEW, PAREN_CUR), [FUSE]: '1' })
  })

  it('the first cmd exits 8 when the relaunch could not be started', () => {
    expect(runUpdater(generateUpdaterBatch(), { startFails: true }).first).toEqual(['relaunch SELF run', 'exit 8'])
  })

  it('a relaunched copy that lost its "run" argument stops with exit 9 instead of relaunching again', () => {
    const lost = walkBatch(generateUpdaterBatch(), { env: { ...updaterEnv(PAREN_NEW, PAREN_CUR), [FUSE]: '1' }, files: [GO_FILE] })
    expect(lost.did).toEqual(['exit 9'])
    expect(lost.relaunch).toBeNull()
  })

  it('replaced at once: reports, waits 2 s, moves the staged copy over, cleans up, starts the new version', () => {
    const { second, worker } = runUpdater(generateUpdaterBatch())
    expect(second).toEqual([
      'write READY', 'wait 2', 'move STAGED -> CUR',
      'del NEW', 'del GO', 'del READY', 'start CUR', 'del SELF', 'exit 0',
    ])
    expect(worker.files).toEqual([])
  })

  it('exe still locked at first: retries once a second, checking the go file before every move', () => {
    expect(runUpdater(generateUpdaterBatch(), { moveSucceedsOnAttempt: 4 }).second).toEqual([
      'write READY', 'wait 2',
      'move STAGED -> CUR', 'wait 1',
      'move STAGED -> CUR', 'wait 1',
      'move STAGED -> CUR', 'wait 1',
      'move STAGED -> CUR',
      'del NEW', 'del GO', 'del READY', 'start CUR', 'del SELF', 'exit 0',
    ])
  })

  it('the last of the 11 attempts can still succeed', () => {
    const did = runUpdater(generateUpdaterBatch(), { moveSucceedsOnAttempt: 11 }).second
    expect(did.filter(d => d.startsWith('move'))).toHaveLength(11)
    expect(did.slice(-6)).toEqual(['del NEW', 'del GO', 'del READY', 'start CUR', 'del SELF', 'exit 0'])
  })

  it('never replaced: 11 attempts over about 12 s; the failure record is written before the old version is started', () => {
    const { second, worker } = runUpdater(generateUpdaterBatch(), { moveSucceedsOnAttempt: Infinity })
    expect(second.filter(d => d.startsWith('move'))).toHaveLength(11)
    const waited = second.filter(d => d.startsWith('wait')).reduce((s, d) => s + Number(d.split(' ')[1]), 0)
    expect(waited).toBe(12)
    expect(second.slice(-7)).toEqual([
      'write FAILED-RECORD', 'del STAGED', 'del GO', 'del READY',
      `start CUR ${UPDATE_FAILED_FLAG}`, 'del SELF', 'exit 1',
    ])
    // The download stays for the next try; the record stays for the next start
    expect(second).not.toContain('del NEW')
    expect(worker.files).toEqual([`${BAT_DIR}\\update-failed.txt`])
  })

  it('no go file: the worker does nothing (no report, no wait, no move, no start) and exits 2', () => {
    expect(runUpdater(generateUpdaterBatch(), { go: false }).second).toEqual(['del READY', 'del SELF', 'exit 2'])
  })

  it('the go file taken back after the report: cancelled before the next move, nothing moved or started', () => {
    expect(runUpdater(generateUpdaterBatch(), { revokeGoAfterReady: true }).second).toEqual([
      'write READY', 'wait 2', 'del READY', 'del SELF', 'exit 2',
    ])
    // ...or between two retries
    const later = runUpdater(generateUpdaterBatch(), { moveSucceedsOnAttempt: Infinity, revokeGoAfterMoves: 2 }).second
    expect(later.filter(d => d.startsWith('move'))).toHaveLength(2)
    expect(later.slice(-3)).toEqual(['del READY', 'del SELF', 'exit 2'])
    expect(later.join('\n')).not.toMatch(/start|FAILED-RECORD|del STAGED/)
  })

  it('every end deletes the batch itself last, and stops there even if that delete fails', () => {
    const batch = generateUpdaterBatch()
    for (const opts of [{}, { moveSucceedsOnAttempt: Infinity }, { go: false }, { revokeGoAfterReady: true }]) {
      const did = runUpdater(batch, opts).second
      expect(did.at(-2), JSON.stringify(opts)).toBe('del SELF')
      expect(did.at(-1), JSON.stringify(opts)).toMatch(/^exit [012]$/)
      expect(did.filter(d => d.startsWith('start')).length, JSON.stringify(opts)).toBeLessThanOrEqual(1)
    }
  })

  it('the worker clears the fuse first, so the HZMM it starts can update again later', () => {
    const lines = generateUpdaterBatch().split('\r\n')
    expect(lines[lines.indexOf(':run') + 1]).toBe(`set ${FUSE}=`)
    for (const opts of [{}, { moveSucceedsOnAttempt: Infinity }]) {
      const { second, worker } = runUpdater(generateUpdaterBatch(), opts)
      expect(second.join('\n')).not.toContain('still set')
      expect(worker.env[FUSE]).toBeUndefined()
    }
  })

  it('paths with spaces, parentheses or Chinese / Korean names go through the variables as they are', () => {
    for (const [newExe, curExe] of [[PAREN_NEW, PAREN_CUR], [CJK_NEW, CJK_CUR], [KO_NEW, KO_CUR]]) {
      expect(runUpdater(generateUpdaterBatch(), { newExe, curExe }).second, curExe).toEqual([
        'write READY', 'wait 2', 'move STAGED -> CUR',
        'del NEW', 'del GO', 'del READY', 'start CUR', 'del SELF', 'exit 0',
      ])
    }
  })
})

describe('resolvePortableExePath', () => {
  const PORTABLE = 'C:\\Users\\user\\Downloads\\HZMM.Manager.exe'
  const RUNNING_TEMP = 'C:\\Users\\user\\AppData\\Local\\com.hzmm.mod-manager-updater\\app-1.3.8\\HZMM Manager.exe'

  it('returns PORTABLE_EXECUTABLE_FILE when set (portable build)', () => {
    expect(resolvePortableExePath({ PORTABLE_EXECUTABLE_FILE: PORTABLE }, RUNNING_TEMP)).toBe(PORTABLE)
  })

  it('falls back to running exe path when PORTABLE_EXECUTABLE_FILE is unset', () => {
    expect(resolvePortableExePath({}, RUNNING_TEMP)).toBe(RUNNING_TEMP)
  })

  it('ignores empty PORTABLE_EXECUTABLE_FILE', () => {
    expect(resolvePortableExePath({ PORTABLE_EXECUTABLE_FILE: '' }, RUNNING_TEMP)).toBe(RUNNING_TEMP)
  })
})

describe('names the updater harness depends on', () => {
  it('keeps the failed flag, makeExeWritable, generateUpdaterBatch and startUpdater', () => {
    expect(UPDATE_FAILED_FLAG).toBe('--hzmm-update-failed')
    expect(typeof makeExeWritable).toBe('function')
    expect(typeof generateUpdaterBatch).toBe('function')
    expect(typeof startUpdater).toBe('function')
  })
})

// Real files under the temp folder; the read-only attribute is a Windows thing.
describe('makeExeWritable', () => {
  let dir
  beforeEach(() => { dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hzmm-exe-writable-')) })
  afterEach(() => {
    vi.restoreAllMocks()
    for (const f of fs.readdirSync(dir)) { try { fs.chmodSync(path.join(dir, f), 0o666) } catch { /* gone */ } }
    fs.rmSync(dir, { recursive: true, force: true })
  })

  const exeFile = (name = 'HZMM Manager (1).exe') => {
    const p = path.join(dir, name)
    fs.writeFileSync(p, 'MZ old version')
    return p
  }

  it('a writable exe: false, nothing changed', () => {
    const exe = exeFile()
    expect(makeExeWritable(exe)).toBe(false)
    expect(canWrite(exe)).toBe(true)
    expect(fs.readFileSync(exe, 'utf8')).toBe('MZ old version')
  })

  it.skipIf(!onWindows)('a read-only exe: clears the attribute, returns true, content untouched', () => {
    const exe = exeFile()
    fs.chmodSync(exe, 0o444)
    expect(() => fs.accessSync(exe, fs.constants.W_OK)).toThrow(/EPERM/)
    expect(makeExeWritable(exe)).toBe(true)
    expect(() => fs.accessSync(exe, fs.constants.W_OK)).not.toThrow()
    expect(fs.readFileSync(exe, 'utf8')).toBe('MZ old version')
    // Done once: a second call has nothing left to clear
    expect(makeExeWritable(exe)).toBe(false)
  })

  it('a missing exe: throws', () => {
    expect(() => makeExeWritable(path.join(dir, 'gone.exe'))).toThrow(/ENOENT/)
  })

  it.skipIf(!onWindows)('the attribute cannot be cleared: throws that error', () => {
    const exe = exeFile()
    fs.chmodSync(exe, 0o444)
    vi.spyOn(fs, 'chmodSync').mockImplementation((p) => { throw epermError(p) })
    expect(() => makeExeWritable(exe)).toThrow(/EPERM: operation not permitted, chmod/)
  })
})

// ---------------------------------------------------------------------------
// Shared by the startUpdater and handler tests: a fake first cmd, and waiting
// on the real file system while the timers are fake.
// ---------------------------------------------------------------------------
function makeChild() {
  const child = new EventEmitter()
  child.pid = 4321
  child.exitCode = null
  child.signalCode = null
  child.kill = vi.fn(() => true)
  child.unref = vi.fn()
  return child
}
// As Node does it: exitCode is set before 'exit' is emitted.
const exitWith = (child, code) => { child.exitCode = code; child.emit('exit', code, null) }
// The fake timers leave setImmediate alone: each turn lets file I/O finish.
const tick = () => new Promise(r => setImmediate(r))
async function untilTrue(cond, what) {
  for (let i = 0; i < 5000; i++) {
    if (cond()) return
    await tick()
  }
  throw new Error(`never happened: ${what}`)
}
// The invoke's / promise's outcome without an unhandled rejection: the value or the error.
const outcome = (p) => p.then((v) => v ?? 'resolved', (e) => e)
// The attempt's files, from what was handed to spawn.
function attemptOf(call, workDir) {
  const env = call[2].env
  const id = env[ID_VAR]
  return {
    id,
    env,
    batPath: path.join(workDir, `updater-${id}.bat`),
    goPath: path.join(workDir, `updater-${id}.go`),
    readyPath: path.join(workDir, `updater-${id}.ready`),
    stagedPath: env[STAGED_VAR],
  }
}
// Records every file removal, whichever call the code uses.
function recordRemovals() {
  const removed = []
  const realRm = fs.rmSync
  const realUnlink = fs.unlinkSync
  vi.spyOn(fs, 'rmSync').mockImplementation((p, ...rest) => { removed.push(String(p)); return realRm.call(fs, p, ...rest) })
  vi.spyOn(fs, 'unlinkSync').mockImplementation((p, ...rest) => { removed.push(String(p)); return realUnlink.call(fs, p, ...rest) })
  return removed
}

describe('startUpdater', () => {
  const SYSROOT = 'D:\\test\\Windows'
  const HASH = 'hash-of-download'
  const savedSystemRoot = process.env.SystemRoot
  let root, workDir, newExe, curExe

  function setUp(workName, exeDirName) {
    workDir = path.join(root, workName)
    fs.mkdirSync(workDir, { recursive: true })
    newExe = path.join(workDir, 'hzmm-update.exe')
    fs.writeFileSync(newExe, 'MZ new version')
    curExe = path.join(root, exeDirName, 'HZMM Manager (1).exe')
    fs.mkdirSync(path.dirname(curExe), { recursive: true })
    fs.writeFileSync(curExe, 'MZ old version')
  }

  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] })
    root = fs.mkdtempSync(path.join(os.tmpdir(), 'hzmm-start-updater-'))
    setUp('config dir (x)', 'game tools (2)')
    process.env.SystemRoot = SYSROOT
    spawned.calls = []
    spawned.child = makeChild()
    log.lines = []
    Object.assign(verified, { hash: HASH, stagedHash: null, stagedHashError: null, hashed: [] })
  })

  afterEach(() => {
    vi.useRealTimers()
    vi.restoreAllMocks()
    if (savedSystemRoot === undefined) delete process.env.SystemRoot
    else process.env.SystemRoot = savedSystemRoot
    for (const name of [FUSE, NEW_VAR, 'hzmm_update_new', 'HZMM_UPDATE_OLD', 'HZMM_TEST_PASSED_DOWN']) delete process.env[name]
    Object.assign(verified, { stagedHash: null, stagedHashError: null })
    fs.rmSync(root, { recursive: true, force: true })
  })

  const start = () => outcome(startUpdater({ newExePath: newExe, currentExePath: curExe, workDir, expectedHash: HASH }))
  const started = () => untilTrue(() => spawned.calls.length === 1, 'spawn')
  // The worker reporting in: its ready file, seen at the next 50 ms look.
  const report = (a) => { fs.writeFileSync(a.readyPath, 'ready'); vi.advanceTimersByTime(50) }
  const stagedLeft = () => fs.readdirSync(path.dirname(curExe)).filter(n => n.endsWith('.hzmm-new'))
  const attemptFilesLeft = () => fs.readdirSync(workDir).filter(n => /^updater-/.test(n))

  it('stages the new version beside the exe, writes the go file and the batch, starts cmd, resolves once the worker reports', async () => {
    const p = start()
    await started()
    const a = attemptOf(spawned.calls[0], workDir)
    expect(a.id).toMatch(/^[0-9a-f]{16}$/)
    expect(a.stagedPath).toBe(`${curExe}.${a.id}.hzmm-new`)
    expect(fs.readFileSync(a.stagedPath, 'utf8')).toBe('MZ new version')
    // The copy that will become the exe is the file that was hashed, not the download
    expect(verified.hashed).toEqual([a.stagedPath])
    expect(fs.existsSync(a.goPath)).toBe(true)
    expect(fs.readFileSync(a.batPath, 'utf8')).toBe(generateUpdaterBatch())

    const [file, args, options] = spawned.calls[0]
    expect(file).toBe(path.join(SYSROOT, 'System32', 'cmd.exe'))
    expect(args).toEqual(['/d', '/e:on', '/v:off', '/s', '/c', `""${a.batPath}""`])
    expect(options.windowsVerbatimArguments).toBe(true)
    expect(options.windowsHide).toBe(true)
    expect(options.stdio).toBe('ignore')
    expect(options.detached ?? false).toBe(false)
    expect(spawned.child.unref).not.toHaveBeenCalled()

    // No report yet: still waiting
    vi.advanceTimersByTime(5000)
    let settled = false
    p.then(() => { settled = true })
    await tick()
    expect(settled).toBe(false)

    report(a)
    expect(await p).toEqual({ id: a.id, batPath: a.batPath, stagedPath: a.stagedPath })
    // The report is taken; what the worker still needs stays
    expect(fs.existsSync(a.readyPath)).toBe(false)
    expect(fs.existsSync(a.goPath)).toBe(true)
    expect(fs.existsSync(a.batPath)).toBe(true)
    expect(fs.existsSync(a.stagedPath)).toBe(true)
    expect(spawned.child.kill).not.toHaveBeenCalled()
  })

  it('hands down four HZMM_UPDATE_* variables, no fuse and no stale HZMM_UPDATE_*, the rest of the environment as it is', async () => {
    process.env[FUSE] = '1'
    process.env.HZMM_UPDATE_OLD = 'stale'
    process.env.HZMM_TEST_PASSED_DOWN = 'yes'
    const p = start()
    await started()
    const a = attemptOf(spawned.calls[0], workDir)
    const { env } = spawned.calls[0][2]
    expect(env).not.toBe(process.env)
    expect(Object.keys(env).filter(k => k.toUpperCase() === FUSE)).toEqual([])
    expect(Object.keys(env).filter(k => k.toUpperCase().startsWith('HZMM_UPDATE_')).sort())
      .toEqual([ID_VAR, NEW_VAR, STAGED_VAR, TARGET_VAR])
    expect(env[NEW_VAR]).toBe(newExe)
    expect(env[TARGET_VAR]).toBe(curExe)
    expect(env[STAGED_VAR]).toBe(a.stagedPath)
    expect(env[ID_VAR]).toBe(a.id)
    expect(env.HZMM_TEST_PASSED_DOWN).toBe('yes')
    expect(Object.entries(env).filter(([k]) => k.toUpperCase() === 'SYSTEMROOT').map(([, v]) => v)).toEqual([SYSROOT])
    expect(process.env[FUSE]).toBe('1') // this process keeps its own
    report(a)
    expect(await p).toMatchObject({ id: a.id })
  })

  it.skipIf(!onWindows)('...a stale variable in another case is dropped too (cmd reads names either way)', async () => {
    process.env.hzmm_update_new = 'C:\\stale\\hzmm-update.exe'
    const p = start()
    await started()
    const a = attemptOf(spawned.calls[0], workDir)
    const { env } = spawned.calls[0][2]
    expect(Object.keys(env).filter(k => k.toUpperCase() === NEW_VAR)).toEqual([NEW_VAR])
    expect(env[NEW_VAR]).toBe(newExe)
    report(a)
    await p
  })

  it('cmd.exe from windir, or C:\\Windows, when there is no SystemRoot', async () => {
    delete process.env.SystemRoot
    const savedWindir = process.env.windir
    process.env.windir = 'E:\\Win'
    try {
      const p = start()
      await started()
      expect(spawned.calls[0][0]).toBe(path.join('E:\\Win', 'System32', 'cmd.exe'))
      report(attemptOf(spawned.calls[0], workDir))
      await p
      delete process.env.windir
      spawned.calls = []
      spawned.child = makeChild()
      const q = start()
      await started()
      expect(spawned.calls[0][0]).toBe(path.join('C:\\Windows', 'System32', 'cmd.exe'))
      report(attemptOf(spawned.calls[0], workDir))
      await q
    } finally {
      if (savedWindir === undefined) delete process.env.windir
      else process.env.windir = savedWindir
    }
  })

  it('Chinese folders: staged and handed down as they are', async () => {
    setUp('設定 資料夾', '遊戲 (2)')
    const p = start()
    await started()
    const a = attemptOf(spawned.calls[0], workDir)
    expect(a.env[NEW_VAR]).toBe(newExe)
    expect(a.env[TARGET_VAR]).toBe(curExe)
    expect(fs.readFileSync(a.stagedPath, 'utf8')).toBe('MZ new version')
    expect(spawned.calls[0][1].at(-1)).toBe(`""${a.batPath}""`)
    report(a)
    expect(await p).toMatchObject({ id: a.id, stagedPath: `${curExe}.${a.id}.hzmm-new` })
  })

  it('the new version cannot be placed beside the exe: UPDATE_EXE_NOT_WRITABLE, nothing started, nothing left behind', async () => {
    vi.spyOn(fs.promises, 'copyFile').mockImplementation(async (src, dst) => {
      fs.writeFileSync(dst, 'MZ ne') // a partial copy
      throw Object.assign(new Error(`EACCES: permission denied, copyfile '${src}' -> '${dst}'`), { code: 'EACCES' })
    })
    const err = await start()
    expect(err.message).toMatch(/^UPDATE_EXE_NOT_WRITABLE: Cannot place the new version beside the current executable: EACCES/)
    expect(spawned.calls).toEqual([])
    expect(stagedLeft()).toEqual([])
    expect(attemptFilesLeft()).toEqual([])
    expect(fs.readFileSync(curExe, 'utf8')).toBe('MZ old version')
  })

  it('the copy beside the exe is not the bytes that were verified: UPDATE_EXE_NOT_WRITABLE, nothing started, nothing left behind', async () => {
    verified.stagedHash = 'hash-of-something-else'
    const err = await start()
    expect(err.message).toBe('UPDATE_EXE_NOT_WRITABLE: Cannot place the new version beside the current executable: the copy does not match the verified download')
    expect(verified.hashed).toHaveLength(1)
    expect(verified.hashed[0]).toMatch(/\.hzmm-new$/)
    expect(spawned.calls).toEqual([])
    expect(stagedLeft()).toEqual([])
    expect(attemptFilesLeft()).toEqual([])
    expect(fs.readFileSync(curExe, 'utf8')).toBe('MZ old version')
    expect(fs.readFileSync(newExe, 'utf8')).toBe('MZ new version') // the download stays for another try
  })

  it('the copy cannot be read back to check it: UPDATE_EXE_NOT_WRITABLE with the reason, nothing started, nothing left behind', async () => {
    verified.stagedHashError = Object.assign(new Error('EIO: i/o error, read'), { code: 'EIO' })
    const err = await start()
    expect(err.message).toBe('UPDATE_EXE_NOT_WRITABLE: Cannot place the new version beside the current executable: EIO: i/o error, read')
    expect(spawned.calls).toEqual([])
    expect(stagedLeft()).toEqual([])
    expect(attemptFilesLeft()).toEqual([])
  })

  it('an unsafe path, whichever it is: refused before any file is touched', async () => {
    const before = () => [stagedLeft(), attemptFilesLeft()]
    const cases = [
      [{ newExePath: newExe, currentExePath: curExe, workDir: path.join(root, 'cfg & co') }, /^batPath: .*unsafe/],
      [{ newExePath: 'C:\\x\\a&b.exe', currentExePath: curExe, workDir }, /^newExePath: .*unsafe/],
      [{ newExePath: newExe, currentExePath: 'C:\\x\\Bob\'s\\HZMM.exe', workDir }, /^currentExePath: .*unsafe/],
    ]
    for (const [opts, re] of cases) {
      const err = await outcome(startUpdater({ ...opts, expectedHash: HASH }))
      expect(err.message).toMatch(re)
    }
    expect(spawned.calls).toEqual([])
    expect(before()).toEqual([[], []])
    expect(verified.hashed).toEqual([])
  })

  for (const [what, fail, reason] of [
    ['the first cmd exits 8 (its start failed)', (c) => exitWith(c, 8), /^UPDATE_START_FAILED: .*\b8\b/],
    ['the first cmd exits 9 (the fuse)', (c) => exitWith(c, 9), /^UPDATE_START_FAILED: .*\b9\b/],
    ['cmd cannot start (error event)', (c) => { c.pid = undefined; c.emit('error', new Error('spawn cmd.exe ENOENT')) }, /^UPDATE_START_FAILED: .*spawn cmd\.exe ENOENT/],
  ]) {
    it(`${what}: UPDATE_START_FAILED; the go file is removed first, then the staged copy and the batch`, async () => {
      const p = start()
      await started()
      const a = attemptOf(spawned.calls[0], workDir)
      const removed = recordRemovals()
      fail(spawned.child)
      const err = await p
      expect(err.message).toMatch(reason)
      expect(removed[0]).toBe(a.goPath)
      expect(removed).toEqual(expect.arrayContaining([a.stagedPath, a.batPath]))
      expect(spawned.child.kill).not.toHaveBeenCalled() // nothing left running
      expect(stagedLeft()).toEqual([])
      expect(attemptFilesLeft()).toEqual([])
    })
  }

  it('no report within 10 s: the go file is taken back before the live cmd is killed, then everything is cleaned up', async () => {
    const p = start()
    await started()
    const a = attemptOf(spawned.calls[0], workDir)
    let goAtKill = null
    spawned.child.kill.mockImplementation(() => { goAtKill = fs.existsSync(a.goPath); return true })
    vi.advanceTimersByTime(9900)
    await tick()
    expect(spawned.child.kill).not.toHaveBeenCalled()
    vi.advanceTimersByTime(100)
    const err = await p
    expect(err.message).toMatch(/^UPDATE_START_FAILED: .*timed out/)
    expect(spawned.child.kill).toHaveBeenCalledTimes(1)
    expect(goAtKill).toBe(false)
    expect(stagedLeft()).toEqual([])
    expect(attemptFilesLeft()).toEqual([])
  })

  it('a report written after the last 50 ms look but before the 10 s limit still counts', async () => {
    const p = start()
    await started()
    const a = attemptOf(spawned.calls[0], workDir)
    vi.advanceTimersByTime(9990) // the last look before the limit was at 9950
    await tick()
    fs.writeFileSync(a.readyPath, 'ready')
    // At 10 s the limit comes up before the look due at the same moment
    vi.advanceTimersByTime(10)
    expect(await p).toEqual({ id: a.id, batPath: a.batPath, stagedPath: a.stagedPath })
    expect(spawned.child.kill).not.toHaveBeenCalled()
    expect(fs.existsSync(a.goPath)).toBe(true)
    expect(fs.existsSync(a.stagedPath)).toBe(true)
  })

  it('the first cmd exits 0 before the worker reports: still waits, and succeeds on the report', async () => {
    const p = start()
    await started()
    const a = attemptOf(spawned.calls[0], workDir)
    exitWith(spawned.child, 0)
    vi.advanceTimersByTime(3000)
    let settled = false
    p.then(() => { settled = true })
    await tick()
    expect(settled).toBe(false)
    report(a)
    expect(await p).toMatchObject({ id: a.id })
  })

  it('the first cmd exits 0 and the worker never reports: fails at 10 s, nothing to kill', async () => {
    const p = start()
    await started()
    exitWith(spawned.child, 0)
    vi.advanceTimersByTime(10000)
    const err = await p
    expect(err.message).toMatch(/^UPDATE_START_FAILED: .*timed out/)
    expect(spawned.child.kill).not.toHaveBeenCalled()
    expect(stagedLeft()).toEqual([])
    expect(attemptFilesLeft()).toEqual([])
  })

  it('two attempts get different ids and files of their own', async () => {
    const p = start()
    await started()
    const a = attemptOf(spawned.calls[0], workDir)
    report(a)
    await p
    spawned.child = makeChild()
    const q = start()
    await untilTrue(() => spawned.calls.length === 2, 'second spawn')
    const b = attemptOf(spawned.calls[1], workDir)
    report(b)
    await q
    expect(b.id).not.toBe(a.id)
    for (const key of ['batPath', 'goPath', 'stagedPath']) expect(b[key]).not.toBe(a[key])
    // Both attempts' files are there, side by side
    expect(fs.existsSync(a.goPath) && fs.existsSync(b.goPath)).toBe(true)
    expect(stagedLeft().sort()).toEqual([path.basename(a.stagedPath), path.basename(b.stagedPath)].sort())
  })
})

describe('app-update:install', () => {
  let root, exe, update, win, sent

  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] })
    root = fs.mkdtempSync(path.join(os.tmpdir(), 'hzmm-app-update-'))
    store.dir = path.join(root, 'config dir (x)')
    fs.mkdirSync(store.dir, { recursive: true })
    update = path.join(store.dir, 'hzmm-update.exe')
    fs.writeFileSync(update, 'MZ new version')
    exe = path.join(root, 'HZMM Manager (1).exe')
    fs.writeFileSync(exe, 'MZ old version')
    verified.record = { path: update, hash: 'hash-of-download' }
    Object.assign(verified, { hash: 'hash-of-download', stagedHash: null, stagedHashError: null, hashed: [] })
    process.env.PORTABLE_EXECUTABLE_FILE = exe
    log.lines = []
    spawned.calls = []
    spawned.child = makeChild()
    quits.count = 0
    sent = []
    win = { isDestroyed: () => false, webContents: { send: (...a) => sent.push(a) } }
    handlers.clear()
    // A fresh registration per test: a fresh "install in flight" guard.
    registerAppUpdateIpc(win)
  })

  afterEach(() => {
    vi.useRealTimers()
    vi.restoreAllMocks()
    delete process.env.PORTABLE_EXECUTABLE_FILE
    try { fs.chmodSync(exe, 0o666) } catch { /* gone */ }
    fs.rmSync(root, { recursive: true, force: true })
  })

  const install = () => outcome(handlers.get('app-update:install')())
  const started = (n = 1) => untilTrue(() => spawned.calls.length === n, 'spawn')
  const report = (a) => { fs.writeFileSync(a.readyPath, 'ready'); vi.advanceTimersByTime(50) }
  // An install whose worker reports as soon as cmd is started.
  async function installAndReport(n = 1) {
    const p = install()
    await started(n)
    report(attemptOf(spawned.calls[n - 1], store.dir))
    return p
  }

  it('a writable exe: starts the updater in the config folder, and quits only after the worker has reported', async () => {
    const p = install()
    await started()
    const a = attemptOf(spawned.calls[0], store.dir)
    expect(a.env[NEW_VAR]).toBe(update)
    expect(a.env[TARGET_VAR]).toBe(exe)
    expect(fs.readFileSync(a.stagedPath, 'utf8')).toBe('MZ new version')
    expect(fs.readFileSync(a.batPath, 'utf8')).toBe(generateUpdaterBatch())
    // Hashed twice: the download before anything else, then the copy that becomes the exe
    expect(verified.hashed).toEqual([update, a.stagedPath])

    // Before the report: no quit, and the invoke is still waiting
    vi.advanceTimersByTime(9000)
    await tick()
    expect(quits.count).toBe(0)
    let settled = false
    p.then(() => { settled = true })
    await tick()
    expect(settled).toBe(false)

    report(a)
    expect(await p).toBe('resolved')
    vi.advanceTimersByTime(200)
    expect(quits.count).toBe(1)
    vi.advanceTimersByTime(30000)
    expect(spawned.child.kill).not.toHaveBeenCalled()
    expect(infos()).toEqual([
      `Update script created: ${a.batPath}`,
      `Replacing: ${exe}`,
      'Update script handed over; quitting',
    ])
    expect(errors()).toEqual([])
  })

  it.skipIf(!onWindows)('a read-only exe: clears the attribute and logs it, then updates as usual', async () => {
    fs.chmodSync(exe, 0o444)
    expect(canWrite(exe)).toBe(false)
    expect(await installAndReport()).toBe('resolved')
    expect(canWrite(exe)).toBe(true)
    expect(fs.readFileSync(exe, 'utf8')).toBe('MZ old version')
    expect(infos()[0]).toBe(`Cleared the read-only attribute of ${exe}`)
    expect(errors()).toEqual([])
    vi.advanceTimersByTime(200)
    expect(quits.count).toBe(1)
  })

  it.skipIf(!onWindows)('an exe that cannot be made writable: UPDATE_EXE_NOT_WRITABLE, one error line, nothing started, can be tried again', async () => {
    fs.chmodSync(exe, 0o444)
    const chmod = vi.spyOn(fs, 'chmodSync').mockImplementation((p) => { throw epermError(p) })

    const err = await install()
    expect(err.message).toMatch(/^UPDATE_EXE_NOT_WRITABLE: Cannot write to current executable: EPERM: operation not permitted/)
    expect(errors()).toHaveLength(1)
    expect(errors()[0]).toContain(err.message)
    expect(spawned.calls).toEqual([])
    expect(fs.readdirSync(store.dir).filter(n => n.startsWith('updater'))).toEqual([])
    vi.advanceTimersByTime(2000)
    expect(quits.count).toBe(0)

    // Not stuck "in progress": the same failure again, then a working retry
    expect((await install()).message).toMatch(/^UPDATE_EXE_NOT_WRITABLE/)
    expect(errors()).toHaveLength(2)
    chmod.mockRestore()
    expect(await installAndReport()).toBe('resolved')
    vi.advanceTimersByTime(200)
    expect(quits.count).toBe(1)
  })

  it('the new version cannot be placed beside the exe: UPDATE_EXE_NOT_WRITABLE, one error line, no quit', async () => {
    vi.spyOn(fs.promises, 'copyFile').mockRejectedValue(Object.assign(new Error('EPERM: operation not permitted, copyfile'), { code: 'EPERM' }))
    const err = await install()
    expect(err.message).toMatch(/^UPDATE_EXE_NOT_WRITABLE: Cannot place the new version beside the current executable/)
    expect(errors()).toEqual([`Update install failed: ${err.message}`])
    expect(spawned.calls).toEqual([])
    vi.advanceTimersByTime(30000)
    expect(quits.count).toBe(0)
  })

  it('the copy beside the exe is not the verified download: UPDATE_EXE_NOT_WRITABLE, one error line, no quit, can be tried again', async () => {
    verified.stagedHash = 'hash-of-something-else'
    const err = await install()
    expect(err.message).toBe('UPDATE_EXE_NOT_WRITABLE: Cannot place the new version beside the current executable: the copy does not match the verified download')
    expect(errors()).toEqual([`Update install failed: ${err.message}`])
    expect(spawned.calls).toEqual([])
    expect(fs.readdirSync(root).filter(n => n.endsWith('.hzmm-new'))).toEqual([])
    expect(fs.readFileSync(exe, 'utf8')).toBe('MZ old version')
    expect(fs.existsSync(update)).toBe(true) // the download stays
    vi.advanceTimersByTime(30000)
    expect(quits.count).toBe(0)

    verified.stagedHash = null
    expect(await installAndReport()).toBe('resolved')
    vi.advanceTimersByTime(200)
    expect(quits.count).toBe(1)
  })

  it('no downloaded update: one error line, nothing started', async () => {
    fs.unlinkSync(update)
    expect((await install()).message).toMatch(/Update file not found/)
    expect(errors()).toHaveLength(1)
    expect(errors()[0]).toContain('Update file not found')
    expect(spawned.calls).toEqual([])
  })

  it('the update changed since its download: one error line, nothing started', async () => {
    verified.hash = 'something-else'
    expect((await install()).message).toMatch(/re-verification/)
    expect(errors()).toHaveLength(1)
    expect(errors()[0]).toContain('re-verification')
    expect(spawned.calls).toEqual([])
  })

  it('an exe path the batch cannot take: one error line naming it, the exe left alone, nothing written', async () => {
    process.env.PORTABLE_EXECUTABLE_FILE = path.join(root, 'HZMM & Co.exe')
    fs.writeFileSync(process.env.PORTABLE_EXECUTABLE_FILE, 'MZ old version')
    const chmod = vi.spyOn(fs, 'chmodSync')
    expect((await install()).message).toMatch(/^currentExePath: .*unsafe/)
    expect(errors()).toHaveLength(1)
    expect(errors()[0]).toContain('currentExePath')
    expect(chmod).not.toHaveBeenCalled()
    expect(fs.readdirSync(store.dir).filter(n => n.startsWith('updater'))).toEqual([])
    expect(spawned.calls).toEqual([])
  })

  it('a config folder the batch cannot take: refused, one error line, nothing written', async () => {
    store.dir = path.join(root, 'cfg & co')
    fs.mkdirSync(store.dir, { recursive: true })
    update = path.join(store.dir, 'hzmm-update.exe')
    fs.writeFileSync(update, 'MZ new version')
    verified.record = { path: update, hash: 'hash-of-download' }
    expect((await install()).message).toMatch(/unsafe/)
    expect(errors()).toHaveLength(1)
    expect(fs.readdirSync(store.dir)).toEqual(['hzmm-update.exe'])
    expect(spawned.calls).toEqual([])
  })

  it('the first cmd exits 9 (the fuse): UPDATE_START_FAILED with the code, no quit, one error line, can be tried again', async () => {
    const p = install()
    await started()
    exitWith(spawned.child, 9)
    const err = await p
    expect(err.message).toMatch(/^UPDATE_START_FAILED: .*\b9\b/)
    vi.advanceTimersByTime(30000)
    expect(quits.count).toBe(0)
    expect(errors()).toEqual([`Update install failed: ${err.message}`])

    spawned.child = makeChild()
    expect(await installAndReport(2)).toBe('resolved')
    vi.advanceTimersByTime(200)
    expect(quits.count).toBe(1)
  })

  it('cmd fails to start (error event): UPDATE_START_FAILED, the window hears it too, no quit, can be tried again', async () => {
    const p = install()
    await started()
    spawned.child.pid = undefined // never started
    spawned.child.emit('error', new Error('spawn cmd.exe ENOENT'))
    const err = await p
    expect(err.message).toMatch(/^UPDATE_START_FAILED: .*spawn cmd\.exe ENOENT/)
    vi.advanceTimersByTime(30000)
    expect(quits.count).toBe(0)
    expect(errors()).toEqual([`Update install failed: ${err.message}`])
    // The window's install-failed listener (kept in the contract) hears the same
    expect(sent).toEqual([['app-update:install-failed', err.message]])

    spawned.child = makeChild()
    expect(await installAndReport(2)).toBe('resolved')
  })

  it('no report within 10 s: the attempt is called off, UPDATE_START_FAILED (timed out), no quit, can be tried again', async () => {
    const p = install()
    await started()
    const a = attemptOf(spawned.calls[0], store.dir)
    vi.advanceTimersByTime(10000)
    const err = await p
    expect(err.message).toMatch(/^UPDATE_START_FAILED: .*timed out/)
    expect(spawned.child.kill).toHaveBeenCalledTimes(1)
    expect(fs.existsSync(a.goPath)).toBe(false)
    expect(fs.existsSync(a.stagedPath)).toBe(false)
    vi.advanceTimersByTime(30000)
    expect(quits.count).toBe(0)
    expect(errors()).toEqual([`Update install failed: ${err.message}`])
    expect(sent).toEqual([])

    spawned.child = makeChild()
    expect(await installAndReport(2)).toBe('resolved')
  })

  it('Chinese folders on both paths: started with them as they are', async () => {
    store.dir = path.join(root, '設定 資料夾')
    fs.mkdirSync(store.dir, { recursive: true })
    update = path.join(store.dir, 'hzmm-update.exe')
    fs.writeFileSync(update, 'MZ new version')
    exe = path.join(root, '遊戲 (2)', 'HZMM Manager (1).exe')
    fs.mkdirSync(path.dirname(exe), { recursive: true })
    fs.writeFileSync(exe, 'MZ old version')
    verified.record = { path: update, hash: 'hash-of-download' }
    process.env.PORTABLE_EXECUTABLE_FILE = exe
    expect(await installAndReport()).toBe('resolved')
    const a = attemptOf(spawned.calls[0], store.dir)
    expect(a.env[NEW_VAR]).toBe(update)
    expect(a.env[TARGET_VAR]).toBe(exe)
    expect(errors()).toEqual([])
  })
})

describe('the last update did not go in (noteUpdateFailedLaunch)', () => {
  let workDir
  beforeEach(() => {
    workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hzmm-update-failed-'))
    log.lines = []
    store.values.clear()
    store.failSet = false
    handlers.clear()
    registerAppUpdateIpc(null)
  })
  afterEach(() => {
    vi.restoreAllMocks()
    store.values.clear()
    store.failSet = false
    fs.rmSync(workDir, { recursive: true, force: true })
  })

  const take = () => handlers.get('app-update:take-install-failure')()
  const record = () => path.join(workDir, 'update-failed.txt')
  const EXE = 'C:\\Games\\HZMM Manager (1).exe'
  // The record stays whatever removes it (held open by another program, say).
  const recordCannotBeRemoved = () => {
    const realRm = fs.rmSync
    return vi.spyOn(fs, 'rmSync').mockImplementation((p, ...rest) => {
      if (String(p) === record()) throw Object.assign(new Error(`EBUSY: resource busy or locked, rm '${p}'`), { code: 'EBUSY' })
      return realRm.call(fs, p, ...rest)
    })
  }
  const writeRecord = (time) => { fs.writeFileSync(record(), 'failed\r\n'); fs.utimesSync(record(), time, time) }

  for (const [what, argv, withRecord] of [
    ['the flag alone', [EXE, UPDATE_FAILED_FLAG], false],
    ['the failure record alone', [EXE], true],
    ['both', [EXE, UPDATE_FAILED_FLAG], true],
  ]) {
    it(`${what}: one error line, the failure there to take once, the record removed`, () => {
      if (withRecord) fs.writeFileSync(record(), 'failed\r\n')
      noteUpdateFailedLaunch(argv, workDir)
      expect(errors()).toHaveLength(1)
      expect(errors()[0]).toMatch(/not installed/i)
      expect(take()).toMatch(/^UPDATE_COPY_FAILED/)
      expect(take()).toBeNull()
      expect(fs.existsSync(record())).toBe(false)
    })
  }

  it('neither: nothing logged, nothing to take', () => {
    noteUpdateFailedLaunch([EXE], workDir)
    noteUpdateFailedLaunch([EXE, 'nxm://humanitz/mods/62/files/368'], workDir)
    expect(errors()).toEqual([])
    expect(take()).toBeNull()
    expect(take()).toBeNull()
  })

  it('a config folder that is not there: only the flag counts, no error', () => {
    const gone = path.join(workDir, 'gone')
    expect(() => noteUpdateFailedLaunch([EXE], gone)).not.toThrow()
    expect(take()).toBeNull()
    noteUpdateFailedLaunch([EXE, UPDATE_FAILED_FLAG], gone)
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)
  })

  it('a folder of the record\'s name is not a record: nothing logged, nothing to take, the folder left alone', () => {
    fs.mkdirSync(record())
    fs.writeFileSync(path.join(record(), 'kept.txt'), 'x')
    noteUpdateFailedLaunch([EXE], workDir)
    expect(errors()).toEqual([])
    expect(take()).toBeNull()
    expect(fs.readdirSync(record())).toEqual(['kept.txt'])
    // The flag still counts on its own
    noteUpdateFailedLaunch([EXE, UPDATE_FAILED_FLAG], workDir)
    expect(errors()).toHaveLength(1)
    expect(errors()[0]).toContain('started with the failure flag')
    expect(errors()[0]).not.toContain('record')
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)
    expect(fs.readdirSync(record())).toEqual(['kept.txt'])
  })

  it('a record that cannot be removed: told once, not again on later starts, and it goes once it can', () => {
    const T1 = new Date('2026-12-01T10:00:00.500Z')
    writeRecord(T1)
    const rm = recordCannotBeRemoved()

    noteUpdateFailedLaunch([EXE], workDir)
    expect(errors()).toHaveLength(1)
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)
    expect(fs.existsSync(record())).toBe(true)
    expect(store.values.get('updateFailureNotedAt')).toBe(fs.statSync(record()).mtimeMs)

    // The next starts: the same record, still stuck
    noteUpdateFailedLaunch([EXE], workDir)
    noteUpdateFailedLaunch([EXE], workDir)
    expect(errors()).toHaveLength(1)
    expect(take()).toBeNull()

    // Once nothing holds it any more, a later start clears it away without a word
    rm.mockRestore()
    noteUpdateFailedLaunch([EXE], workDir)
    expect(errors()).toHaveLength(1)
    expect(take()).toBeNull()
    expect(fs.existsSync(record())).toBe(false)
  })

  it('...a later failure writes the record again: told again', () => {
    writeRecord(new Date('2026-12-01T10:00:00.500Z'))
    recordCannotBeRemoved()
    noteUpdateFailedLaunch([EXE], workDir)
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)

    writeRecord(new Date('2026-12-01T10:07:30.250Z'))
    noteUpdateFailedLaunch([EXE], workDir)
    expect(errors()).toHaveLength(2)
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)
    expect(store.values.get('updateFailureNotedAt')).toBe(fs.statSync(record()).mtimeMs)
  })

  it('...started with the flag while that record is still stuck: told (the flag is a failure of its own)', () => {
    writeRecord(new Date('2026-12-01T10:00:00.500Z'))
    recordCannotBeRemoved()
    noteUpdateFailedLaunch([EXE], workDir)
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)

    noteUpdateFailedLaunch([EXE, UPDATE_FAILED_FLAG], workDir)
    expect(errors()).toHaveLength(2)
    expect(errors()[1]).toContain('started with the failure flag')
    expect(errors()[1]).not.toContain('record')
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)
  })

  it('...the app closed before the window took the notice: the record is not used up, the next start still tells the player', () => {
    writeRecord(new Date('2026-12-01T10:00:00.500Z'))
    recordCannotBeRemoved()
    noteUpdateFailedLaunch([EXE], workDir)
    // No take: this start never got as far as showing it
    expect(store.values.has('updateFailureNotedAt')).toBe(false)

    noteUpdateFailedLaunch([EXE], workDir)
    expect(errors()).toHaveLength(2)
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)
    expect(store.values.get('updateFailureNotedAt')).toBe(fs.statSync(record()).mtimeMs)
    // ...and from then on it is not told again
    noteUpdateFailedLaunch([EXE], workDir)
    expect(errors()).toHaveLength(2)
    expect(take()).toBeNull()
  })

  it('...and the settings cannot be saved either: no error, the player is told, and told again next time', () => {
    writeRecord(new Date('2026-12-01T10:00:00.500Z'))
    recordCannotBeRemoved()
    store.failSet = true
    expect(() => noteUpdateFailedLaunch([EXE], workDir)).not.toThrow()
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)
    expect(() => noteUpdateFailedLaunch([EXE], workDir)).not.toThrow()
    expect(errors()).toHaveLength(2)
    expect(take()).toMatch(/^UPDATE_COPY_FAILED/)
  })
})

describe('cleanupUpdaterLeftovers', () => {
  let root, workDir, exe
  const OLD = (Date.now() - 11 * 60 * 1000) / 1000
  const RECENT = (Date.now() - 9 * 60 * 1000) / 1000

  beforeEach(() => {
    root = fs.mkdtempSync(path.join(os.tmpdir(), 'hzmm-updater-leftovers-'))
    workDir = path.join(root, 'config')
    fs.mkdirSync(workDir)
    exe = path.join(root, 'game tools (2)', 'HZMM Manager (1).exe')
    fs.mkdirSync(path.dirname(exe))
    fs.writeFileSync(exe, 'MZ')
  })
  afterEach(() => { fs.rmSync(root, { recursive: true, force: true }) })

  const put = (file, time) => { fs.writeFileSync(file, 'x'); fs.utimesSync(file, time, time); return file }
  const left = (dir) => fs.readdirSync(dir).sort()

  it('removes what an attempt left more than 10 minutes ago, keeps the recent ones and everything else', () => {
    for (const ext of ['bat', 'go', 'ready']) {
      put(path.join(workDir, `updater-aaaaaaaaaaaaaaaa.${ext}`), OLD)
      put(path.join(workDir, `updater-bbbbbbbbbbbbbbbb.${ext}`), RECENT)
    }
    put(path.join(workDir, 'updater.bat'), OLD) // the fixed name earlier versions used
    put(path.join(workDir, 'hzmm-update.exe'), OLD)
    put(path.join(workDir, 'update-failed.txt'), OLD)
    put(path.join(workDir, 'config.json'), OLD)
    put(`${exe}.aaaaaaaaaaaaaaaa.hzmm-new`, OLD)
    put(`${exe}.bbbbbbbbbbbbbbbb.hzmm-new`, RECENT)
    put(path.join(path.dirname(exe), 'Other.exe.aaaaaaaaaaaaaaaa.hzmm-new'), OLD)
    put(path.join(path.dirname(exe), 'notes.txt'), OLD)

    cleanupUpdaterLeftovers(workDir, exe)

    expect(left(workDir)).toEqual([
      'config.json', 'hzmm-update.exe', 'update-failed.txt',
      'updater-bbbbbbbbbbbbbbbb.bat', 'updater-bbbbbbbbbbbbbbbb.go', 'updater-bbbbbbbbbbbbbbbb.ready',
    ])
    expect(left(path.dirname(exe))).toEqual([
      'HZMM Manager (1).exe', 'HZMM Manager (1).exe.bbbbbbbbbbbbbbbb.hzmm-new',
      'Other.exe.aaaaaaaaaaaaaaaa.hzmm-new', 'notes.txt',
    ])
  })

  it('only names an attempt makes (a 16-digit hex id): anything that just looks alike stays, however old', () => {
    const exeDir = path.dirname(exe)
    const lookalikes = [
      path.join(workDir, 'updater-backup.bat'), // a player's own file
      path.join(workDir, 'updater-aaaaaaaaaaaaaaa.go'), // 15 digits
      path.join(workDir, 'updater-aaaaaaaaaaaaaaaaa.ready'), // 17 digits
      path.join(workDir, 'updater-aaaaaaaaaaaaaaag.bat'), // not hex
      path.join(workDir, 'updater-aaaaaaaaaaaaaaaa.txt'), // another kind of file
      path.join(workDir, 'my updater-aaaaaaaaaaaaaaaa.bat'),
      path.join(workDir, 'updater.bat.bak'),
      path.join(exeDir, 'HZMM Manager (1).exe.manual.hzmm-new'),
      path.join(exeDir, 'HZMM Manager (1).exe.aaaaaaaaaaaaaaa.hzmm-new'), // 15 digits
      path.join(exeDir, 'HZMM Manager (1).exe.aaaaaaaaaaaaaaaa.x.hzmm-new'),
      path.join(exeDir, 'HZMM Manager (1).exe.hzmm-new'),
    ]
    for (const file of lookalikes) put(file, OLD)
    // Real leftovers among them, in the letter case Windows may show them in
    put(path.join(workDir, 'UPDATER-0123456789ABCDEF.BAT'), OLD)
    put(path.join(exeDir, 'hzmm manager (1).EXE.0123456789abcdef.HZMM-NEW'), OLD)

    cleanupUpdaterLeftovers(workDir, exe)

    for (const file of lookalikes) expect(fs.existsSync(file), path.basename(file)).toBe(true)
    expect(left(workDir)).toEqual(lookalikes.filter(f => path.dirname(f) === workDir).map(f => path.basename(f)).sort())
    expect(left(exeDir)).toEqual(['HZMM Manager (1).exe', ...lookalikes.filter(f => path.dirname(f) === exeDir).map(f => path.basename(f))].sort())
  })

  it('folders that are not there: no error', () => {
    expect(() => cleanupUpdaterLeftovers(path.join(root, 'gone'), path.join(root, 'gone too', 'HZMM.exe'))).not.toThrow()
  })
})
