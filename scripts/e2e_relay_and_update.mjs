import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';

const rootDir = process.cwd();
const isWin = process.platform === 'win32';
const exe = (name) => (isWin ? `${name}.exe` : name);

function findBin(envKey, candidates) {
  if (process.env[envKey] && fs.existsSync(process.env[envKey])) {
    return path.resolve(process.env[envKey]);
  }
  for (const rel of candidates) {
    const full = path.resolve(rootDir, rel);
    if (fs.existsSync(full)) return full;
  }
  throw new Error(`Binary not found for ${envKey}: checked ${candidates.join(', ')}`);
}

const daemonBin = findBin('DAUMHOSTD_BIN', [
  `target/release/${exe('daumhostd')}`,
  `target/debug/${exe('daumhostd')}`,
]);
const cliBin = findBin('DAUMHOST_CLI_BIN', [`bin/${exe('daumhost')}`]);
const bridgeBin = findBin('DAUMHOST_BRIDGE_BIN', [`bin/${exe('daumhost-bridge')}`]);
const webDist = path.resolve(rootDir, process.env.DAUMHOST_WEB_DIST || 'apps/web/dist');

const artifactsDir = path.resolve(rootDir, process.env.CI_ARTIFACTS_DIR || 'ci-artifacts');
const logsDir = path.join(artifactsDir, 'logs');
fs.mkdirSync(logsDir, { recursive: true });

const logLines = [];
function log(msg) {
  const line = `[${new Date().toISOString()}] ${msg}`;
  console.log(line);
  logLines.push(line);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitForHttp(url, timeoutMs = 10_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(url);
      if (res.ok || res.status === 401 || res.status === 404) return;
    } catch {
      // retry
    }
    await sleep(150);
  }
  throw new Error(`Timed out waiting for ${url}`);
}

async function postJson(url, body, headers = {}) {
  const res = await fetch(url, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...headers },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const text = await res.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = { raw: text };
  }
  return { status: res.status, ok: res.ok, json };
}

const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'daumhost-e2e-relay-upd-'));
const bridgePort = 17730;
const workerPort = 17731;
const uiPort = 17831;
const bridgeToken = 'e2e-bridge-token-0123456789abcdef';
const pairToken = 'e2e-pair-secret-987654321';
const authKeysFile = path.join(tmpRoot, 'authorized_keys.txt');
const dataDir = path.join(tmpRoot, 'data');
const wsDir = path.join(tmpRoot, 'ws');
const srcDir = path.join(tmpRoot, 'src');
const outDir = path.join(tmpRoot, 'out');
const installDir = path.join(tmpRoot, 'install');
for (const d of [dataDir, wsDir, srcDir, outDir, installDir]) {
  fs.mkdirSync(d, { recursive: true });
}

// Prepare cross-platform workspace preset
const presetScript = [
  "const fs=require('fs'),path=require('path');",
  "const job=process.argv[1];",
  "fs.mkdirSync(path.join(job,'out'),{recursive:true});",
  "const data=fs.readFileSync(path.join(job,'input.txt'),'utf8');",
  "fs.writeFileSync(path.join(job,'out','relay-result.txt'),'RELAY:'+data);",
  "console.log('RELAY_PRESET_OK');"
].join('');
fs.writeFileSync(
  path.join(wsDir, 'daumhost.json'),
  JSON.stringify(
    {
      presets: {
        relay_copy: {
          description: 'Relay bidirectional E2E preset',
          command: [process.execPath, '-e', presetScript, '{job}'],
          upload: ['input.txt'],
          collect: '{job}/out',
        },
      },
    },
    null,
    2
  )
);
fs.writeFileSync(path.join(srcDir, 'input.txt'), 'hello-over-relay\n');

// Prepare mock GitHub Releases server with freshly generated Ed25519 keypair
const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
const pubPem = publicKey.export({ type: 'spki', format: 'pem' }).toString();

