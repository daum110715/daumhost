#!/usr/bin/env node
// Exercise update discovery through the real daemon, with no remote calls or installations.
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
const server = http.createServer(async (req, res) => {
  if (!req.url.startsWith('/repos/daum110715/daumhost/releases')) {
    assetRequests++;
    res.writeHead(404).end();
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
} finally {
  if (daemon && daemon.exitCode === null) {
    const exited = once(daemon, 'exit');
    daemon.kill();
    await exited;
  }
  await new Promise((resolve) => server.close(resolve));
  fs.rmSync(tmp, { recursive: true, force: true });
}
