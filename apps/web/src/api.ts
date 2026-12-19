import type { DaemonUiState } from './types';

declare global {
  interface Window {
    __DAUMHOST_LOCAL_TOKEN__?: string;
  }
}

function getLocalToken(): string {
  return window.__DAUMHOST_LOCAL_TOKEN__ ?? '';
}

export async function fetchState(): Promise<DaemonUiState> {
  const res = await fetch('/state', { cache: 'no-store' });
  if (!res.ok) {
    throw new Error(`HTTP ${res.status}`);
  }
  return res.json();
}

export async function postAction<T = DaemonUiState>(
  path: string,
  body?: unknown,
  sensitive = false
): Promise<T> {
  const headers: Record<string, string> = {
    'x-daumhost': '1'
  };
  if (body !== undefined) {
    headers['content-type'] = 'application/json';
  }
  if (sensitive) {
    headers['x-shell-local'] = getLocalToken();
  }
  const res = await fetch(path, {
    method: 'POST',
    headers,
    body: body !== undefined ? JSON.stringify(body) : undefined
  });
  const text = await res.text();
  let data: Record<string, unknown> = {};
  if (text) {
    try {
      data = JSON.parse(text) as Record<string, unknown>;
    } catch {
      data = {};
    }
  }
  if (!res.ok) {
    if (res.status === 403 && sensitive) {
      throw new Error('daumhost 拒绝了这个请求：窗口的授权已失效，请重新打开窗口后再试');
    }
    const errMsg = typeof data.error === 'string' && data.error ? data.error : `HTTP ${res.status}`;
    throw new Error(errMsg);
  }
  return data as T;
}

export function formatBytes(bytes: number): string {
  if (!bytes || bytes < 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${val < 10 && idx > 0 ? val.toFixed(1) : Math.round(val)} ${units[idx]}`;
}
