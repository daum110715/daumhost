#!/usr/bin/env node
/**
 * End-to-End Release Pipeline, Real Binary Update, Restart & Failure Rollback Verification:
 *   1. Generates or uses an Ed25519 keypair + signed multi-platform release.json via scripts/release_manifest.mjs
 *   2. Serves the signed release.json and both Linux & Windows assets from a local GitHub Releases mock
 *   3. Starts the real `daumhostd` binary and verifies:
 *      - Version detection & platform filtering (installs ONLY current platform binary)
 *      - Ed25519 signature + SHA-256 verification
 *      - Real post-install native `daumhostd --version` execution check
 *      - Real `POST /update/restart` exit code 42 in supervised (desktop) mode
 *      - Manual rollback restores prior version
 *      - Tampered Ed25519 signature is strictly rejected
 *      - REAL corrupt native binary (valid ELF/PE magic + broken body, validly signed) fails
 *        real execution self-check and triggers AUTOMATIC rollback (without simulated failure flags!)
 */
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import net from 'node:net';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, '..');
const isWin = process.platform === 'win32';
const ext = isWin ? '.exe' : '';
const curPlatform = `${isWin ? 'windows' : 'linux'}-${process.arch === 'arm64' ? 'aarch64' : 'x86_64'}`;

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    if (argv[i].startsWith('--') && argv[i + 1]) {
      out[argv[i].slice(2)] = argv[i + 1];
      i++;
    }
  }
  return out;
}

const cliArgs = parseArgs(process.argv.slice(2));
const assetDaemon = path.resolve(cliArgs['asset-daemon'] || cliArgs.daemon || path.join(rootDir, 'target', 'release', `daumhostd${ext}`));
const daemonBin = cliArgs['fixture-daemon'] ? path.resolve(cliArgs['fixture-daemon']) : path.join(rootDir, 'target', 'update-test-fixture', `daumhostd${ext}`);
const webDist = path.resolve(cliArgs['web-dist'] || path.join(rootDir, 'apps', 'web', 'dist'));
if (!fs.existsSync(daemonBin)) {
  throw new Error(`daumhostd binary not found: ${daemonBin}`);
}

const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'daumhost-rel-e2e-'));
const assetsDir = path.join(tmpRoot, 'assets');
const corruptAssetsDir = path.join(tmpRoot, 'corrupt-assets');
const installDir = path.join(tmpRoot, 'install');
const dataDir = path.join(tmpRoot, 'data');
fs.mkdirSync(assetsDir, { recursive: true });
fs.mkdirSync(corruptAssetsDir, { recursive: true });
fs.mkdirSync(installDir, { recursive: true });
fs.mkdirSync(dataDir, { recursive: true });
fs.writeFileSync(path.join(dataDir, 'config.json'), JSON.stringify({
  autoUpdate: false, autostart: false, shortcut: false, rest: false,
}));

// Read current version from binary so our test release is strictly newer than the running binary
const curVerOut = spawnSync(daemonBin, ['--version'], { encoding: 'utf8' });
if (curVerOut.status !== 0) throw new Error(`Failed running ${daemonBin} --version: ${curVerOut.stderr}`);
const curVerMatch = (curVerOut.stdout || '').match(/(\d+)\.(\d+)\.(\d+)/);
if (!curVerMatch) throw new Error(`Unexpected --version output: ${curVerOut.stdout}`);
const [maj, min, pat] = curVerMatch.slice(1).map(Number);
const assetVerOut = spawnSync(assetDaemon, ['--version'], { encoding: 'utf8' });
const nextValidVer = assetVerOut.stdout?.trim().match(/^daumhostd (\d+\.\d+\.\d+(?:-[\w.-]+)?)$/)?.[1];
if (assetVerOut.status !== 0 || !nextValidVer || nextValidVer === curVerOut.stdout.trim().split(' ').at(-1)) {
  throw new Error('The update fixture and target must report distinct real versions');
}
const [targetMaj, targetMin, targetPatch] = nextValidVer.split('-')[0].split('.').map(Number);
const tamperedVer = `${targetMaj}.${targetMin}.${targetPatch + 1}`;
const corruptVer = `${targetMaj}.${targetMin}.${targetPatch + 2}`;
const mismatchVer = `${targetMaj}.${targetMin}.${targetPatch + 3}`;
const missingVer = `${targetMaj}.${targetMin}.${targetPatch + 4}`;

