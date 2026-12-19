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

export function tellWindowLook(): void {
  const invoke = window.__TAURI__?.core?.invoke;
  if (!invoke) return;
  const dark = getComputedStyle(document.documentElement).colorScheme === 'dark';
  const ground = cssColorHex('var(--ground)');
  const edge = cssColorHex('var(--line)');
  void invoke('apply_window_look', { dark, ground, edge }).catch(() => {});
}

export function applyThemeWithTransition(
  nextTheme: ThemeName,
  origin: [number, number] | null,
  isInitial: boolean
): void {
  const root = document.documentElement;
  if (root.dataset.theme === nextTheme) {
    if (isInitial) tellWindowLook();
    return;
  }
  const apply = () => {
    root.dataset.theme = nextTheme;
    tellWindowLook();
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

export function formatTook(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s} 秒`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} 分 ${s % 60} 秒`;
  const h = Math.floor(m / 60);
  return `${h} 小时 ${m % 60} 分`;
}

export function formatClock(ts?: number | null): string {
  if (!ts) return '';
  return new Date(ts).toLocaleTimeString('zh-CN', { hour12: false });
}

export function formatAgo(ts: number): string {
  const diff = Math.max(0, Date.now() - ts);
  const s = Math.floor(diff / 1000);
  if (s < 60) return '刚刚';
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} 分钟前`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h} 小时前`;
  return `${Math.floor(h / 24)} 天前`;
}

export function formatUptime(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ${m % 60}m`;
  return `${Math.floor(h / 24)}d ${h % 24}h`;
}

export function formatBytesShort(bytes: number): string {
  return `${(bytes / 1024 ** 3).toFixed(bytes < 10 * 1024 ** 3 ? 1 : 0)} GB`;
}
