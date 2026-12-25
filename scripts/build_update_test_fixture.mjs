// Compile a genuine older daemon from a separate checkout copy (never edit the release source).
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const dest = path.join(root, 'target', 'update-test-fixture');
fs.mkdirSync(dest, { recursive: true });
const src = fs.mkdtempSync(path.join(dest, 'source-'));
fs.cpSync(path.join(root, 'crates'), path.join(src, 'crates'), { recursive: true });
fs.copyFileSync(path.join(root, 'Cargo.lock'), path.join(src, 'Cargo.lock'));
const cargo = fs.readFileSync(path.join(root, 'Cargo.toml'), 'utf8');
fs.writeFileSync(path.join(src, 'Cargo.toml'), cargo.replace(/^version\s*=\s*"[^"]+"/m, 'version = "0.0.0"'));
// Do not overwrite the actual release binary in the caller's target directory.
const target = path.join(dest, 'build');
const result = spawnSync('cargo', ['build', '--release', '-p', 'daumhost-daemon', '--target-dir', target], {
  cwd: src, stdio: 'inherit', env: process.env,
});
if (result.status !== 0) process.exit(result.status || 1);
const name = 'daumhostd' + (process.platform === 'win32' ? '.exe' : '');
fs.copyFileSync(path.join(target, 'release', name), path.join(dest, name));
const version = spawnSync(path.join(dest, name), ['--version'], { encoding: 'utf8' });
if (version.status !== 0 || version.stdout.trim() !== 'daumhostd 0.0.0') throw new Error('fixture version verification failed');
console.log('Compiled isolated previous-version daemon: ' + version.stdout.trim());