let privPem = process.env.DAUMHOST_RELEASE_PRIVATE_KEY || '';
let pubPem = process.env.DAUMHOST_RELEASE_PUBLIC_KEY || '';
const useCompiledPubKey = Boolean(cliArgs['use-compiled-pubkey']);

if (!privPem) {
  const kp = crypto.generateKeyPairSync('ed25519');
  privPem = kp.privateKey.export({ type: 'pkcs8', format: 'pem' }).toString();
  pubPem = kp.publicKey.export({ type: 'spki', format: 'pem' }).toString();
} else if (!pubPem) {
  const res = spawnSync(process.execPath, [path.join(rootDir, 'scripts', 'release_manifest.mjs'), 'pubkey'], {
    env: { ...process.env, DAUMHOST_RELEASE_PRIVATE_KEY: privPem },
    encoding: 'utf8',
  });
  if (res.status !== 0) throw new Error(`Failed deriving pubkey: ${res.stderr}`);
  pubPem = res.stdout;
}

const targetRelName = isWin ? 'daumhostd.exe' : 'daumhostd';
const otherRelName = isWin ? 'daumhostd' : 'daumhostd.exe';
// Exercise replacement of a *running* PE/ELF inside the disposable installation.
const installedBin = path.join(installDir, targetRelName);
const originalBytes = fs.readFileSync(daemonBin);
fs.copyFileSync(daemonBin, installedBin);
const originalFileId = fs.statSync(installedBin, { bigint: true }).ino;


const servedWeb = path.join(installDir, 'web');
fs.cpSync(webDist, servedWeb, { recursive: true });
const previousIndex = fs.readFileSync(path.join(servedWeb, 'index.html'), 'utf8');
const updateCss = 'index-update__theme.css';
const updateJs = 'index-update.js';
const cssText = 'body { color: rgb(13, 17, 29); }';
const webAssets = new Map([
  ['web__index.html', `<!doctype html><html><head><link rel="stylesheet" href="/assets/${updateCss}"></head><body><script type="module" src="/assets/${updateJs}"></script></body></html>`],
  [`web__assets__${updateCss}`, cssText],
  [`web__assets__${updateJs}`, 'export {};'],
]);
for (const [name, value] of webAssets) fs.writeFileSync(path.join(assetsDir, name), value);

const curAssetName = isWin ? 'daumhostd-windows-x86_64.exe' : 'daumhostd-linux-x86_64';
const otherAssetName = isWin ? 'daumhostd-linux-x86_64' : 'daumhostd-windows-x86_64.exe';

// 1. Valid multi-platform release
fs.copyFileSync(assetDaemon, path.join(assetsDir, curAssetName));
fs.writeFileSync(path.join(assetsDir, otherAssetName), Buffer.from('OTHER-PLATFORM-PLACEHOLDER'));
const releaseJsonPath = path.join(assetsDir, 'release.json');
const checksumsPath = path.join(assetsDir, 'SHA256SUMS.txt');

const buildRes = spawnSync(
  process.execPath,
  [
    path.join(rootDir, 'scripts', 'release_manifest.mjs'),
    'build',
    '--version',
    nextValidVer,
    '--channel',
    nextValidVer.includes('-') ? 'preview' : 'stable',
    '--assets-dir',
    assetsDir,
    '--out',
    releaseJsonPath,
    '--checksums',
    checksumsPath,
  ],
  { env: { ...process.env, DAUMHOST_RELEASE_PRIVATE_KEY: privPem }, encoding: 'utf8' }
);
if (buildRes.status !== 0) throw new Error(`release_manifest build failed:\n${buildRes.stdout}\n${buildRes.stderr}`);

const verifyRes = spawnSync(
  process.execPath,
  [
    path.join(rootDir, 'scripts', 'release_manifest.mjs'),
    'verify',
    '--manifest',
    releaseJsonPath,
    '--assets-dir',
    assetsDir,
  ],
  { env: { ...process.env, DAUMHOST_RELEASE_PUBLIC_KEY: pubPem }, encoding: 'utf8' }
);
if (verifyRes.status !== 0) throw new Error(`release_manifest verify failed:\n${verifyRes.stdout}\n${verifyRes.stderr}`);

