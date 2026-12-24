// Lists the text keys the app's Rust code reads (`t.key`, `t().key`,
// `texts.key`) that zh-TW.json does not have, so a missing key shows up
// before a build. Usage: node rust/check-i18n-refs.mjs
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', 'crates', 'hzmm-app');
const keys = new Set(Object.keys(JSON.parse(readFileSync(join(root, 'i18n', 'zh-TW.json'), 'utf8'))));
const methods = new Set(['borrow', 'borrow_mut', 'take', 'set', 'get', 'cancel', 'clone', 'with', 'replace', 'len', 'is_empty']);

function* rsFiles(dir) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) yield* rsFiles(p);
    else if (name.endsWith('.rs') && name !== 'icons.rs') yield p;
  }
}

const missing = new Map();
const re = /\b(?:t\(\)|t|text|texts)\.(r#)?([A-Za-z_][A-Za-z0-9_]*)\b(?!\s*\()/g;
for (const file of rsFiles(join(root, 'src'))) {
  const src = readFileSync(file, 'utf8');
  for (const m of src.matchAll(re)) {
    const key = m[2];
    if (methods.has(key) || keys.has(key)) continue;
    const line = src.slice(0, m.index).split('\n').length;
    if (!missing.has(key)) missing.set(key, []);
    missing.get(key).push(`${file.slice(root.length + 1)}:${line}`);
  }
}
for (const [key, at] of missing) console.log(`${key}  ${at.join(', ')}`);
console.log(`${missing.size} missing`);
