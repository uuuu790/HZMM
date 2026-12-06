import { describe, it, expect } from 'vitest'
import crypto from 'crypto'
import fs from 'fs'
import path from 'path'
import { spawnSync } from 'child_process'
import { fileURLToPath } from 'url'
import { sevenZipPath } from '../../src/main/services/seven-zip'

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..')

// The 7za.exe HZMM ships (resources/7zip/README.md). A new one means new
// values here and in that README.
const VERSION = '26.06'
const SHA256 = 'dd3757f31c97e33776f2590317d4fb12f2da075db3dbb1e3f94d0f2a01d84ffa'

describe('seven-zip — the 7za HZMM opens .7z mods with', () => {
  it('is the repo\'s resources/7zip/7za.exe when running from the source', () => {
    expect(sevenZipPath()).toBe(path.join(REPO, 'resources', '7zip', '7za.exe'))
  })

  it(`is the official 7-Zip ${VERSION} x64 build, byte for byte`, () => {
    const bin = sevenZipPath()
    expect(crypto.createHash('sha256').update(fs.readFileSync(bin)).digest('hex')).toBe(SHA256)
    const banner = spawnSync(bin, [], { encoding: 'utf8', windowsHide: true }).stdout
    expect(banner).toContain(`7-Zip (a) ${VERSION} (x64)`)
  })

  it('has its license beside it', () => {
    const license = fs.readFileSync(path.join(path.dirname(sevenZipPath()), 'License.txt'), 'utf8')
    expect(license).toContain('7-Zip Extra')
    expect(license).toContain('GNU LGPL')
  })
})