const releaseJsonText = fs.readFileSync(releaseJsonPath, 'utf8');
const curAssetBytes = fs.readFileSync(path.join(assetsDir, curAssetName));
const otherAssetBytes = fs.readFileSync(path.join(assetsDir, otherAssetName));

// 2. Tampered signature release
const tamperedEnvelope = JSON.parse(releaseJsonText);
const tamperedManifestObj = JSON.parse(tamperedEnvelope.manifest);
tamperedManifestObj.version = tamperedVer;
tamperedEnvelope.manifest = JSON.stringify(tamperedManifestObj);
const tamperedReleaseJsonText = JSON.stringify(tamperedEnvelope);

// 3. Validly signed CORRUPT native binary (real ELF/PE magic header, broken body -> real exec failure!)
const corruptPayload = isWin
  ? Buffer.concat([Buffer.from('MZ'), Buffer.alloc(128, 0xff)])
  : Buffer.concat([Buffer.from([0x7f, 0x45, 0x4c, 0x46]), Buffer.alloc(128, 0xff)]);
fs.writeFileSync(path.join(corruptAssetsDir, curAssetName), corruptPayload);
const corruptJsonPath = path.join(corruptAssetsDir, 'release.json');
const buildCorrupt = spawnSync(
  process.execPath,
  [
    path.join(rootDir, 'scripts', 'release_manifest.mjs'),
    'build',
    '--version',
    corruptVer,
    '--channel',
    'stable',
    '--assets-dir',
    corruptAssetsDir,
    '--out',
    corruptJsonPath,
  ],
  { env: { ...process.env, DAUMHOST_RELEASE_PRIVATE_KEY: privPem }, encoding: 'utf8' }
);
if (buildCorrupt.status !== 0) throw new Error(`corrupt manifest build failed: ${buildCorrupt.stderr}`);
const corruptReleaseJsonText = fs.readFileSync(corruptJsonPath, 'utf8');

function resign(version, omitDaemon = false) {
  const manifest = JSON.parse(JSON.parse(releaseJsonText).manifest);
  manifest.version = version;
  if (omitDaemon) delete manifest.files[targetRelName];
  const body = JSON.stringify(manifest);
  return JSON.stringify({ manifest: body, signature: crypto.sign(null, Buffer.from(body), privPem).toString('base64') });
}
const mismatchRelease = resign(mismatchVer);
const missingRelease = resign(missingVer, true);
const releases = {
  valid: [nextValidVer, releaseJsonText],
  tampered: [tamperedVer, tamperedReleaseJsonText],
  corrupt: [corruptVer, corruptReleaseJsonText],
  mismatch: [mismatchVer, mismatchRelease],
  missing: [missingVer, missingRelease],
};
let serveMode = 'valid';
const cssAsset = `web__assets__${updateCss}`;
const cssPrefix = 12;
let interruptedCss = false;
const seenRanges = [];

