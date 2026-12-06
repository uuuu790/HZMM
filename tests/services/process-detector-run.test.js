import { describe, it, expect, beforeEach, vi } from 'vitest'
import path from 'path'

// Each game-running check starts tasklist. It runs tasklist itself (no cmd.exe
// in front of it), by full path, and checks asked for while one runs share it:
// at startup the poller and the renderer's first query always ask together.

const proc = vi.hoisted(() => ({ calls: [], pending: [] }))
vi.mock('child_process', async (importOriginal) => {
  const actual = await importOriginal()
  return {
    ...actual,
    execFile: (file, args, opts, cb) => { proc.calls.push({ file, args, opts }); proc.pending.push(cb) },
    exec: () => { throw new Error('a check must not go through a shell') },
  }
})

const { isGameRunning } = await import('../../src/main/services/process-detector')

const RUNNING = '"HumanitZ-Win64-Shipping.exe","12345","Console","1","123,456 K"\r\n'
const NOT_RUNNING = 'INFO: No tasks are running which match the specified criteria.\r\n'
const answer = (stdout) => { const cb = proc.pending.shift(); cb(null, stdout, '') }

beforeEach(() => {
  proc.calls = []
  proc.pending = []
})

describe('isGameRunning', () => {
  it('asks tasklist itself, by full path, with the same filter as before', async () => {
    const check = isGameRunning()
    expect(proc.calls).toHaveLength(1)
    const { file, args, opts } = proc.calls[0]
    expect(path.isAbsolute(file)).toBe(true)
    expect(path.basename(file).toLowerCase()).toBe('tasklist.exe')
    expect(args).toEqual(['/FI', 'IMAGENAME eq HumanitZ-Win64-Shipping.exe', '/FO', 'CSV', '/NH'])
    expect(opts).toMatchObject({ windowsHide: true, timeout: 3000 })
    answer(RUNNING)
    expect(await check).toBe(true)
  })

  it('checks asked for while one runs share its answer', async () => {
    const a = isGameRunning()
    const b = isGameRunning()
    expect(proc.calls).toHaveLength(1)
    answer(NOT_RUNNING)
    expect(await a).toBe(false)
    expect(await b).toBe(false)
  })

  it('a check after the last one finished runs tasklist again', async () => {
    const first = isGameRunning()
    answer(NOT_RUNNING)
    expect(await first).toBe(false)
    const second = isGameRunning()
    expect(proc.calls).toHaveLength(2)
    answer(RUNNING)
    expect(await second).toBe(true)
  })

  it('a failed tasklist reads as not running, and the next check tries again', async () => {
    const first = isGameRunning()
    proc.pending.shift()(new Error('timed out'), '', '')
    expect(await first).toBe(false)
    const second = isGameRunning()
    expect(proc.calls).toHaveLength(2)
    answer(RUNNING)
    expect(await second).toBe(true)
  })
})
