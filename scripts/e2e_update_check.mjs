#!/usr/bin/env node
// Exercise update discovery and recovery via a local real daemon and isolated data fixtures.
import crypto from 'node:crypto';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';

const ext = process.platform === 'win32' ? '.exe' : '';
const releaseBin = `target/release/daumhostd${ext}`;
const daemonBin = path.resolve(process.argv[2] || (fs.existsSync(releaseBin) ? releaseBin : `target/debug/daumhostd${ext}`));
const version = spawnSync(daemonBin, ['--version'], { encoding: 'utf8' });
assert.equal(version.status, 0, version.stderr);
const parsed = version.stdout.match(/(\d+)\.(\d+)\.(\d+)/);
assert.ok(parsed, version.stdout);
const [major, minor, patch] = parsed.slice(1).map(Number);
const runningVersion = version.stdout.trim().split(/\s+/).at(-1);
const stable = `${major}.${minor}.${patch + 1}`;
const preview = `${major}.${minor}.${patch + 2}-preview.1`;
const incomplete = `${major}.${minor}.${patch + 3}`;
const desktopVersion = `${major}.${minor}.${patch + 9}`;

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'daumhost-update-check-'));
const dataDir = path.join(tmp, 'data');
fs.mkdirSync(dataDir);
fs.writeFileSync(path.join(dataDir, 'config.json'), JSON.stringify({
  autoUpdate: false, autostart: false, shortcut: false, rest: false,
}));
async function listen(server) {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return server.address().port;
}
async function freePort() {
  const server = net.createServer();
  const port = await listen(server);
  await new Promise((resolve) => server.close(resolve));
  return port;
}