function makeSignedManifest(version, channel, payloadBuf) {
  const sha = crypto.createHash('sha256').update(payloadBuf).digest('hex');
  const manifestObj = {
    name: 'daumhost',
    version,
    channel,
    files: {
      'daumhostd.bin': {
        sha256: sha,
        size: payloadBuf.length,
        asset: `daumhostd-${version}.bin`,
      },
    },
  };
  const manifestStr = JSON.stringify(manifestObj);
  const sig = crypto.sign(null, Buffer.from(manifestStr, 'utf8'), privateKey).toString('base64');
  return JSON.stringify({ manifest: manifestStr, signature: sig });
}

const stablePayload = Buffer.from('daumhost-stable-v0.9.1-binary\n');
const previewPayload = Buffer.from('daumhost-preview-v0.9.2-rc.1-binary\n');
const stableManifest = makeSignedManifest('0.9.1', 'stable', stablePayload);
const previewManifest = makeSignedManifest('0.9.2-rc.1', 'preview', previewPayload);
fs.writeFileSync(path.join(installDir, 'daumhostd.bin'), 'original-v0.9.0-binary\n');

let mockGhBase = '';
const ghServer = http.createServer((req, res) => {
  if (req.url?.startsWith('/repos/daum110715/daumhost/releases')) {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(
      JSON.stringify([
        {
          tag_name: 'v0.9.2-rc.1',
          name: 'Preview 0.9.2-rc.1',
          body: 'Preview release notes',
          draft: false,
          prerelease: true,
          published_at: '2026-12-18T12:00:00Z',
          html_url: `${mockGhBase}/releases/v0.9.2-rc.1`,
          assets: [
            { name: 'release.json', browser_download_url: `${mockGhBase}/dl/preview/release.json`, size: previewManifest.length },
            { name: 'daumhostd-0.9.2-rc.1.bin', browser_download_url: `${mockGhBase}/dl/preview/bin`, size: previewPayload.length },
          ],
        },
        {
          tag_name: 'v0.9.1',
          name: 'Stable 0.9.1',
          body: 'Stable release notes',
          draft: false,
          prerelease: false,
          published_at: '2026-12-18T10:00:00Z',
          html_url: `${mockGhBase}/releases/v0.9.1`,
          assets: [
            { name: 'release.json', browser_download_url: `${mockGhBase}/dl/stable/release.json`, size: stableManifest.length },
            { name: 'daumhostd-0.9.1.bin', browser_download_url: `${mockGhBase}/dl/stable/bin`, size: stablePayload.length },
          ],
        },
      ])
    );
    return;
  }
  if (req.url === '/dl/stable/release.json') {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(stableManifest);
    return;
  }
  if (req.url === '/dl/stable/bin') {
    res.writeHead(200, { 'content-type': 'application/octet-stream' });
    res.end(stablePayload);
    return;
  }
  if (req.url === '/dl/preview/release.json') {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(previewManifest);
    return;
  }
  if (req.url === '/dl/preview/bin') {
    res.writeHead(200, { 'content-type': 'application/octet-stream' });
    res.end(previewPayload);
    return;
  }
  res.writeHead(404);
  res.end();
});

await new Promise((resolve) => ghServer.listen(0, '127.0.0.1', resolve));
const ghAddr = ghServer.address();
mockGhBase = `http://127.0.0.1:${ghAddr.port}`;
log(`Mock GitHub Releases server listening at ${mockGhBase}`);

const bridgeLog = fs.createWriteStream(path.join(logsDir, 'bridge-relay.log'));
const bridge = spawn(bridgeBin, [], {
  env: {
    ...process.env,
    BRIDGE_HOST: '127.0.0.1',
    BRIDGE_PORT: String(bridgePort),
    BRIDGE_TOKEN: bridgeToken,
    RELAY_PAIR_TOKEN: pairToken,
    RELAY_AUTHORIZED_KEYS_FILE: authKeysFile,
  },
  stdio: ['ignore', 'pipe', 'pipe'],
});
bridge.stdout.pipe(bridgeLog);
bridge.stderr.pipe(bridgeLog);