let mockBase = '';
const server = http.createServer((req, res) => {
  if (req.url?.startsWith('/repos/daum110715/daumhost/releases')) {
    const [version, relJson] = releases[serveMode];
    const tag = `v${version}`;
    const binSize = serveMode === 'corrupt' ? corruptPayload.length : curAssetBytes.length;
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(
      JSON.stringify([
        {
          tag_name: tag,
          name: `Release ${tag}`,
          body: 'Automated release verification',
          draft: false,
          prerelease: version.includes('-'),
          published_at: new Date().toISOString(),
          html_url: `${mockBase}/releases/${tag}`,
          assets: [
            { name: 'release.json', browser_download_url: `${mockBase}/dl/release.json`, size: relJson.length },
            { name: curAssetName, browser_download_url: `${mockBase}/dl/${curAssetName}`, size: binSize },
            { name: otherAssetName, browser_download_url: `${mockBase}/dl/${otherAssetName}`, size: otherAssetBytes.length },
            ...Array.from(webAssets, ([name, text]) => ({
              name, browser_download_url: `${mockBase}/dl/${name}`, size: Buffer.byteLength(text),
            })),
          ],
        },
      ])
    );
    return;
  }
  if (req.url === '/dl/release.json') {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(releases[serveMode][1]);
    return;
  }
  if (req.url === `/dl/${curAssetName}`) {
    res.writeHead(200, { 'content-type': 'application/octet-stream' });
    res.end(serveMode === 'corrupt' ? corruptPayload : curAssetBytes);
    return;
  }
  if (req.url === `/dl/${otherAssetName}`) {
    res.writeHead(200, { 'content-type': 'application/octet-stream' });
    res.end(otherAssetBytes);
    return;
  }
  const releaseAsset = req.url?.replace(/^\/dl\//, '');
  const webAsset = webAssets.get(releaseAsset);
  if (serveMode === 'valid' && releaseAsset === cssAsset) {
    const payload = Buffer.from(cssText);
    seenRanges.push(req.headers.range ?? null);
    if (!interruptedCss) {
      interruptedCss = true;
      res.writeHead(200, { 'content-length': payload.length });
      res.write(payload.subarray(0, cssPrefix));
      setTimeout(() => res.destroy(), 350);
      return;
    }
    if (req.headers.range !== `bytes=${cssPrefix}-`) {
      res.writeHead(400).end('Expected the existing CSS prefix to be resumed');
      return;
    }
    res.writeHead(206, {
      'content-range': `bytes ${cssPrefix}-${payload.length - 1}/${payload.length}`,
      'content-length': payload.length - cssPrefix,
    });
    res.end(payload.subarray(cssPrefix));
    return;
  }
  if (webAsset !== undefined) {
    res.writeHead(200, { 'content-type': 'application/octet-stream' });
    res.end(webAsset);
    return;
  }
  res.writeHead(404);
  res.end();
});

await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
mockBase = `http://127.0.0.1:${server.address().port}`;

// Never drive an existing developer's daemon on a fixed port.
const listeners = [net.createServer(), net.createServer()];
const [workerPort, uiPort] = await Promise.all(listeners.map((s) =>
  new Promise((resolve, reject) => {
    s.once('error', reject);
    s.listen(0, '127.0.0.1', () => resolve(s.address().port));
  })
));
await Promise.all(listeners.map((s) => new Promise((resolve) => s.close(resolve))));

async function waitForHttp(url, timeoutMs = 15_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(url);
      if (r.ok) return;
    } catch {}
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Timed out waiting for ${url}`);
}

async function postJson(url, body, headers = {}) {
  const res = await fetch(url, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  return { ok: res.ok, status: res.status, json: text ? JSON.parse(text) : null };
}

function startDaemon(extraEnv = {}) {
  const env = {
    ...process.env,
    APPDATA: path.join(tmpRoot, 'profile-roaming'),
    LOCALAPPDATA: path.join(tmpRoot, 'profile-local'),
    HOME: path.join(tmpRoot, 'profile-home'),
    DAUMHOST_DESKTOP_EXE: '',
    NO_PROXY: 'localhost,127.0.0.1,::1',
    no_proxy: 'localhost,127.0.0.1,::1',
    DAUMHOST_UPDATE_API_BASE: mockBase,
    DAUMHOST_UPDATE_INSTALL_DIR: installDir,
    DAUMHOST_UPDATE_PLATFORM: curPlatform,
    ...extraEnv,
  };
  if (!useCompiledPubKey) {
    env.DAUMHOST_UPDATE_PUBKEY = pubPem;
  }
  return spawn(
    installedBin,
    ['--port', String(workerPort), '--ui-port', String(uiPort), '--data-dir', dataDir, '--web-dist', servedWeb],
    { env, stdio: ['ignore', 'pipe', 'pipe'] }
  );
}

async function getToken() {
  const html = await (await fetch(`http://127.0.0.1:${uiPort}/`)).text();
  const m = html.match(/__DAUMHOST_LOCAL_TOKEN__="([^"]+)"/);
  if (!m) throw new Error('Missing __DAUMHOST_LOCAL_TOKEN__');
  return m[1];
}

