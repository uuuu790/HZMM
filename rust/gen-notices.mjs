// Writes THIRD-PARTY-NOTICES.txt: the licences of everything that is inside
// HZMM Manager.exe. Run it again when Cargo.lock changed; the exe carries the
// file and writes it out (crates/hzmm-core/src/notices.rs).
//
//   node rust/gen-notices.mjs            writes it
//   node rust/gen-notices.mjs --check    only says whether it is up to date
//
// The libraries are those cargo links for Windows, build tools left out. Each
// one's text comes from its package; rust/notices holds the texts of the
// packages that carry none, taken from their repositories, and of what is no
// Rust package.
import { execFileSync } from 'node:child_process'
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const file = join(root, 'THIRD-PARTY-NOTICES.txt')

/** A licence text as it is compared and printed: LF, no blanks at the line ends. */
const tidy = (text) => text.replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n').split('\n').map((l) => l.trimEnd()).join('\n').replace(/^\n+|\n+$/g, '')
const own = (name) => tidy(readFileSync(join(root, 'rust', 'notices', name), 'utf8'))

/** What the exe holds beside Rust packages. */
const EXTRAS = [
  ['The Rust standard library', 'https://github.com/rust-lang/rust', 'rust-std.txt'],
  ['Microsoft Edge WebView2 loader (WebView2LoaderStatic.lib)', 'https://www.nuget.org/packages/Microsoft.Web.WebView2', 'webview2-sdk.txt'],
  ['Lucide icons', 'https://github.com/lucide-icons/lucide', 'lucide.txt'],
  ['Tailwind CSS', 'https://github.com/tailwindlabs/tailwindcss', 'tailwindcss.txt'],
]

/** The text for a package that carries none, by its repository. Those of the
 *  last line have none there either: the MIT text all of them name. */
const ELSEWHERE = [
  [/dioxuslabs\/dioxus/i, 'dioxus.txt'],
  [/Kampfkarren\/full-moon/i, 'full_moon.txt'],
  [/wravery\/webview2-rs/i, 'webview2-rs.txt'],
  [/muja\/unrar\.rs/i, 'unrar.rs.txt'],
  [/zune-inflate/, 'zune.txt'],
  [/aclysma\/profiling|demonthos\/sledgehammer|dioxuslabs\/warnings/i, 'dioxus.txt'],
]

const metadata = JSON.parse(
  execFileSync('cargo', ['metadata', '--format-version', '1', '--locked', '--filter-platform', 'x86_64-pc-windows-msvc'], {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: 1 << 28,
    stdio: ['ignore', 'pipe', 'inherit'],
  }),
)
const packages = new Map(metadata.packages.map((p) => [p.id, p]))
const nodes = new Map(metadata.resolve.nodes.map((n) => [n.id, n]))

/** Every package the exe is built from, without the build scripts' own. */
function linked() {
  const seen = new Set()
  const todo = [metadata.packages.find((p) => p.name === 'hzmm-app').id]
  while (todo.length) {
    const id = todo.pop()
    if (seen.has(id)) continue
    seen.add(id)
    for (const dep of nodes.get(id).deps) if (dep.dep_kinds.some((k) => k.kind === null)) todo.push(dep.pkg)
  }
  return [...seen].map((id) => packages.get(id)).filter((p) => p.source)
}

const LICENCE = /^(un)?licen[cs]e|^copying|^notice|^copyright|[-_.]licen[cs]e/i

/** The licence files in a package: its own, and those of code from others it
 *  holds in folders below (not its tests'). */
function licenceFiles(dir) {
  const top = readdirSync(dir).filter((n) => LICENCE.test(n) && statSync(join(dir, n)).isFile())
  const below = []
  const walk = (rel) => {
    for (const e of readdirSync(join(dir, rel), { withFileTypes: true })) {
      if (e.isDirectory() && !/^(tests?|benches|examples)$/.test(e.name)) walk(join(rel, e.name))
      else if (rel && e.isFile() && LICENCE.test(e.name) && !/\.(rs|html)$/.test(e.name)) below.push(join(rel, e.name))
    }
  }
  walk('')
  return { top: top.sort(), below: below.sort() }
}

/** Where a package may be used under the MIT licence or another, MIT is taken
 *  and the others' texts are left out. */
function chosen(p, files) {
  const licence = p.license ?? ''
  if (!/\bMIT\b(?!-0)/.test(licence) || /\bAND\b/.test(licence)) return files
  const mit = files.filter((n) => /mit/i.test(n))
  return mit.length ? mit : files.filter((n) => !/apache|zlib|unlicense|bsl|boost|0bsd/i.test(n))
}

const texts = new Map() // text → the packages it is for
const missing = []
function add(text, line) {
  if (!texts.has(text)) texts.set(text, new Set())
  texts.get(text).add(line)
}

for (const [name, url, notice] of EXTRAS) add(own(notice), `${name} (${url})`)
for (const p of linked()) {
  const dir = dirname(p.manifest_path)
  const line = [`${p.name} ${p.version}`, p.repository ? `(${p.repository})` : ''].filter(Boolean).join(' ')
  const { top, below } = licenceFiles(dir)
  const files = chosen(p, top)
  for (const n of files) add(tidy(readFileSync(join(dir, n), 'utf8')), line)
  for (const n of below) add(tidy(readFileSync(join(dir, n), 'utf8')), `${line}, ${dirname(n).replaceAll('\\', '/')}`)
  if (!files.length) {
    const found = ELSEWHERE.find(([where]) => where.test(`${p.repository} ${p.name}`))
    if (found) add(own(found[1]), p.authors.length ? `${line}, by ${p.authors.map((a) => a.replace(/ <.*>/, '')).join(', ')}` : line)
    else missing.push(line)
  }
}
if (missing.length) {
  console.error(`No licence text for:\n${missing.join('\n')}`)
  process.exit(1)
}

const rule = '='.repeat(78)
const parts = [...texts].map(([text, lines]) => [[...lines].sort(), text])
const isExtra = ([lines]) => EXTRAS.some(([name]) => lines[0].startsWith(name))
parts.sort((a, b) => isExtra(b) - isExtra(a) || (a[0][0].toLowerCase() < b[0][0].toLowerCase() ? -1 : 1))
const out = `HZMM Manager: third-party notices

HZMM Manager is built from the software below, which belongs to its authors and
is used under these licences. Each licence follows the list of what it is for;
the address after a name is where its source code is.

7-Zip, which HZMM writes out as a program of its own, keeps its licence beside
it (License.txt in the 7zip folder).

${parts.map(([lines, text]) => `${rule}\n${lines.join('\n')}\n${rule}\n\n${text}\n`).join('\n')}`

if (process.argv.includes('--check')) {
  const now = existsSync(file) ? readFileSync(file, 'utf8').replace(/\r\n/g, '\n') : ''
  if (now !== out) {
    console.error('THIRD-PARTY-NOTICES.txt is out of date: node rust/gen-notices.mjs')
    process.exit(1)
  }
  console.log('THIRD-PARTY-NOTICES.txt is up to date')
} else {
  writeFileSync(file, out)
  console.log(`${file}: ${parts.length} texts, ${Math.round(out.length / 1024)} KB`)
}
