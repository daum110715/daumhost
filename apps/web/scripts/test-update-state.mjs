// Render the actual AboutView to verify recovery controls without launching an app.
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer } from 'vite';

const root = fileURLToPath(new URL('..', import.meta.url));
const vite = await createServer({ root, server: { middlewareMode: true, hmr: false }, appType: 'custom' });
try {
  const { AboutView } = await vite.ssrLoadModule('/src/views/SettingsViews.tsx');
  const render = (update) => renderToStaticMarkup(createElement(AboutView, {
    page: 'about',
    state: {
      config: {},
      updateChannel: 'stable',
      autoUpdate: true,
      version: { name: '0.9.0', kind: 'rust-daemon' },
      paths: { log: 'fixture.log' },
      update,
    },
  }));
  const recovery = render({
    state: 'recovery_required',
    message: '更新未完成，请先回滚',
    // Even stale pending/candidate fields cannot enable install/restart during recovery.
    pending_version: '0.9.1',
    available: { version: '0.9.1' },
    rollback_version: '0.9.0',
  });
  assert.match(recovery, /class="primary">回滚至 0\.9\.0/);
  assert.match(recovery, /id="u-check"[^>]*disabled=""/);
  assert.match(recovery, /id="autoupdate"[^>]*disabled=""/);
  assert.doesNotMatch(recovery, /重启应用|下载并安装|重启后切换至/);

  const partial = { phase: 'download', bytes_done: 25, bytes_total: 100, files_done: 1,
    files_total: 3, attempt: 2, file: 'desktop.exe' };
  const downloading = render({ state: 'downloading', progress: partial, available: { version: '0.9.1' } });
  assert.match(downloading, /第 2\/4 步：下载更新文件/);
  assert.match(downloading, /value="25"/);
  assert.match(downloading, /正在重连（第 2 次尝试）/);
  const interrupted = render({ state: 'error', progress: partial });
  assert.match(interrupted, /已中断 • 上次进度/);
  assert.match(interrupted, /中断文件：desktop\.exe/);
  console.log('PASS: active transfer and interrupted transfer render their actual byte percentage and retry state');

  const installed = render({
    state: 'installed',
    message: '已写入新版',
    pending_version: '0.9.1',
    rollback_version: '0.9.0',
  });
  assert.match(installed, /重启应用/);
  assert.match(installed, /重启后切换至 0\.9\.1/);

  const rolledBack = render({
    state: 'rolled_back',
    message: '已回滚',
    pending_version: null,
    rollback_version: null,
  });
  assert.doesNotMatch(rolledBack, /重启应用|回滚至|重启后切换至/);
  console.log('PASS: actual update panel offers recovery, never install/restart for mixed state');
} finally {
  await vite.close();
}
