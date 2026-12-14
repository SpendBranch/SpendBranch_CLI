#!/usr/bin/env node
// `npx spendbranch`: runs the install script this package carries, which puts the program in its
// fixed folder and connects this computer. The program never runs from here: the agent hooks and
// the schedule keep its path, and npx's cache goes away. Any other command goes to the installed one.
'use strict';

const { spawnSync } = require('node:child_process');
const { realpathSync } = require('node:fs');
const { homedir } = require('node:os');
const { join, delimiter, win32 } = require('node:path');

const root = join(__dirname, '..');
const { version } = require('../package.json');
const windows = process.platform === 'win32';

/** Where the install scripts put the program. */
function program() {
  const folder = process.env.SPENDBRANCH_INSTALL_DIR ||
    (windows
      ? join(process.env.LOCALAPPDATA || join(homedir(), 'AppData', 'Local'), 'Programs', 'spendbranch')
      : join(homedir(), '.local', 'bin'));
  return join(folder, windows ? 'spendbranch.exe' : 'spendbranch');
}

/** Whether the program is there. `npm i -g` can put a link to this very file in that place. */
function isInstalled(path) {
  try {
    return realpathSync(path) !== realpathSync(__filename);
  } catch {
    return false;
  }
}

/** The server asked for, '' for none, or null when the arguments are for the program itself. */
function installServer(args) {
  const rest = args[0] === 'setup' ? args.slice(1) : args;
  if (rest.length === 0) return '';
  if (rest.length === 1 && rest[0].startsWith('--server=')) return rest[0].slice('--server='.length);
  if (rest.length === 2 && rest[0] === '--server') return rest[1];
  return null;
}

/** 1.2.3 against 1.2.3-rc.1: the numbers, then a release after its pre-releases. */
function isNewer(a, b) {
  const parse = (text) => /^(\d+)\.(\d+)\.(\d+)(-.+)?$/.exec(text);
  const [x, y] = [parse(a), parse(b)];
  if (!x || !y) return false;
  for (let i = 1; i <= 3; i++) if (x[i] !== y[i]) return Number(x[i]) > Number(y[i]);
  return !x[4] && Boolean(y[4]);
}

function run(command, args, env = process.env) {
  const done = spawnSync(command, args, { stdio: 'inherit', env });
  if (done.error) {
    console.error(`Could not run ${command}: ${done.error.message}`);
    return 1;
  }
  return done.status ?? 1;
}

/** This environment for the install script, without npx's own folders: the `spendbranch` in them is this file. */
function scriptEnvironment(server) {
  const env = {};
  for (const [key, value] of Object.entries(process.env)) {
    // PowerShell 7's module folders break Windows PowerShell, which runs install.ps1.
    if (key.toLowerCase() === 'psmodulepath') continue;
    env[key] = key.toLowerCase() === 'path'
      ? value.split(delimiter).filter((folder) => !/[\\/]node_modules([\\/]|$)/.test(folder)).join(delimiter)
      : value;
  }
  env.SPENDBRANCH_VERSION = version;
  env.SPENDBRANCH_SHA256SUMS = join(root, 'SHA256SUMS');
  if (server) env.SPENDBRANCH_SERVER = server;
  return env;
}

function main(args) {
  if (args.length === 1 && ['--version', '-v'].includes(args[0])) {
    console.log(version);
    return 0;
  }
  const installed = program();
  const server = installServer(args);
  if (server === null) {
    if (isInstalled(installed)) return run(installed, args);
    console.error('The SpendBranch CLI is not installed yet. Run `npx spendbranch` first.');
    return 1;
  }
  // An old copy in npx's cache must not take a newer program back.
  if (isInstalled(installed)) {
    const has = spawnSync(installed, ['--version'], { encoding: 'utf8' });
    if (has.status === 0 && isNewer(has.stdout.trim(), version)) {
      return run(installed, server ? ['setup', '--server', server] : ['setup']);
    }
  }
  const env = scriptEnvironment(server);
  if (!windows) return run('sh', [join(root, 'install.sh')], env);
  const powershell = win32.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  return run(powershell, ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', join(root, 'install.ps1')], env);
}

process.exitCode = main(process.argv.slice(2));
