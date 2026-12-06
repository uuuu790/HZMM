import path from 'path'

// HZMM opens .7z mods with its own copy of 7-Zip's console tool, 7za.exe, in
// resources/7zip/ (the README there says which version, where it came from
// and how to replace it).
//
// Packaged: electron-builder copies that folder next to app.asar
// (extraResources), as a plain file Windows can run. Running from the source:
// the repo's copy — this module is bundled into out/main/ for Electron (npm
// run dev, a test run of out/) and read from src/main/services/ by vitest.
// Never a 7za from PATH or the working folder: that could be any version, or
// one planted there.
const RELATIVE_PATH = path.join('7zip', '7za.exe')

/** The 7za.exe HZMM runs. */
export function sevenZipPath(): string {
  if (/[\\/]app\.asar([\\/]|$)/.test(__dirname)) {
    return path.join(process.resourcesPath, RELATIVE_PATH)
  }
  const repoRoot = path.basename(__dirname) === 'services'
    ? path.resolve(__dirname, '../../..')
    : path.resolve(__dirname, '../..')
  return path.join(repoRoot, 'resources', RELATIVE_PATH)
}
