import { reportActionError } from './api';
import type { ThemeName } from './types';

export type ResizeEdge =
  | 'North'
  | 'NorthWest'
  | 'NorthEast'
  | 'South'
  | 'SouthWest'
  | 'SouthEast'
  | 'West'
  | 'East';

interface TauriWindowHandle {
  minimize: () => Promise<void>;
  toggleMaximize: () => Promise<void>;
  hide: () => Promise<void>;
  startDragging: () => Promise<void>;
  startResizeDragging: (direction: ResizeEdge) => Promise<void>;
  isMaximized: () => Promise<boolean>;
  onResized: (handler: () => void) => Promise<() => void>;
}

interface TauriGlobal {
  core?: {
    invoke: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  };
  event?: {
    listen: <T = unknown>(
      event: string,
      handler: (event: { payload: T }) => void
    ) => Promise<() => void>;
  };
  window?: {
    getCurrentWindow: () => TauriWindowHandle;
  };
}

declare global {
  interface Window {
    __TAURI__?: TauriGlobal;
    __TAURI_INTERNALS__?: unknown;
  }
}

export function getTauriWindow(): TauriWindowHandle | null {
  try {
    return window.__TAURI__?.window?.getCurrentWindow() ?? null;
  } catch {
    return null;
  }
}

export async function runWindowAction(
  action: (win: TauriWindowHandle) => Promise<void>,
  description: string
): Promise<void> {
  try {
    const win = getTauriWindow();
    if (!win) throw new Error('桌面窗口接口不可用');
    await action(win);
  } catch {
    reportActionError(new Error(`无法${description}，请在 daumhost 桌面窗口重试。`));
  }
}

export function isFramed(): boolean {
  return Boolean(getTauriWindow() || window.__TAURI_INTERNALS__);
}

export function themeOf(name?: string | null): ThemeName {
  if (name === 'cream') return 'cream';
  if (name === 'teal' || name === 'lime') return 'teal';
  return 'plum';
}

let probeEl: HTMLElement | null = null;

export function cssColorHex(color: string): string {
  if (!probeEl) {
    probeEl = document.createElement('i');
    probeEl.hidden = true;
  }
  probeEl.style.color = color;
  document.body.appendChild(probeEl);
  const said = getComputedStyle(probeEl).color;
  probeEl.remove();
  const n = said.match(/[\d.]+/g)?.map(Number) ?? [0, 0, 0];
  return n
    .slice(0, 3)
    .map((v) => Math.round(said.startsWith('color(') ? v * 255 : v).toString(16).padStart(2, '0'))
    .join('');
}

let paintedColor = '';

