import type { DaemonUiState } from './types';

declare global {
  interface Window {
    __DAUMHOST_LOCAL_TOKEN__?: string;
  }
}

function getLocalToken(): string {
  return window.__DAUMHOST_LOCAL_TOKEN__ ?? '';
}

export const ACTION_ERROR = 'daumhost:action-error';

export function reportActionError(error: unknown): void {
  const message = error instanceof Error ? error.message : '操作失败，请重试。';
  window.dispatchEvent(new CustomEvent<string>(ACTION_ERROR, { detail: message }));
}

export async function fetchState(signal?: AbortSignal): Promise<DaemonUiState> {
  const res = await fetch('/state', { cache: 'no-store', signal });
  if (!res.ok) {
    throw new Error(`HTTP ${res.status}`);
  }
  const state = await res.json() as DaemonUiState;
  if (!state?.tunnel || !state.config) throw new Error('后台返回了无效状态');
  return state;
}

async function requestAction<T = DaemonUiState>(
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
  let data: Record<string, unknown> | null = null;
  if (text) {
    try {
      const parsed: unknown = JSON.parse(text);
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        data = parsed as Record<string, unknown>;
      }
    } catch {
      // HTTP failures can have an empty or non-JSON response.
    }
  }
  if (!res.ok) {
    if (res.status === 403 && sensitive) {
      throw new Error('daumhost 拒绝了这个请求：窗口的授权已失效，请重新打开窗口后再试');
    }
    const errMsg = typeof data?.error === 'string' && data.error ? data.error : `HTTP ${res.status}`;
    throw new Error(errMsg);
  }
  if (!data) throw new Error('后台返回了无法识别的响应，请重新打开页面后再试。');
  return data as T;
}

export async function postAction<T = DaemonUiState>(
  path: string,
  body?: unknown,
  sensitive = false
): Promise<T> {
  try {
    return await requestAction<T>(path, body, sensitive);
  } catch (error) {
    const reason = error instanceof TypeError
      ? new Error('无法连接 daumhost 后台，请确认它仍在运行后重试。')
      : error;
    reportActionError(reason);
    throw reason;
  }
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
