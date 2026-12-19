import { useCallback, useEffect, useRef, useState } from 'react';
import { installPressSpring } from './anim';
import { fetchState, postAction } from './api';
import { ConfirmDialog, ShellReviewDialog, WsReviewDialog, type ConfirmState } from './components/Dialogs';
import { Lightbox, type LightboxItem } from './components/Lightbox';
import { Rail, type PageId } from './components/Rail';
import { Titlebar } from './components/Titlebar';
import {
  applyThemeWithTransition,
  cssColorHex,
  isFramed,
  paintFavicon,
  tellWindowLook,
  themeOf
} from './host';
import type { DaemonUiState, FeedLine, ThemeName } from './types';
import { FeedView } from './views/FeedView';
import { GalleryView } from './views/GalleryView';
import { HomeView } from './views/HomeView';
import {
  AboutView,
  AccessView,
  ConnectionView,
  MachineView,
  WorkspacesView
} from './views/SettingsViews';

const MODE_COLORS: Record<string, string> = {
  idle: 'ok',
  busy: 'busy',
  connecting: 'wait',
  retry: 'wait',
  auth: 'bad',
  gone: 'bad'
};

const MODE_LABELS: Record<string, string> = {
  gone: '未运行',
  busy: '执行中',
  idle: '空闲',
  connecting: '连接中',
  retry: '重连中',
  auth: '登录失败',
  off: '已暂停',
  unset: '未配置'
};

const PAGE_LIST: PageId[] = [
  'home',
  'gallery',
  'feed',
  'connection',
  'workspaces',
  'access',
  'machine',
  'about'
];

function initialPage(): PageId {
  const h = window.location.hash.slice(1);
  if (h === 'settings') return 'connection';
  if (PAGE_LIST.includes(h as PageId)) return h as PageId;
  try {
    const saved = localStorage.getItem('daumhost-page');
    if (saved && PAGE_LIST.includes(saved as PageId)) return saved as PageId;
  } catch {
    // ignore storage errors
  }
  return 'home';
}

