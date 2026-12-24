// Writes the licence texts of every crate that Tidepull is built from: THIRD-PARTY-LICENSES.txt for
// Windows and mac/THIRD-PARTY-LICENSES.txt for macOS.
// Run it after changing Cargo.lock: node scripts/third-party-licences.mjs
import { execFileSync } from 'node:child_process';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const cargo = (...a) => execFileSync('cargo', a, { encoding: 'utf8', maxBuffer: 1 << 28 });

function write(target, crates, about, path) {
  const used = new Set(cargo('tree', ...crates, '--locked', '--target', target, '-e', 'normal,build', '--prefix', 'none', '-f', '{p}')
    .split('\n').map((l) => l.split(' ').slice(0, 2).join(' ')).filter(Boolean));
  const meta = JSON.parse(cargo('metadata', '--locked', '--format-version', '1', '--filter-platform', target));
  const texts = new Map();
  const list = [];
  for (const p of meta.packages.filter((q) => q.source && used.has(`${q.name} v${q.version}`)).sort((a, b) => a.name.localeCompare(b.name))) {
    const dir = dirname(p.manifest_path);
    const files = readdirSync(dir).filter((f) => /^(licen[cs]e|copying|notice|unlicense|copyright)/i.test(f) && /\.(md|txt)$|^[^.]*$/i.test(f));
    list.push(`${p.name} ${p.version}  (${p.license})  ${p.repository ?? ''}`);
    if (!files.length) console.error(`no licence file: ${p.name} ${p.license}`);
    for (const f of files) {
      let t;
      try { t = readFileSync(join(dir, f), 'utf8').replace(/\r/g, '').trim(); } catch { continue; }
      texts.set(t, [...(texts.get(t) ?? []), p.name]);
    }
  }
  const bar = '='.repeat(80);
  let out = `Tidepull is built from the Rust standard library (MIT or Apache-2.0, https://github.com/rust-lang/rust)\nand the libraries below.${about}\n\n${list.join('\n')}\n`;
  for (const [t, names] of texts) out += `\n${bar}\n${names.join(', ')}\n${bar}\n\n${t}\n`;
  writeFileSync(path, out);
  console.log(`${path}: ${list.length} crates, ${texts.size} texts`);
}

write('x86_64-pc-windows-gnu', ['--workspace'],
  ' yt-dlp.exe, a separate program that the\ninstaller also carries, has its own file: tools\\yt-dlp-licence.txt.', 'THIRD-PARTY-LICENSES.txt');
// The same crates for both kinds of Mac.
write('aarch64-apple-darwin', ['-p', 'dm-mac', '-p', 'dm-host'], '', 'mac/THIRD-PARTY-LICENSES.txt');
