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
    parts.push({ name: `${p.name} ${p.version}`, licence: p.license ?? 'see its text', source: p.repository, authors: p.authors, texts: texts(dirname(p.manifest_path)) });
  }
}

// Web: the packages the bundle is built from.
const lock = JSON.parse(readFileSync(join(root, 'web/package-lock.json'), 'utf8'));
for (const [path, p] of Object.entries(lock.packages)) {
  // Tailwind is a build tool, but its base styles are in the shipped CSS.
  if (!path || p.optional || (p.dev && path !== 'node_modules/tailwindcss')) continue;
  const dir = join(root, 'web', path);
  if (!existsSync(dir)) throw new Error(`${path} is not installed: run npm ci in web/ first`);
  parts.push({ name: `${path.split('node_modules/').pop()} ${p.version}`, licence: p.license ?? 'see its text', source: `https://www.npmjs.com/package/${path.split('node_modules/').pop()}`, texts: texts(dir) });
}

// A package without a licence file: the standard text of a licence it is offered under.
const known = parts.flatMap((p) => p.texts);
const standard = (starts, ends) => known.filter((s) => starts.test(s) && ends.test(s)).sort((a, b) => a.length - b.length || (a < b ? -1 : 1))[0];
const apache = standard(/^\s*Apache License\s+Version 2\.0/, /END OF TERMS AND CONDITIONS/);
const mpl = standard(/^\s*Mozilla Public License Version 2\.0/, /Exhibit B/);
const mit = (holder) => `MIT License

Copyright (c) ${holder}

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.`;
const bsd3 = (holder) => `Copyright (c) ${holder}

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.`;
for (const p of parts) {
  if (p.texts.length) continue;
  const holder = p.authors?.map((a) => a.replace(/\s*<.*>/, '')).join(', ') || `the ${p.name.split(' ')[0]} authors`;
  const offers = (id) => p.licence.split(/\s+OR\s+|\//).includes(id);
  const text = (offers('Apache-2.0') && apache) || (offers('MIT') && mit(holder))
    || (offers('BSD-3-Clause') && bsd3(holder)) || (offers('MPL-2.0') && mpl);
  if (!text) throw new Error(`${p.name} (${p.licence}) has no licence text: add its standard text above`);
  p.texts = [text.trim()];
  p.standard = true;
}

const names = new Map(parts.map((p) => [p.name, p]));
const list = [...names.values()].sort((a, b) => (a.name < b.name ? -1 : 1));
const byText = new Map();
for (const p of list) for (const text of p.texts) byText.set(text, [...(byText.get(text) ?? []), p.name]);

const line = '-'.repeat(78);
const out = [
  'Third-party software in SeeAgents', '',
  'Made by scripts/third-party-notices.mjs. SeeAgents itself: see LICENSE and NOTICE.', '',
  ...list.map((p) => `${p.name}: ${p.licence}${p.standard ? ' (no licence file in its package: standard text)' : ''}${p.source ? ` <${p.source}>` : ''}`),
  ...[...byText].flatMap(([text, users]) => ['', line, ...users, line, '', text]),
  '',
].join('\n');
writeFileSync(join(root, 'THIRD-PARTY-NOTICES.txt'), out);
console.log(`${list.length} packages, ${byText.size} texts, ${Math.round(out.length / 1024)} KB; with a standard text: ${list.filter((p) => p.standard).length}`);