export function App() {
  const [state, setState] = useState<DaemonUiState | null>(null);
  const [gone, setGone] = useState(false);
  const [page, setPage] = useState<PageId>(initialPage);
  const mainRef = useRef<HTMLElement>(null);
  const [feed, setFeed] = useState<FeedLine[]>([]);
  const [shellError, setShellError] = useState('');
  const [wsError, setWsError] = useState('');
  const [confirmState, setConfirmState] = useState<ConfirmState | null>(null);
  const [lbItems, setLbItems] = useState<LightboxItem[]>([]);
  const [lbIndex, setLbIndex] = useState(-1);
  const [lbFrom, setLbFrom] = useState<DOMRect | null>(null);

  const framed = isFramed();
  const initializedRef = useRef(false);
  const themeOriginRef = useRef<[number, number] | null>(null);
  const routedRef = useRef(false);
  const bootRef = useRef<string | null>(null);

  useEffect(() => installPressSpring(), []);

  useEffect(() => {
    const onFocus = () => document.documentElement.classList.remove('inactive');
    const onBlur = () => document.documentElement.classList.add('inactive');
    const onDragDrop = (e: Event) => {
      if (!(e.target as HTMLElement | null)?.closest?.('input, textarea')) e.preventDefault();
    };
    const onContextMenu = (e: MouseEvent) => {
      if (!framed) return;
      if (!(e.target as HTMLElement | null)?.closest?.('input, textarea') && !String(window.getSelection())) {
        e.preventDefault();
      }
    };
    window.addEventListener('focus', onFocus);
    window.addEventListener('blur', onBlur);
    window.addEventListener('dragover', onDragDrop);
    window.addEventListener('drop', onDragDrop);
    window.addEventListener('contextmenu', onContextMenu);
    return () => {
      window.removeEventListener('focus', onFocus);
      window.removeEventListener('blur', onBlur);
      window.removeEventListener('dragover', onDragDrop);
      window.removeEventListener('drop', onDragDrop);
      window.removeEventListener('contextmenu', onContextMenu);
    };
  }, [framed]);

  useEffect(() => {
    document.body.dataset.page = page;
    try {
      localStorage.setItem('daumhost-page', page);
    } catch {
      // ignore storage errors
    }
    window.history.replaceState(null, '', page === 'home' ? window.location.pathname : `#${page}`);
    const main = mainRef.current;
    if (main) {
      main.scrollTop = 0;
      document.documentElement.classList.remove('scrolled');
      const sec = main.querySelector<HTMLElement>('.page');
      if (sec && !window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
        sec.classList.remove('enter');
        void sec.offsetWidth;
        sec.classList.add('enter');
      }
    }
  }, [page]);

  const applyState = useCallback((next: DaemonUiState) => {
    if (bootRef.current == null) {
      bootRef.current = next.boot;
    } else if (next.boot !== bootRef.current) {
      window.location.reload();
      return;
    }

    const theme = themeOf(next.theme);
    const origin = themeOriginRef.current;
    themeOriginRef.current = null;
    applyThemeWithTransition(theme, origin, !initializedRef.current);
    initializedRef.current = true;

    setState(next);
    setGone(false);

    if (!routedRef.current) {
      routedRef.current = true;
      if (!window.location.hash && next.missing.length) {
        setPage(next.config.ssh.target ? 'workspaces' : 'connection');
      }
    }
  }, []);

  const refresh = useCallback(
    (s?: DaemonUiState) => {
      if (s) {
        applyState(s);
        return;
      }
      void fetchState()
        .then(applyState)
        .catch(() => setGone(true));
    },
    [applyState]
  );

  useEffect(() => {
    refresh();
    const timer = window.setInterval(() => refresh(), 2500);
    return () => window.clearInterval(timer);
  }, [refresh]);

  useEffect(() => {
    const es = new EventSource('/events');
    es.onmessage = (e) => {
      try {
        const next = JSON.parse(e.data) as DaemonUiState;
        if (next && next.tunnel && next.config) {
          applyState(next);
        }
      } catch {
        // ignore malformed state events
      }
    };
    es.addEventListener('lines', (e) => {
      try {
        const incoming = JSON.parse((e as MessageEvent<string>).data) as FeedLine[];
        if (!Array.isArray(incoming) || incoming.length === 0) return;
        setFeed((prev) => {
          const seen = new Set(prev.map((l) => l.n));
          const merged = [...prev];
          for (const item of incoming) {
            if (!seen.has(item.n)) {
              seen.add(item.n);
              merged.push(item);
            }
          }
          merged.sort((a, b) => a.n - b.n);
          return merged.length > 600 ? merged.slice(merged.length - 600) : merged;
        });
      } catch {
        // ignore malformed feed lines
      }
    });
    return () => es.close();
  }, [applyState]);

  useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onScheme = () => tellWindowLook();
    mq.addEventListener('change', onScheme);
    return () => mq.removeEventListener('change', onScheme);
  }, []);

  const mode = !state
    ? 'connecting'
    : gone
      ? 'gone'
      : state.running.length
        ? 'busy'
        : state.tunnel.state === 'up'
          ? 'idle'
          : state.tunnel.state;

  useEffect(() => {
    document.body.dataset.mode = mode;
    const color = `#${cssColorHex(`var(--${MODE_COLORS[mode] ?? 'off'})`)}`;
    paintFavicon(color);
    const label = MODE_LABELS[mode] ?? mode;
    document.title = `daumhost · ${label}`;
  }, [mode, state?.theme]);

  const ask = useCallback((opts: Omit<ConfirmState, 'resolve'>): Promise<boolean> => {
    return new Promise((resolve) => {
      setConfirmState({ ...opts, resolve });
    });
  }, []);

  const handleConfirmClose = (ok: boolean) => {
    if (!confirmState) return;
    const fn = confirmState.resolve;
    setConfirmState(null);
    fn(ok);
  };

  const onThemePick = (theme: ThemeName, origin: [number, number]) => {
    themeOriginRef.current = origin;
    applyThemeWithTransition(theme, origin, false);
  };

  const handleOpenKept = (path: string, fromRect: DOMRect) => {
    if (!state) return;
    const flat: LightboxItem[] = state.shelf.flatMap((g) =>
      g.files
        .filter((f) => Boolean(f.url))
        .map((f) => ({ ...f, cap: f.name.split('/').pop() ?? f.name, what: g.what }))
    );
    const idx = flat.findIndex((it) => it.path === path);
    if (idx < 0) {
      void postAction('/reveal', { path, show: false }).catch(() => {});
      return;
    }
    setPage('gallery');
    setLbFrom(fromRect);
    setLbItems(flat);
    setLbIndex(idx);
  };

  const handleShellDecide = async (action: 'deny' | 'once' | 'remember') => {
    if (!state?.shell.pending) return;
    setShellError('');
    try {
      const next = await postAction<DaemonUiState>(
        '/shell/decide',
        { id: state.shell.pending.id, action },
        true
      );
      applyState(next);
    } catch (err) {
      setShellError(err instanceof Error ? err.message : '操作失败');
    }
  };

  const handleWsDecide = async (action: 'deny' | 'allow') => {
    if (!state?.manage.pending) return;
    setWsError('');
    try {
      const next = await postAction<DaemonUiState>(
        '/manage/decide',
        {
          id: state.manage.pending.id,
          action
        },
        true
      );
      applyState(next);
    } catch (err) {
      setWsError(err instanceof Error ? err.message : '操作失败');
    }
  };

  const galleryCount = state ? state.shelf.reduce((acc, g) => acc + g.files.length, 0) : 0;
  const missingConnection = Boolean(state && !state.config.ssh.target);
  const missingWorkspaces = Boolean(state && state.missing.length > 0 && state.config.ssh.target);

  const chipText = MODE_LABELS[mode] ?? mode;
  const chipSub = !state
    ? ''
    : mode === 'busy'
      ? state.running.length === 1
        ? state.running[0].what
        : `${state.running.length} 个任务运行中`
      : mode === 'idle'
        ? state.config.ssh.target || '已连接'
        : mode === 'connecting'
          ? state.config.ssh.target
          : mode === 'off'
            ? '不接收任务'
            : mode === 'unset'
              ? '尚未填写服务器'
              : mode === 'gone'
                ? '后台进程已停止'
                : '重连中';

  const activeSingle = state && state.running.length === 1 ? state.running[0] : null;
  const gaugePercent =
    mode === 'busy' && activeSingle?.total && activeSingle.total > 0
      ? activeSingle.n / activeSingle.total
      : null;

  return (
    <>
      <Titlebar framed={framed} />

      <div className="shell">
        <Rail
          page={page}
          onSelect={setPage}
          framed={framed}
          galleryCount={galleryCount}
          missingConnection={missingConnection}
          missingWorkspaces={missingWorkspaces}
          chipText={chipText}
          chipSub={chipSub}
          gaugePercent={gaugePercent}
        />

        <main
          className="main"
          id="main"
          ref={mainRef}
          onScroll={(e) => {
            document.documentElement.classList.toggle('scrolled', e.currentTarget.scrollTop > 2);
          }}
        >
          {!state ? (
            <section className="page">
              <div className="state">
                <h2 className="state-word">…</h2>
                <p className="state-what">正在连接后台服务</p>
              </div>
            </section>
          ) : (
            <>
              {page === 'home' && (
                <HomeView
                  state={state}
                  gone={gone}
                  onRefresh={refresh}
                  onNavigate={setPage}
                  onOpenKept={handleOpenKept}
                />
              )}
              {page === 'gallery' && (
                <GalleryView
                  groups={state.shelf}
                  onOpenLightbox={(items, index, fromRect) => {
                    setLbFrom(fromRect);
                    setLbItems(items);
                    setLbIndex(index);
                  }}
                />
              )}
              {page === 'feed' && <FeedView lines={feed} />}
              {page === 'connection' && (
                <ConnectionView
                  state={state}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              )}
              {page === 'workspaces' && (
                <WorkspacesView
                  state={state}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              )}
              {page === 'access' && (
                <AccessView
                  state={state}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              )}
              {page === 'machine' && (
                <MachineView
                  state={state}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              )}
              {page === 'about' && (
                <AboutView
                  state={state}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              )}
            </>
          )}
        </main>
      </div>

      <ShellReviewDialog
        pending={state?.shell.pending ?? null}
        behind={state?.shell.behind ?? 0}
        error={shellError}
        onDecide={(a) => void handleShellDecide(a)}
      />

      <WsReviewDialog
        pending={state?.manage.pending ?? null}
        behind={state?.manage.behind ?? 0}
        error={wsError}
        onDecide={(a) => void handleWsDecide(a)}
      />

      <ConfirmDialog state={confirmState} onClose={handleConfirmClose} />

      <Lightbox
        items={lbItems}
        index={lbIndex}
        fromRect={lbFrom}
        onChangeIndex={(i) => {
          setLbFrom(null);
          setLbIndex(i);
        }}
        onClose={() => {
          setLbItems([]);
          setLbIndex(-1);
          setLbFrom(null);
        }}
      />
    </>
  );
}