let proc = null;
try {
  // 1. Check & apply real signed release -> verifies Ed25519 + SHA-256 + platform filter + real `--version` self-check
  proc = startDaemon({ DAUMHOST_SUPERVISED: '1' });
  await waitForHttp(`http://127.0.0.1:${uiPort}/state`);
  let token = await getToken();

  if (nextValidVer.includes('-')) {
    await postJson(`http://127.0.0.1:${uiPort}/update/channel`, { channel: 'preview' }, { 'x-daumhost': '1' });
  }
  const check1 = await postJson(`http://127.0.0.1:${uiPort}/update/check`, undefined, { 'x-daumhost': '1' });
  if (!check1.ok || check1.json?.update?.available?.version !== nextValidVer) {
    throw new Error(`Expected ${nextValidVer} available, got: ${JSON.stringify(check1)}`);
  }

  const updates = [];
  const updateUrl = `http://127.0.0.1:${uiPort}`;
  const timer = setInterval(async () => {
    try {
      const current = await (await fetch(`${updateUrl}/state`)).json();
      if (current.update?.progress) updates.push(current.update.progress);
    } catch {}
  }, 40);
  let apply1;
  try {
    apply1 = await postJson(`${updateUrl}/update/apply`, undefined, {
      'x-daumhost': '1',
      'x-shell-local': token,
    });
  } finally {
    clearInterval(timer);
  }
  if (seenRanges.length !== 2 || seenRanges[0] !== null || seenRanges[1] !== `bytes=${cssPrefix}-` ||
      !updates.some((p) => p.file === updateCss && p.phase === 'download' && p.bytes_done > 0 &&
        p.bytes_done < p.bytes_total && p.files_done < p.files_total && p.attempt === 2)) {
    throw new Error('Expected HTTP resume and live byte/file/retry progress after interrupted CSS download');
  }
  console.log('[e2e_release_verify] Download resumed at the exact byte offset and exposed progress over /state.');
  if (!apply1.ok || apply1.json?.outcome?.rolled_back) {
    throw new Error(`Expected real update apply to succeed, got: ${JSON.stringify(apply1)}`);
  }

  if (fs.statSync(installedBin, { bigint: true }).ino === originalFileId) {
    throw new Error('The running executable was not replaced by the newly staged file');
  }
  const verCheck = spawnSync(installedBin, ['--version'], { encoding: 'utf8' });
  if (verCheck.status !== 0 || verCheck.stdout.trim() !== `daumhostd ${nextValidVer}`) {
    throw new Error(`Installed binary failed --version: ${verCheck.stderr}`);
  }
  if (fs.existsSync(path.join(installDir, otherRelName))) {
    throw new Error(`Platform filter failed: ${otherRelName} should NOT have been installed on ${curPlatform}`);
  }
  const baseUrl = `http://127.0.0.1:${uiPort}`;
  const installedHtml = await (await fetch(baseUrl)).text();
  const css = await fetch(`${baseUrl}/assets/${updateCss}`);
  if (!installedHtml.includes(`href="/assets/${updateCss}"`) ||
      !css.ok || !css.headers.get('content-type')?.startsWith('text/css') ||
      (await css.text()) !== cssText || apply1.json?.state?.update?.pending_version !== nextValidVer ||
      apply1.json?.state?.version?.name === nextValidVer) {
    throw new Error('The installed Web entry and CSS URL do not agree, or restart is not shown as pending');
  }
  console.log(`[e2e_release_verify] 1. Verified signed release.json (v${nextValidVer}), platform filter (${curPlatform}), real binary install & --version check.`);

  // 2. Verify supervised POST /update/restart exits cleanly with exit code 42 (desktop supervisor contract)
  const exitCodePromise = new Promise((resolve) => proc.on('exit', (code) => resolve(code)));
  const restartRes = await postJson(`http://127.0.0.1:${uiPort}/update/restart`, undefined, {
    'x-daumhost': '1',
    'x-shell-local': token,
  });
  const exitCode = await exitCodePromise;
  proc = null;
  if (!restartRes.ok || exitCode !== 42) {
    throw new Error(`Expected supervised /update/restart to exit 42, got status=${restartRes.status} exitCode=${exitCode}`);
  }
  console.log('[e2e_release_verify] 2. Verified supervised /update/restart exits with code 42 for desktop supervisor respawn.');

  // 3. Restart from installed binary, verify manual rollback restores original marker
  proc = startDaemon();
  await waitForHttp(`http://127.0.0.1:${uiPort}/state`);
  token = await getToken();

  const restarted = await (await fetch(`http://127.0.0.1:${uiPort}/state`)).json();
  if (restarted.version.name !== nextValidVer) throw new Error('Restarted daemon is not the signed new version');
  const rb = await postJson(`http://127.0.0.1:${uiPort}/update/rollback`, undefined, {
    'x-daumhost': '1',
    'x-shell-local': token,
  });
  if (!rb.ok || !fs.readFileSync(installedBin).equals(originalBytes)) {
    throw new Error(`Rollback failed to restore original file: ${JSON.stringify(rb)}`);
  }
  const repeat = await postJson(`http://127.0.0.1:${uiPort}/update/rollback`, undefined, {
    'x-daumhost': '1', 'x-shell-local': token,
  });
  if (repeat.ok || rb.json?.state?.update?.rollback_version != null ||
      rb.json?.state?.autoUpdate !== false ||
      fs.existsSync(path.join(installDir, 'release.json')) ||
      fs.existsSync(path.join(servedWeb, 'assets', updateCss)) ||
      fs.readFileSync(path.join(servedWeb, 'index.html'), 'utf8') !== previousIndex) {
    throw new Error('Rollback did not restore the original Web/manifest state or still allows repetition');
  }
  console.log('[e2e_release_verify] 3. Verified manual rollback restores prior version.');

  // Resume the rolled-back binary before testing further releases; its real version
  // must agree with the rollback receipt, rather than the still-running newer image.
  const afterRollbackExit = new Promise(resolve => proc.once('exit', resolve));
  proc.kill();
  await afterRollbackExit;
  proc = startDaemon();
  await waitForHttp(`http://127.0.0.1:${uiPort}/state`);
  token = await getToken();
  const restored = await (await fetch(`http://127.0.0.1:${uiPort}/state`)).json();
  if (restored.version.name !== curVerOut.stdout.trim().split(' ').at(-1)) throw new Error('Rollback version mismatch');

  // 4. Verify tampered signature is strictly rejected (install_dir untouched)
  serveMode = 'tampered';
  await postJson(`http://127.0.0.1:${uiPort}/update/check`, undefined, { 'x-daumhost': '1' });
  const applyTampered = await postJson(`http://127.0.0.1:${uiPort}/update/apply`, undefined, {
    'x-daumhost': '1',
    'x-shell-local': token,
  });
  if (applyTampered.ok || !fs.readFileSync(installedBin).equals(originalBytes)) {
    throw new Error(`Tampered signature should have been rejected: ${JSON.stringify(applyTampered)}`);
  }
  console.log('[e2e_release_verify] 4. Verified tampered Ed25519 signature is rejected without modifying install_dir.');

  // 5. Verify REAL corrupt native binary (no simulated failure flag!) triggers real exec failure & automatic rollback
  serveMode = 'corrupt';
  await postJson(`http://127.0.0.1:${uiPort}/update/check`, undefined, { 'x-daumhost': '1' });
  const applyCorrupt = await postJson(`http://127.0.0.1:${uiPort}/update/apply`, undefined, {
    'x-daumhost': '1',
    'x-shell-local': token,
  });
  if (!applyCorrupt.json?.outcome?.rolled_back || !fs.readFileSync(installedBin).equals(originalBytes)) {
    throw new Error(`Expected real corrupt binary to trigger automatic rollback: ${JSON.stringify(applyCorrupt)}`);
  }
  console.log('[e2e_release_verify] 5. Verified real corrupt native binary fails --version self-check and automatically rolls back.');
  for (const mode of ['mismatch', 'missing']) {
    serveMode = mode;
    const base = `http://127.0.0.1:${uiPort}`;
    const checked = await postJson(base + '/update/check', undefined, { 'x-daumhost': '1' });
    if (!checked.ok || checked.json.update.available.version !== releases[mode][0]) throw new Error('candidate missing');
    const applied = await postJson(base + '/update/apply', undefined, { 'x-daumhost': '1', 'x-shell-local': token });
    if (mode === 'mismatch' ? !applied.json?.outcome?.rolled_back : applied.ok) {
      throw new Error(`Expected ${mode} release to fail: ${JSON.stringify(applied)}`);
    }
    const state = await (await fetch(base + '/state')).json();
    if (state.update.pending_version != null || !fs.readFileSync(installedBin).equals(originalBytes)) {
      throw new Error(`Failed ${mode} release changed installed version or requested restart`);
    }
    console.log(`[e2e_release_verify] Verified signed ${mode} release rejected and previous version preserved.`);
  }
  console.log('[e2e_release_verify] ALL RELEASE VERIFICATION CHECKS PASSED.');
} finally {
  if (proc && proc.exitCode === null && proc.signalCode === null) {
    const closed = new Promise((resolve) => proc.once('close', resolve));
    proc.kill();
    await closed;
  }
  server.close();
  fs.rmSync(tmpRoot, { recursive: true, force: true });
}
