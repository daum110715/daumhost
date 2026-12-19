import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { chromium } from 'playwright';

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
const webDist = path.resolve(rootDir, process.env.DAUMHOST_WEB_DIST || 'apps/web/dist');

const artifactsDir = path.resolve(rootDir, process.env.CI_ARTIFACTS_DIR || 'ci-artifacts');
const logsDir = path.join(artifactsDir, 'logs');
const shotsDir = path.join(artifactsDir, 'screenshots');
fs.mkdirSync(logsDir, { recursive: true });
fs.mkdirSync(shotsDir, { recursive: true });

const logLines = [];
function log(msg) {
  const line = `[${new Date().toISOString()}] ${msg}`;
  console.log(line);
  logLines.push(line);
}

const workerPort = Number(process.env.E2E_UI_WORKER_PORT || 17710);
const uiPort = Number(process.env.E2E_UI_PORT || 17810);
const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'daumhost-e2e-ui-'));
const dataDir = path.join(tmpRoot, 'data');
const wsDir = path.join(tmpRoot, 'ws');
const srcDir = path.join(tmpRoot, 'src');
const outDir = path.join(tmpRoot, 'out');
fs.mkdirSync(dataDir, { recursive: true });
fs.mkdirSync(wsDir, { recursive: true });
fs.mkdirSync(srcDir, { recursive: true });
fs.mkdirSync(outDir, { recursive: true });

const presetScript = [
  "const fs=require('fs'),path=require('path');",
  "const job=process.argv[1];",
  "fs.mkdirSync(path.join(job,'out'),{recursive:true});",
  "const data=fs.readFileSync(path.join(job,'input.txt'),'utf8');",
  "fs.writeFileSync(path.join(job,'out','result.txt'),data);",
  "console.log('UI_PRESET_OK');"
].join('');

