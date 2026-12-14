// End-to-end test of the npm package: node npm-test.mjs <binary> <target>
// Packages <binary> the way the release does, packs the npm package next to it, installs the .tgz
// in an empty folder and runs it as a person would. Writes only in throwaway folders; the
// program is installed with SPENDBRANCH_INSTALL_DIR and no PATH change.
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [binary, target] = process.argv.slice(2);
const root = resolve(import.meta.dirname, '../..');
const windows = process.platform === 'win32';
const work = mkdtempSync(join(tmpdir(), 'spendbranch-npm-'));
const dist = join(work, 'dist');
const exe = windows ? 'spendbranch.exe' : 'spendbranch';
const posix = (path) => path.replaceAll('\\', '/');
const real = execFileSync(resolve(binary), ['--version'], { encoding: 'utf8' }).trim();

let failures = 0;
const check = (name, ok, detail = '') => {
  console.log(`${ok ? 'ok  ' : 'FAIL'} - ${name}${ok ? '' : `\n${detail}`}`);
  if (!ok) failures++;
};

/** The npm package of `version`, installed in an empty folder; returns that folder. */
function release(version) {
  rmSync(dist, { recursive: true, force: true });
  mkdirSync(dist);
  execFileSync('sh', [posix(join(root, '.github/scripts/package.sh')), posix(resolve(binary)), version, target, posix(dist)]);
  copyFileSync(join(root, 'install/install.sh'), join(dist, 'install.sh'));
  copyFileSync(join(root, 'install/install.ps1'), join(dist, 'install.ps1'));
  const sums = readdirSync(dist).map((f) => `${createHash('sha256').update(readFileSync(join(dist, f))).digest('hex')}  ${f}\n`);
  writeFileSync(join(dist, 'SHA256SUMS'), sums.join(''));
  const pack = join(work, `pack-${version}`);
  execFileSync('sh', [posix(join(root, '.github/scripts/npm-pack.sh')), posix(dist), version, posix(pack)]);
  const person = join(work, `person-${version}`);
  mkdirSync(person);
  writeFileSync(join(person, 'package.json'), '{"private":true}');
  execFileSync(`npm install --no-audit --no-fund --ignore-scripts "${join(pack, `spendbranch-${version}.tgz`)}"`, { cwd: person, shell: true });
  return person;
}

function npx(person, args = '', env = {}) {
  const done = spawnSync(`npx --no-install spendbranch ${args}`, {
    cwd: person,
    shell: true,
    encoding: 'utf8',
    timeout: 120_000,
    env: {
      ...process.env,
      SPENDBRANCH_DOWNLOAD_URL: dist,
      SPENDBRANCH_INSTALL_DIR: join(work, 'bin'),
      SPENDBRANCH_HOME: join(work, 'spendbranch'),
      SPENDBRANCH_KEY_STORE: 'file',
      SPENDBRANCH_NO_MODIFY_PATH: '1',
      SPENDBRANCH_NO_SETUP: '1',
      SPENDBRANCH_SERVER: '',
      ...env,
    },
  });
  return { code: done.status, text: done.stdout + done.stderr };
}

try {
  const version = '7.0.0-test';
  const person = release(version);
  const installed = join(work, 'bin', exe);
  const packed = readdirSync(join(person, 'node_modules/spendbranch')).sort().join(' ');
  check('the package holds only what it needs', packed === 'README.md SHA256SUMS TERMS.md bin install.ps1 install.sh package.json', packed);

  let out = npx(person, '--version');
  check('--version is the package version', out.code === 0 && out.text.trim() === version, out.text);
  out = npx(person, 'status');
  check('another command before the install says what to run', out.code === 1 && out.text.includes('`npx spendbranch` first'), out.text);

  if (!windows) {
    // `npm i -g` with the prefix ~/.local puts its link where the program goes.
    mkdirSync(join(work, 'bin'));
    symlinkSync(join(person, 'node_modules/spendbranch/bin/spendbranch.js'), installed);
    out = npx(person, 'status');
    check('a link to the package itself is not the program', out.code === 1 && out.text.includes('`npx spendbranch` first'), out.text);
    rmSync(installed);
  }

  const sums = join(dist, 'SHA256SUMS');
  const good = readFileSync(sums, 'utf8');
  const archive = join(dist, `spendbranch-${version}-${target}.${windows ? 'zip' : 'tar.gz'}`);
  const bytes = readFileSync(archive);
  // The release changed after the package was published: its own sums agree, the package's do not.
  const forged = Buffer.concat([bytes, Buffer.from('x')]);
  writeFileSync(archive, forged);
  writeFileSync(sums, good.replace(/^\S+(?= {2}spendbranch-)/m, createHash('sha256').update(forged).digest('hex')));
  out = npx(person);
  check('a download that is not what the package was published with is refused',
    out.code === 1 && out.text.includes('checksum mismatch') && !existsSync(installed), out.text);
  writeFileSync(archive, bytes);
  writeFileSync(sums, good);

  out = npx(person, '--server https://spend.example');
  check('npx spendbranch installs the program', out.code === 0 && existsSync(installed), out.text);
  check('and keeps the server for the next step', out.text.includes('spendbranch setup --server https://spend.example'), out.text);
  check('and does not mistake itself for another install', !out.text.includes('comes first'), out.text);
  out = npx(person, 'setup');
  check('npx spendbranch setup installs too', out.code === 0 && out.text.includes('checksum verified'), out.text);
  out = npx(person, 'enable gemini');
  check('any other command goes to the installed program, with its exit code', out.code === 2 && out.text.includes('Usage: spendbranch enable'), out.text);

  const old = release('0.0.1');
  out = npx(old, '--server not-an-address');
  check('an older package keeps a newer program and goes on to setup',
    out.code !== 0 && !out.text.includes('Download') && out.text.includes('Invalid server address'), out.text);
  const now = execFileSync(installed, ['--version'], { encoding: 'utf8' }).trim();
  check('which is still there', now === real, now);
} finally {
  rmSync(work, { recursive: true, force: true });
}
console.log(failures ? `\n${failures} check(s) failed` : '\nall npm checks passed');
process.exitCode = failures ? 1 : 0;
