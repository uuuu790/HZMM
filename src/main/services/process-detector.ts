import { execFile } from 'child_process'
import path from 'path'

// 只偵測 shipping 進程作為「遊戲是否運行中」的依據。根目錄 HumanitZ.exe 是
// ~190KB 的 launcher/bootstrap，生命週期綁在 shipping 上、在異常結束時可能殘留；
// 真正代表遊戲在玩的是 Binaries/Win64 的 shipping 進程，退出遊戲時必定結束。
export const GAME_PROCESS_NAMES: readonly string[] = [
  'HumanitZ-Win64-Shipping.exe'
]

const VALID_EXE_NAME_PATTERN = /^[a-zA-Z0-9._-]+$/

// Parse the CSV output of `tasklist /FO CSV /NH` and decide whether the
// expected exe name appears as a running process. Each line looks like:
//   "HumanitZ-Win64-Shipping.exe","12345","Console","1","123,456 K"
// First field is the image name (quoted, possibly with quirks). Match is
// case-insensitive because Windows process names are.
//
// Exported for unit testing — the real isGameRunning shells out to tasklist
// which can't be exercised cheaply outside Windows.
export function parseTasklistOutput(stdout: unknown, expectedExeName: string | null | undefined): boolean {
  if (typeof stdout !== 'string' || !expectedExeName) return false
  const lines = stdout.trim().split(/\r?\n/)
  for (const line of lines) {
    const match = line.match(/^"([^"]*)"/)
    if (match && match[1].toLowerCase() === expectedExeName.toLowerCase()) {
      return true
    }
  }
  return false
}

// tasklist itself, by full path: no cmd.exe started in front of it on every
// check, and no tasklist.exe picked up from the working folder or PATH.
function tasklistExe(): string {
  const systemRoot = process.env.SystemRoot || process.env.windir
  return systemRoot ? path.join(systemRoot, 'System32', 'tasklist.exe') : 'tasklist.exe'
}

function runTasklist(exeName: string): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(
      tasklistExe(),
      ['/FI', `IMAGENAME eq ${exeName}`, '/FO', 'CSV', '/NH'],
      { encoding: 'utf-8', windowsHide: true, timeout: 3000 },
      (err, stdout) => (err ? reject(err) : resolve(stdout))
    )
  })
}

async function checkGameRunning(): Promise<boolean> {
  for (const exeName of GAME_PROCESS_NAMES) {
    // Skip exe names with invalid characters (they go into a tasklist filter)
    if (!VALID_EXE_NAME_PATTERN.test(exeName)) {
      continue
    }

    try {
      if (parseTasklistOutput(await runTasklist(exeName), exeName)) return true
    } catch {
      continue
    }
  }

  return false
}

// One check at a time. The running poller, game:is-running and an nxm link can
// ask together (at startup the poller and the renderer's first query always
// do): whoever asks while a check runs gets that check's answer.
let inFlight: Promise<boolean> | null = null

function isGameRunning(): Promise<boolean> {
  if (!inFlight) {
    inFlight = checkGameRunning().finally(() => { inFlight = null })
  }
  return inFlight
}

export { isGameRunning }