let failed = false;
let delay = 0;
let apiBase;
let assetRequests = 0;
let signedFixture = null;
const server = http.createServer(async (req, res) => {
  if (!req.url.startsWith('/repos/daum110715/daumhost/releases')) {
    assetRequests++;
    const data = signedFixture?.assets.get(req.url);
    if (data) res.writeHead(200).end(data);
    else res.writeHead(404).end();
    return;
  }
  if (signedFixture) {
    res.writeHead(200, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify([signedFixture.release]));
    return;
  }
  if (delay) await sleep(delay);
  if (failed) {
    res.writeHead(503).end();
    return;
  }
  const release = (version, prerelease, complete = true) => ({
    tag_name: `v${version}`,
    prerelease,
    assets: complete ? [{
      name: 'release.json',
      browser_download_url: `${apiBase}/unused/release.json`,
    }] : [],
  });
  res.writeHead(200, { 'Content-Type': 'application/json' });
  res.end(JSON.stringify([
    release(incomplete, false, false),
    release(preview, true),
    release(stable, false),
  ]));
});
let daemon;
try {
  apiBase = `http://127.0.0.1:${await listen(server)}`;
  const workerPort = await freePort();
  let uiPort = await freePort();
  while (uiPort === workerPort) uiPort = await freePort();
  const base = `http://127.0.0.1:${uiPort}`;
  daemon = spawn(daemonBin, [
    '--port', String(workerPort), '--ui-port', String(uiPort),
    '--data-dir', dataDir, '--web-dist', path.resolve('apps/web/dist'),
  ], {
    cwd: tmp,
    env: {
      ...process.env,
      NO_PROXY: '127.0.0.1,localhost',
      no_proxy: '127.0.0.1,localhost',
      DAUMHOST_UPDATE_API_BASE: apiBase,
      DAUMHOST_UPDATE_INSTALL_DIR: tmp,
      DAUMHOST_DESKTOP_EXE: '',
      DAUMHOST_SUPERVISED: '0',
      DAUMHOST_DESKTOP_VERSION: desktopVersion,
    },
    stdio: ['ignore', 'ignore', 'inherit'],
  });

  async function state() {
    const res = await fetch(`${base}/state`, { signal: AbortSignal.timeout(2000) });
    assert.ok(res.ok);
    return res.json();
  }
  const deadline = Date.now() + 15000;
  while (true) {
    try { await state(); break; } catch (e) {
      if (daemon.exitCode !== null || Date.now() >= deadline) throw e;
      await sleep(100);
    }
  }
  async function post(route, body) {
    const res = await fetch(`${base}${route}`, {
      method: 'POST',
      headers: { 'x-daumhost': '1', 'content-type': 'application/json' },
      body: body ? JSON.stringify(body) : undefined,
      signal: AbortSignal.timeout(5000),
    });
    return { status: res.status, json: await res.json() };
  }

  const first = await post('/update/check');
  assert.equal(first.status, 200);
  assert.equal(first.json.desktopVersion, desktopVersion);
  assert.notEqual(first.json.version.name, first.json.desktopVersion);
  assert.equal(first.json.update.available.version, stable);

  failed = true;
  assert.equal((await post('/update/check')).status, 400);
  let next = await state();
  assert.equal(next.update.state, 'error');
  assert.equal(next.update.available, null);

  failed = false;
  delay = 1000;
  const checking = post('/update/check');
  for (let i = 0; i < 20; i++) {
    next = await state();
    if (next.update.state === 'checking') break;
    await sleep(20);
  }
  assert.equal(next.update.state, 'checking');
  assert.equal(next.update.available, null);
  assert.equal((await post('/update/channel', { channel: 'preview' })).status, 400);
  assert.equal((await checking).json.update.available.version, stable);

  delay = 0;
  const switched = await post('/update/channel', { channel: 'preview' });
  assert.equal(switched.status, 200);
  assert.equal(switched.json.updateChannel, 'preview');
  assert.equal(switched.json.update.available, null);
  assert.equal(switched.json.update.at, null);

  const previewCheck = await post('/update/check');
  assert.equal(previewCheck.status, 200);
  assert.equal(previewCheck.json.update.available.version, preview);
  assert.equal(assetRequests, 0);
  console.log('PASS: incomplete releases, failed re-check, concurrent channel switch, preview selection; no asset downloads');

  // Install only ordinary fixture data through the signed updater, with a real I/O
  // blocker preventing the external desktop copy. No actual application is installed.
  const stopped = once(daemon, 'exit');
  daemon.kill();
  await stopped;
  const aliasCase = path.join(tmp, 'alias-case');
  const aliasData = path.join(aliasCase, 'data');
  const aliasInstall = path.join(aliasCase, 'install');
  const desktopDir = path.join(aliasCase, 'desktop');
  const desktopRel = `daumhost-desktop${ext}`;
  const aliasPath = path.join(desktopDir, desktopRel);
  for (const dir of [aliasData, aliasInstall, desktopDir]) fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(aliasData, 'config.json'), JSON.stringify({ autoUpdate: false, autostart: false, shortcut: false }));
  fs.writeFileSync(path.join(aliasInstall, 'fixture-only.txt'), 'old-backend-fixture');
  fs.writeFileSync(aliasPath, 'old-desktop-fixture');
  fs.mkdirSync(path.join(desktopDir, 'daumhost-desktop.new.tmp'));
  const keys = crypto.generateKeyPairSync('ed25519');
  const payload = Buffer.from('new-fixture-file');
  const payloadInfo = {
    sha256: crypto.createHash('sha256').update(payload).digest('hex'),
    size: payload.length, asset: 'fixture.bin', executable: false,
  };
  const prevDaemon = path.resolve(process.argv[3] || `target/update-test-fixture/daumhostd${ext}`);
  const nativePayload = fs.readFileSync(daemonBin);
  const nativeInfo = {
    sha256: crypto.createHash('sha256').update(nativePayload).digest('hex'),
    size: nativePayload.length, asset: 'fixture-daemon', executable: true,
  };
  const manifest = JSON.stringify({ name: 'daumhost', version: runningVersion, channel: 'stable',
    files: { 'fixture-only.txt': payloadInfo, [desktopRel]: payloadInfo, [`daumhostd${ext}`]: nativeInfo },
  });
  const envelope = JSON.stringify({ manifest,
    signature: crypto.sign(null, Buffer.from(manifest), keys.privateKey).toString('base64'),
  });
  signedFixture = {
    release: { tag_name: `v${runningVersion}`, assets: [
      { name: 'release.json', browser_download_url: apiBase + '/fixture/release.json' },
      { name: 'fixture.bin', browser_download_url: apiBase + '/fixture/fixture.bin' },
      { name: 'fixture-daemon', browser_download_url: apiBase + '/fixture/fixture-daemon' },
    ] },
    assets: new Map([['/fixture/release.json', envelope], ['/fixture/fixture.bin', payload], ['/fixture/fixture-daemon', nativePayload]]),
  };
  daemon = spawn(prevDaemon, [
    '--port', String(workerPort), '--ui-port', String(uiPort),
    '--data-dir', aliasData, '--web-dist', path.resolve('apps/web/dist'),
  ], {
    cwd: aliasCase,
    env: { ...process.env, NO_PROXY: '127.0.0.1,localhost', no_proxy: '127.0.0.1,localhost',
      DAUMHOST_UPDATE_API_BASE: apiBase, DAUMHOST_UPDATE_INSTALL_DIR: aliasInstall,
      DAUMHOST_DESKTOP_EXE: aliasPath, DAUMHOST_SUPERVISED: '0',
      DAUMHOST_UPDATE_PUBKEY: keys.publicKey.export({ type: 'spki', format: 'pem' }).toString(),
    },
    stdio: ['ignore', 'ignore', 'inherit'],
  });
  const aliasDeadline = Date.now() + 15000;
  while (true) {
    try { next = await state(); break; } catch (e) {
      if (daemon.exitCode !== null || Date.now() >= aliasDeadline) throw e;
      await sleep(100);
    }
  }
  assert.equal((await post('/update/check')).json.update.available.version, runningVersion);
  const fixtureIndex = await (await fetch(base + '/')).text();
  const fixtureToken = fixtureIndex.match(/__DAUMHOST_LOCAL_TOKEN__=(".*?")/);
  assert.ok(fixtureToken);
  const applyFixture = await fetch(base + '/update/apply', {
    method: 'POST',
    headers: { 'x-daumhost': '1', 'x-shell-local': JSON.parse(fixtureToken[1]) },
    signal: AbortSignal.timeout(60000),
  });
  assert.equal(applyFixture.status, 200);
  const aliasResult = await applyFixture.json();
  assert.equal(aliasResult.ok, false);
  assert.equal(aliasResult.outcome.rolled_back, true);
  assert.match(aliasResult.outcome.message, /桌面客户端原地更新失败/);
  assert.equal(aliasResult.state.update.state, 'rolled_back');
  assert.equal(aliasResult.state.update.pending_version, null);
  assert.equal(aliasResult.state.update.rollback_version, null);
  assert.equal(fs.readFileSync(path.join(aliasInstall, 'fixture-only.txt'), 'utf8'), 'old-backend-fixture');
  assert.equal(fs.readFileSync(aliasPath, 'utf8'), 'old-desktop-fixture');
  assert.equal(fs.existsSync(path.join(aliasInstall, 'release.json')), false);
  assert.ok(assetRequests > 0);
  const priorAssetRequests = assetRequests;
  console.log('PASS: desktop copy I/O error returns ok:false, rolls back both fixtures, and never schedules restart');
  const aliasStopped = once(daemon, 'exit');
  daemon.kill();
  await aliasStopped;
  signedFixture = null;

  // Restart only fixture daemons sharing data but pointing to different installations.
  // The persisted receipt must reject the wrong backend or desktop before any writes.
  const backupDir = path.join(tmp, 'backup-recovery-fixture');
  const originalDesktopDir = path.join(tmp, 'recovery-desktop');
  const wrongInstall = path.join(tmp, 'wrong-install');
  for (const dir of [backupDir, originalDesktopDir, wrongInstall]) fs.mkdirSync(dir);
  const originalDesktop = path.join(originalDesktopDir, desktopRel);
  const wrongDesktop = path.join(wrongInstall, desktopRel);
  fs.writeFileSync(path.join(backupDir, 'recovery-fixture.txt'), 'old-file');
  fs.writeFileSync(path.join(backupDir, 'desktop-alias.bak'), 'old-desktop-file');
  fs.writeFileSync(path.join(tmp, 'recovery-fixture.txt'), 'new-file');
  fs.writeFileSync(path.join(tmp, 'recovery-created.txt'), 'newly-created-file');
  fs.writeFileSync(originalDesktop, 'new-desktop-file');
  fs.writeFileSync(path.join(wrongInstall, 'recovery-fixture.txt'), 'different-backend');
  fs.writeFileSync(path.join(wrongInstall, 'recovery-created.txt'), 'different-created');
  fs.writeFileSync(wrongDesktop, 'different-desktop');
  const receiptPath = path.join(dataDir, 'rollback.json');
  const canonical = (p) => path.toNamespacedPath(fs.realpathSync.native(p));
  fs.writeFileSync(receiptPath, JSON.stringify({
    from_version: runningVersion,
    to_version: stable,
    backup_dir: backupDir,
    files: ['recovery-fixture.txt'],
    created_files: ['recovery-created.txt'],
    rolled_back: false,
    recovery_required: true,
    install_root: canonical(tmp),
    desktop_alias_path: canonical(originalDesktop),
  }));
  const configPath = path.join(dataDir, 'config.json');
  fs.writeFileSync(configPath, JSON.stringify({
    ...JSON.parse(fs.readFileSync(configPath, 'utf8')), autoUpdate: true,
  }));
  const receiptBytes = fs.readFileSync(receiptPath);

  const startRecovery = async (installDir, desktopExe) => {
    daemon = spawn(daemonBin, [
      '--port', String(workerPort), '--ui-port', String(uiPort),
      '--data-dir', dataDir, '--web-dist', path.resolve('apps/web/dist'),
    ], {
      cwd: tmp,
      env: {
        ...process.env,
        NO_PROXY: '127.0.0.1,localhost',
        no_proxy: '127.0.0.1,localhost',
        DAUMHOST_UPDATE_API_BASE: apiBase,
        DAUMHOST_UPDATE_INSTALL_DIR: installDir,
        DAUMHOST_DESKTOP_EXE: desktopExe,
        DAUMHOST_SUPERVISED: '0',
      },
      stdio: ['ignore', 'ignore', 'inherit'],
    });
    const recoveryDeadline = Date.now() + 15000;
    let recovered;
    while (true) {
      try { recovered = await state(); break; } catch (e) {
        if (daemon.exitCode !== null || Date.now() >= recoveryDeadline) throw e;
        await sleep(100);
      }
    }
    // This token is for the isolated fixture daemon only.
    const index = await (await fetch(base + '/')).text();
    const localToken = index.match(/__DAUMHOST_LOCAL_TOKEN__=(".*?")/);
    assert.ok(localToken);
    const authorized = async (route) => {
      const res = await fetch(base + route, {
        method: 'POST',
        headers: { 'x-daumhost': '1', 'x-shell-local': JSON.parse(localToken[1]) },
        signal: AbortSignal.timeout(5000),
      });
      return { status: res.status, json: await res.json() };
    };
    return { recovered, authorized };
  };
  for (const [wrongRoot, wrongAlias, reason] of [
    [wrongInstall, originalDesktop, '另一处后台安装'],
    [tmp, wrongDesktop, '另一处桌面安装'],
  ]) {
    const misplaced = await startRecovery(wrongRoot, wrongAlias);
    assert.equal(misplaced.recovered.update.state, 'recovery_required');
    assert.equal(misplaced.recovered.autoUpdate, true);
    const configBytes = fs.readFileSync(configPath);
    const denied = await misplaced.authorized('/update/rollback');
    assert.equal(denied.status, 400);
    assert.match(denied.json.error, new RegExp(reason));
    assert.deepEqual(fs.readFileSync(configPath), configBytes);
    assert.deepEqual(fs.readFileSync(receiptPath), receiptBytes);
    assert.equal(fs.readFileSync(path.join(wrongInstall, 'recovery-fixture.txt'), 'utf8'), 'different-backend');
    assert.equal(fs.readFileSync(path.join(wrongInstall, 'recovery-created.txt'), 'utf8'), 'different-created');
    assert.equal(fs.readFileSync(wrongDesktop, 'utf8'), 'different-desktop');
    assert.equal(fs.readFileSync(path.join(tmp, 'recovery-fixture.txt'), 'utf8'), 'new-file');
    assert.equal(fs.readFileSync(path.join(tmp, 'recovery-created.txt'), 'utf8'), 'newly-created-file');
    assert.equal(fs.readFileSync(originalDesktop, 'utf8'), 'new-desktop-file');
    const misplacedExit = once(daemon, 'exit');
    daemon.kill();
    await misplacedExit;
  }
  console.log('PASS: wrong backend and desktop installations preserve both sets of files, receipt and auto-update configuration');

  const correct = await startRecovery(tmp, originalDesktop);
  next = correct.recovered;
  const authorized = correct.authorized;
  assert.equal(next.update.state, 'recovery_required');
  assert.equal(next.update.pending_version, null);
  assert.equal(next.update.available, null);
  assert.equal(next.update.rollback_version, runningVersion);
  assert.equal((await post('/update/check')).status, 400);
  assert.equal((await post('/update/channel', { channel: 'stable' })).status, 400);
  const refusedRestart = await authorized('/update/restart');
  assert.equal(refusedRestart.status, 400);
  const refusedApply = await authorized('/update/apply');
  assert.equal(refusedApply.json.ok, false);
  assert.equal(refusedApply.json.recovery_required, true);
  assert.equal(refusedApply.json.state.update.state, 'recovery_required');
  assert.equal(daemon.exitCode, null);

  const restored = await authorized('/update/rollback');
  assert.equal(restored.status, 200);
  assert.equal(restored.json.ok, true);
  assert.equal(restored.json.state.update.state, 'rolled_back');
  assert.equal(restored.json.state.update.pending_version, runningVersion);
  assert.equal(restored.json.state.update.rollback_version, null);
  assert.equal(restored.json.state.autoUpdate, false);
  assert.equal(fs.readFileSync(path.join(tmp, 'recovery-fixture.txt'), 'utf8'), 'old-file');
  assert.equal(fs.existsSync(path.join(tmp, 'recovery-created.txt')), false);
  assert.equal(fs.readFileSync(originalDesktop, 'utf8'), 'old-desktop-file');
  assert.equal(fs.readFileSync(path.join(wrongInstall, 'recovery-fixture.txt'), 'utf8'), 'different-backend');
  assert.equal(fs.readFileSync(path.join(wrongInstall, 'recovery-created.txt'), 'utf8'), 'different-created');
  assert.equal(fs.readFileSync(wrongDesktop, 'utf8'), 'different-desktop');
  assert.equal(JSON.parse(fs.readFileSync(path.join(dataDir, 'rollback.json'), 'utf8')).recovery_required, false);
  assert.equal(assetRequests, priorAssetRequests);
  console.log('PASS: persisted recovery blocks check, channel, apply and restart; rollback restores old fixture');
} finally {
  if (daemon && daemon.exitCode === null) {
    const exited = once(daemon, 'exit');
    daemon.kill();
    await exited;
  }
  await new Promise((resolve) => server.close(resolve));
  fs.rmSync(tmp, { recursive: true, force: true });
}