fs.writeFileSync(
  path.join(wsDir, 'daumhost.json'),
  JSON.stringify(
    {
      presets: {
        echo_copy: {
          description: 'UI E2E preset',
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
fs.writeFileSync(path.join(srcDir, 'input.txt'), 'hello-from-ui-e2e\n');

const daemonLogStream = fs.createWriteStream(path.join(logsDir, 'daemon-ui.log'));
const daemon = spawn(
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
  { stdio: ['ignore', 'pipe', 'pipe'] }
);
daemon.stdout.pipe(daemonLogStream);
daemon.stderr.pipe(daemonLogStream);

async function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

async function waitForUi() {
  for (let i = 0; i < 60; i++) {
    try {
      const res = await fetch(`http://127.0.0.1:${uiPort}/state`);
      if (res.ok) return;
    } catch {
      // retry
    }
    await sleep(200);
  }
  throw new Error('Timed out waiting for daumhostd UI server');
}

function runCli(args) {
  const res = spawnSync(cliBin, args, {
    env: { ...process.env, DAUMHOST_PORT: String(workerPort) },
    encoding: 'utf8',
    timeout: 60_000,
  });
  if (res.status !== 0) {
    throw new Error(`CLI failed (${res.status}): ${res.stdout} ${res.stderr}`);
  }
  return res.stdout;
}

let browser;
try {
  await waitForUi();
  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  const consoleErrors = [];
  page.on('pageerror', (e) => consoleErrors.push(e.message));

  await page.goto(`http://127.0.0.1:${uiPort}/`, { waitUntil: 'networkidle' });
  await page.locator('button[data-page="home"]').waitFor({ state: 'visible', timeout: 10_000 });
  await page.locator('button[data-page="home"]').click();
  await page.locator('#state-word').waitFor({ state: 'visible', timeout: 10_000 });
  await page.screenshot({ path: path.join(shotsDir, '01-overview.png'), fullPage: true });
  log('Captured 01-overview.png');

  // Toggle pause & resume via real UI buttons
  await page.getByRole('button', { name: '暂停接收任务' }).click();
  await page.getByRole('button', { name: '恢复接收任务' }).waitFor({ timeout: 5000 });
  await page.getByRole('button', { name: '恢复接收任务' }).click();
  await page.getByRole('button', { name: '暂停接收任务' }).waitFor({ timeout: 5000 });
  log('Verified Pause/Resume UI controls.');

  // Switch theme in Settings -> Machine
  await page.locator('button[data-group="settings"]').click();
  await page.locator('button[data-page="machine"]').click();
  await page.locator('button[data-theme-name="cream"]').click();
  await page.waitForFunction(
    () => document.documentElement.getAttribute('data-theme') === 'cream'
  );
  await page.screenshot({ path: path.join(shotsDir, '02-settings-cream.png'), fullPage: true });
  log('Captured 02-settings-cream.png');
  await page.locator('button[data-theme-name="plum"]').click();

  // Enable workspace management & shell via UI Access tab
  await page.locator('button[data-page="access"]').click();
  await page.locator('button[data-manage="allow"]').click();
  await page.locator('#confirm-yes').click();
  await page.waitForFunction(
    () => document.querySelector('button[data-manage="allow"]')?.getAttribute('aria-pressed') === 'true',
    { timeout: 5000 }
  );
  await page.locator('#shell-enabled').click();
  await page.waitForFunction(
    () => document.querySelector('#shell-enabled')?.checked === true,
    { timeout: 5000 }
  );
  log('Enabled workspace management and shell from UI Access tab.');

  // Run workspace add + preset job via Go CLI
  runCli(['ws', 'add', 'demo', wsDir, '--json']);
  runCli(['run', '--src', srcDir, '--out', outDir, 'demo/echo_copy']);

  // Trigger shell job and approve it by clicking the UI Shell review dialog button
  const shellProc = spawn(cliBin, ['shell', '--workspace', 'demo', 'echo ui-shell-approved'], {
    env: { ...process.env, DAUMHOST_PORT: String(workerPort) },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let shellOut = '';
  shellProc.stdout.on('data', (d) => (shellOut += d.toString()));
  shellProc.stderr.on('data', (d) => (shellOut += d.toString()));

  await page.getByText('服务器请求执行命令').waitFor({ timeout: 10_000 });
  await page.screenshot({ path: path.join(shotsDir, '03-shell-approval.png'), fullPage: true });
  log('Captured 03-shell-approval.png');
  await page.getByRole('button', { name: '仅本次允许' }).click();

  const shellExit = await new Promise((resolve) => shellProc.on('close', resolve));
  if (shellExit !== 0 || !shellOut.includes('ui-shell-approved')) {
    throw new Error(`UI-approved shell failed: exit=${shellExit} out=${shellOut}`);
  }
  log('Verified live Shell approval via UI button.');

  // Verify Gallery view shows collected output
  await page.locator('button[data-page="gallery"]').click();
  await page.locator('#page-gallery .cap', { hasText: 'result.txt' }).waitFor({ timeout: 10_000 });
  await page.screenshot({ path: path.join(shotsDir, '04-gallery.png'), fullPage: true });
  log('Captured 04-gallery.png');

  // Verify Live Feed view
  await page.locator('button[data-page="feed"]').click();
  await page.locator('#page-feed').getByText('daumhostd 已启动').waitFor({ timeout: 10_000 });
  await page.screenshot({ path: path.join(shotsDir, '05-feed.png'), fullPage: true });
  log('Captured 05-feed.png');

  if (consoleErrors.length > 0) {
    throw new Error(`Uncaught page errors: ${consoleErrors.join('; ')}`);
  }
  log('ALL_E2E_UI_CHECKS_PASSED');
} finally {
  if (browser) await browser.close();
  daemon.kill();
  daemonLogStream.end();
  fs.writeFileSync(path.join(logsDir, 'e2e-ui.log'), logLines.join('\n') + '\n');
  fs.rmSync(tmpRoot, { recursive: true, force: true });
}
