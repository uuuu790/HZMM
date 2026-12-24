// Builds crates/hzmm-app/assets/app.css, the app's stylesheet:
//   1. styles/tailwind.css through Tailwind 4, with every class name found in
//      the app's Rust sources (what @tailwindcss/vite did for the React
//      renderer: compile, build from the scanned candidates, minify);
//   2. styles/app-styles.css appended as is (the renderer put APP_STYLES in a
//      <style> tag after the bundle, unlayered, so it wins the same ties).
// The splash's own CSS (assets/splash.css) stays separate, before both, as
// index.html had it.
//
// Run after changing class names in the UI, then rebuild:
//   node rust/gen-css.mjs <node_modules>
// (one with tailwindcss 4 and @tailwindcss/node + oxide).
import { readFileSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const crate = resolve(here, '..', 'crates', 'hzmm-app')
const nodeModules = process.argv[2]
if (!nodeModules) {
  console.error('usage: node rust/gen-css.mjs <node_modules with tailwindcss 4>')
  process.exit(2)
}

const { compile, optimize } = await import(
  pathToFileURL(join(nodeModules, '@tailwindcss', 'node', 'dist', 'index.mjs')).href
)
const { Scanner } = createRequire(join(nodeModules, 'gen-css.cjs'))('@tailwindcss/oxide')

const input = readFileSync(join(crate, 'styles', 'tailwind.css'), 'utf8')
// base: where `@import "tailwindcss"` resolves from (the node_modules' owner).
const compiler = await compile(input, { base: dirname(nodeModules), onDependency: () => {} })
const scanner = new Scanner({
  sources: [{ base: join(crate, 'src'), pattern: '**/*.rs', negated: false }],
})
const candidates = scanner.scan()
const optimized = optimize(compiler.build(candidates), { minify: true })
const tailwind = typeof optimized === 'string' ? optimized : optimized.code

const appStyles = readFileSync(join(crate, 'styles', 'app-styles.css'), 'utf8')
const out = `${tailwind.trimEnd()}\n${appStyles}`
writeFileSync(join(crate, 'assets', 'app.css'), out)
console.log(`app.css: ${candidates.length} candidates, ${out.length} bytes`)