export function paintFavicon(color: string): void {
  if (color === paintedColor) return;
  paintedColor = color;
  const link = document.getElementById('favicon') as HTMLLinkElement | null;
  if (!link) return;
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><circle cx="16" cy="16" r="15" fill="${color}"/><path d="M12.5 9 23.5 16 12.5 23z" fill="#fff"/></svg>`;
  link.href = `data:image/svg+xml,${encodeURIComponent(svg)}`;
}

export function tellWindowLook(userRequested = false): void {
  const invoke = window.__TAURI__?.core?.invoke;
  if (!invoke) return;
  const dark = getComputedStyle(document.documentElement).colorScheme === 'dark';
  const ground = cssColorHex('var(--ground)');
  const edge = cssColorHex('var(--line)');
  const tones = ['busy', 'ok', 'wait', 'bad', 'off'].map((name) => cssColorHex(`var(--${name})`));
  void invoke('apply_window_look', { dark, ground, edge, tones }).catch(() => {
    if (userRequested) reportActionError(new Error('页面主题已切换，桌面窗口外观未能同步。'));
  });
}

export async function openBrowser(): Promise<void> {
  const invoke = window.__TAURI__?.core?.invoke;
  if (!invoke) throw new Error('桌面接口不可用，无法打开浏览器。');
  try {
    await invoke('open_browser');
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new Error(`无法打开浏览器：${detail}`);
  }
}

export function openLog(): Promise<boolean> {
  const invoke = window.__TAURI__?.core?.invoke;
  if (invoke) {
    return invoke('open_log')
      .then(() => true)
      .catch(() => false);
  }
  return Promise.resolve(false);
}

export async function elevateRestart(): Promise<string> {
  const invoke = window.__TAURI__?.core?.invoke;
  if (!invoke) return 'error:unsupported';
  try {
    return await invoke<string>('elevate_restart');
  } catch (err) {
    return `error:${err instanceof Error ? err.message : String(err)}`;
  }
}

export function listenWindowActive(cb: (active: boolean) => void): () => void {
  const listen = window.__TAURI__?.event?.listen;
  if (!listen) return () => {};
  let disposed = false;
  let unlisten: (() => void) | null = null;
  void listen<boolean>('active', (ev) => {
    if (!disposed) cb(Boolean(ev.payload));
  })
    .then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    })
    .catch(() => {});
  return () => {
    disposed = true;
    unlisten?.();
  };
}

export function applyThemeWithTransition(
  nextTheme: ThemeName,
  origin: [number, number] | null,
  isInitial: boolean
): void {
  const root = document.documentElement;
  if (root.dataset.theme === nextTheme) {
    if (isInitial || origin) tellWindowLook(origin !== null);
    return;
  }
  const apply = () => {
    root.dataset.theme = nextTheme;
    tellWindowLook(origin !== null);
  };
  const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  const docWithVT = document as Document & {
    startViewTransition?: (cb: () => void) => {
      ready: Promise<void>;
      finished: Promise<void>;
    };
  };
  if (!docWithVT.startViewTransition || reduced || isInitial) {
    apply();
  } else if (!origin) {
    docWithVT.startViewTransition(apply);
  } else {
    root.classList.add('reveal');
    const t = docWithVT.startViewTransition(apply);
    const [x, y] = origin;
    const r = Math.hypot(Math.max(x, window.innerWidth - x), Math.max(y, window.innerHeight - y));
    t.ready
      .then(() => {
        root.animate(
          {
            clipPath: [`circle(0px at ${x}px ${y}px)`, `circle(${r}px at ${x}px ${y}px)`]
          },
          {
            duration: 720,
            easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
            pseudoElement: '::view-transition-new(root)'
          }
        );
      })
      .catch(() => {});
    t.finished.finally(() => root.classList.remove('reveal'));
  }
  try {
    localStorage.setItem('daumhost-theme', nextTheme);
  } catch {
    // ignore storage errors
  }
}

const pad = (n: number) => String(n).padStart(2, '0');

export function formatClock(ts?: number | null): string {
  if (!ts) return '';
  const d = new Date(ts);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function formatStamp(ts?: number | null): string {
  if (!ts) return '';
  return `${formatClock(ts)}:${pad(new Date(ts).getSeconds())}`;
}

export function formatDay(ts?: number | null): string {
  if (!ts) return '';
  const d = new Date(ts);
  return d.toDateString() === new Date().toDateString()
    ? `今天 ${formatClock(ts)}`
    : `${d.getMonth() + 1}月${d.getDate()}日 ${formatClock(ts)}`;
}

export function formatTook(ms: number): string {
  const safe = Math.max(0, ms);
  const s = Math.round(safe / 1000);
  return safe < 60000
    ? `${(safe / 1000).toFixed(safe < 10000 ? 1 : 0)} 秒`
    : `${Math.floor(s / 60)} 分 ${pad(s % 60)} 秒`;
}

export function formatAgo(ts: number): string {
  const m = Math.floor((Date.now() - ts) / 60000);
  if (m < 1) return '刚刚';
  if (m < 60) return `${m} 分钟前`;
  const h = Math.floor(m / 60);
  return h < 24 ? `${h} 小时前` : `${Math.floor(h / 24)} 天前`;
}

export function formatUptime(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(s / 3600)}:${pad(Math.floor(s / 60) % 60)}:${pad(s % 60)}`;
}

export function formatBytesShort(bytes: number): string {
  return `${(bytes / 1024 ** 3).toFixed(bytes < 10 * 1024 ** 3 ? 1 : 0)} GB`;
}
