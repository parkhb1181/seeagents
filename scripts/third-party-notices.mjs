// Collects the licence texts of everything the desktop app ships (Rust crates of
// src-tauri and the web UI's packages) into THIRD-PARTY-NOTICES.txt.
// Run it after changing dependencies: node scripts/third-party-notices.mjs
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const isLicence = (name) => /^(licen[cs]e|copying|notice|copyright|unlicense)/i.test(name);

/** The licence files of a package folder. */
function texts(dir) {
  if (!existsSync(dir)) return [];
  return readdirSync(dir, { withFileTypes: true })
    .filter((f) => f.isFile() && isLicence(f.name))
    .map((f) => readFileSync(join(dir, f.name), 'utf8').replace(/\r\n/g, '\n').trim())
    .filter(Boolean);
}

const parts = [];

// Rust: what the app links on the platforms it is released for.
for (const platform of ['aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-pc-windows-msvc']) {
  const meta = JSON.parse(execFileSync('cargo', [
    'metadata', '--format-version=1', '--locked', '--filter-platform', platform,
    '--manifest-path', join(root, 'src-tauri/Cargo.toml'),
  ], { maxBuffer: 1 << 28 }));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const seen = new Set();
  const visit = (id) => {
    if (seen.has(id)) return;
    seen.add(id);
    for (const dep of nodes.get(id).deps) {
      if (dep.dep_kinds.some((k) => k.kind === null)) visit(dep.pkg);
    }
  };
  visit(meta.resolve.root);
  for (const p of meta.packages) {
    if (!seen.has(p.id) || p.source === null) continue;
    parts.push({ name: `${p.name} ${p.version}`, licence: p.license ?? 'see its text', source: p.repository, texts: texts(dirname(p.manifest_path)) });
  }
}

// Web: the packages the bundle is built from.
const lock = JSON.parse(readFileSync(join(root, 'web/package-lock.json'), 'utf8'));
for (const [path, p] of Object.entries(lock.packages)) {
  if (!path || p.dev || p.optional) continue;
  const dir = join(root, 'web', path);
  if (!existsSync(dir)) throw new Error(`${path} is not installed: run npm ci in web/ first`);
  parts.push({ name: `${path.split('node_modules/').pop()} ${p.version}`, licence: p.license ?? 'see its text', source: `https://www.npmjs.com/package/${path.split('node_modules/').pop()}`, texts: texts(dir) });
}

const names = new Map(parts.map((p) => [p.name, p]));
const list = [...names.values()].sort((a, b) => (a.name < b.name ? -1 : 1));
const byText = new Map();
for (const p of list) for (const text of p.texts) byText.set(text, [...(byText.get(text) ?? []), p.name]);

const line = '-'.repeat(78);
const out = [
  'Third-party software in SeeAgents', '',
  'Made by scripts/third-party-notices.mjs. SeeAgents itself: see LICENSE and NOTICE.', '',
  ...list.map((p) => `${p.name}: ${p.licence}${p.texts.length ? '' : ' (its package has no licence file)'}${p.source ? ` <${p.source}>` : ''}`),
  ...[...byText].flatMap(([text, users]) => ['', line, ...users, line, '', text]),
  '',
].join('\n');
writeFileSync(join(root, 'THIRD-PARTY-NOTICES.txt'), out);
console.log(`${list.length} packages, ${byText.size} texts, ${Math.round(out.length / 1024)} KB; without a licence file: ${list.filter((p) => !p.texts.length).length}`);