let daemon = null;
function startDaemon(extraEnv = {}) {
  const dLog = fs.createWriteStream(path.join(logsDir, 'daemon-relay-update.log'), { flags: 'a' });
  const proc = spawn(
    daemonBin,
    [
      '--port',
      String(workerPort),
      '--ui-port',
      String(uiPort),
      '--data-dir',
      dataDir,
      '--web-dist',
      webDist,
    ],
    {
      env: {
        ...process.env,
        DAUMHOST_UPDATE_API_BASE: mockGhBase,
        DAUMHOST_UPDATE_PUBKEY: pubPem,
        DAUMHOST_UPDATE_INSTALL_DIR: installDir,
        ...extraEnv,
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    }
  );
  proc.stdout.pipe(dLog);
  proc.stderr.pipe(dLog);
  return proc;
}

async function getLocalToken() {
  const html = await (await fetch(`http://127.0.0.1:${uiPort}/`)).text();
  const m = html.match(/__DAUMHOST_LOCAL_TOKEN__="([^"]+)"/);
  if (!m) throw new Error('Missing __DAUMHOST_LOCAL_TOKEN__');
  return m[1];
}

async function waitForRelayState(targetState, timeoutMs = 10_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const st = await (await fetch(`http://127.0.0.1:${uiPort}/state`)).json();
    if (st.relay?.status?.state === targetState) return st;
    await sleep(150);
  }
  const last = await (await fetch(`http://127.0.0.1:${uiPort}/state`)).json();
  throw new Error(`Expected relay state ${targetState}, got ${JSON.stringify(last.relay)}`);
}

try {
  await waitForHttp(`http://127.0.0.1:${bridgePort}/relay/devices`);
  log('1. Go daumhost-bridge relay server is ready.');

  daemon = startDaemon();
  await waitForHttp(`http://127.0.0.1:${uiPort}/state`);
  let token = await getLocalToken();

  // 1a. Unauthorized connect (without pair_token) must be denied
  await postJson(
    `http://127.0.0.1:${uiPort}/config`,
    { relay: { enabled: true, url: `http://127.0.0.1:${bridgePort}`, token: bridgeToken, pair_token: '' } },
    { 'x-daumhost': '1' }
  );
  await waitForRelayState('denied');
  log('2. Verified unauthorized device is rejected by cloud relay.');

  // 1b. Pair with valid pair_token + Ed25519 challenge-response -> state becomes "up"
  await postJson(
    `http://127.0.0.1:${uiPort}/config`,
    { relay: { enabled: true, url: `http://127.0.0.1:${bridgePort}`, token: bridgeToken, pair_token: pairToken } },
    { 'x-daumhost': '1' }
  );
  const upState = await waitForRelayState('up');
  const devPubKey = upState.devicePubKey;
  if (!devPubKey || !fs.readFileSync(authKeysFile, 'utf8').includes(devPubKey)) {
    throw new Error('Expected device Ed25519 public key to be persisted in authorized_keys.txt');
  }
  log(`3. Verified Ed25519 challenge-response auth & pairing (fp=${upState.deviceFingerprint}).`);

  // 1c. Device -> Cloud bidirectional ping & peer list over live relay tunnel
  const pingRes = await postJson(`http://127.0.0.1:${uiPort}/relay/ping`, undefined, { 'x-daumhost': '1' });
  if (!pingRes.ok || !pingRes.json?.ok) throw new Error(`Relay ping failed: ${JSON.stringify(pingRes)}`);
  const peersRes = await postJson(`http://127.0.0.1:${uiPort}/relay/peers`, undefined, { 'x-daumhost': '1' });
  if (!peersRes.ok || !peersRes.json?.peers?.length) throw new Error(`Relay peers failed: ${JSON.stringify(peersRes)}`);
  log('4. Verified Device -> Cloud bidirectional ping and peer discovery.');

  // Enable workspace manage on device for remote cloud CLI test
  await postJson(`http://127.0.0.1:${uiPort}/manage`, { mode: 'allow' }, { 'x-daumhost': '1', 'x-shell-local': token });

  // 1d. Cloud -> Device remote execution strictly via Go Relay (no direct DAUMHOST_PORT!)
  const relayCliEnv = {
    ...process.env,
    DAUMHOST_PORT: '',
    DAUMHOST_RELAY_URL: `http://127.0.0.1:${bridgePort}`,
    DAUMHOST_RELAY_TOKEN: bridgeToken,
  };
  const runRelayCli = (args) => {
    const res = spawnSync(cliBin, args, { env: relayCliEnv, encoding: 'utf8', timeout: 30_000 });
    if (res.status !== 0) {
      throw new Error(`Relay CLI failed (${res.status}): daumhost ${args.join(' ')}\n${res.stdout}\n${res.stderr}`);
    }
    return res.stdout;
  };
  const stOut = JSON.parse(runRelayCli(['status', '--json']));
  if (!stOut.online || stOut.device_id !== upState.deviceId) {
    throw new Error(`Unexpected relay status: ${JSON.stringify(stOut)}`);
  }
  runRelayCli(['ws', 'add', 'relaydemo', wsDir, '--json']);
  runRelayCli(['run', '--src', srcDir, '--out', outDir, 'relaydemo/relay_copy']);
  const outContent = fs.readFileSync(path.join(outDir, 'relay-result.txt'), 'utf8');
  if (!outContent.includes('RELAY:hello-over-relay')) {
    throw new Error(`Unexpected relay collected output: ${outContent}`);
  }
  runRelayCli(['ws', 'remove', 'relaydemo', '--json']);
  log('5. Verified Cloud -> Device full Protocol v2 job streaming & file collection via authenticated Go Relay.');

  // 1e. Revoke device key on cloud relay -> device immediately disconnected & denied on reconnect
  await postJson(
    `http://127.0.0.1:${bridgePort}/relay/revoke`,
    { pubkey: devPubKey },
    { 'X-Relay-Token': bridgeToken }
  );
  // Clear pair_token so reconnect cannot re-pair
  await postJson(
    `http://127.0.0.1:${uiPort}/config`,
    { relay: { enabled: true, url: `http://127.0.0.1:${bridgePort}`, token: bridgeToken, pair_token: '' } },
    { 'x-daumhost': '1' }
  );
  await waitForRelayState('denied');
  log('6. Verified key revocation disconnects device and blocks unauthorized reconnect.');

  // 2a. GitHub Releases Auto-Update: Stable channel selects 0.9.1 (ignores 0.9.2-rc.1)
  const checkStable = await postJson(`http://127.0.0.1:${uiPort}/update/check`, undefined, { 'x-daumhost': '1' });
  if (!checkStable.ok || checkStable.json?.update?.available?.version !== '0.9.1') {
    throw new Error(`Stable update check mismatch: ${JSON.stringify(checkStable.json?.update)}`);
  }
  log('7. Verified Stable channel selects v0.9.1 and ignores prerelease v0.9.2-rc.1.');

  // 2b. Preview channel selects 0.9.2-rc.1
  await postJson(`http://127.0.0.1:${uiPort}/update/channel`, { channel: 'preview' }, { 'x-daumhost': '1' });
  const checkPreview = await postJson(`http://127.0.0.1:${uiPort}/update/check`, undefined, { 'x-daumhost': '1' });
  if (!checkPreview.ok || checkPreview.json?.update?.available?.version !== '0.9.2-rc.1') {
    throw new Error(`Preview update check mismatch: ${JSON.stringify(checkPreview.json?.update)}`);
  }
  log('8. Verified Preview channel selects prerelease v0.9.2-rc.1.');

  // The historical text fixture is not an installable daemon. Real native updates,
  // rollback and signatures are exercised by e2e_release_verify.mjs.
  const applyRes = await postJson(
    `http://127.0.0.1:${uiPort}/update/apply`, undefined,
    { 'x-daumhost': '1', 'x-shell-local': token }
  );
  if (applyRes.ok || fs.readFileSync(path.join(installDir, 'daumhostd.bin'), 'utf8') !== 'original-v0.9.0-binary\n') {
    throw new Error('Signed release without native daemon was not rejected safely');
  }
  log('9. Verified missing native daemon is rejected before modifying files.');
  log('ALL_RELAY_AND_UPDATE_E2E_PASSED');
} finally {
  if (daemon) daemon.kill();
  bridge.kill();
  ghServer.close();
  bridgeLog.end();
  fs.writeFileSync(path.join(logsDir, 'e2e-relay-update.log'), logLines.join('\n') + '\n');
  fs.rmSync(tmpRoot, { recursive: true, force: true });
}
