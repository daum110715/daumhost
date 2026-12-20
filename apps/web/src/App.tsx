import { useCallback, useEffect, useRef, useState } from 'react';
import { installPressSpring } from './anim';
import { ACTION_ERROR, fetchState, postAction } from './api';
import { ConfirmDialog, ShellReviewDialog, WsReviewDialog, type ConfirmState } from './components/Dialogs';
import { Lightbox, type LightboxItem } from './components/Lightbox';
import { Rail, type PageId } from './components/Rail';
import { Titlebar } from './components/Titlebar';
import { connectionState } from './connection';
import {
  applyThemeWithTransition,
  cssColorHex,
  isFramed,
  listenWindowActive,
  paintFavicon,
  tellWindowLook,
  themeOf
} from './host';
import type { DaemonUiState, FeedLine } from './types';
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

const PROGRESS_RE = /^(?:progress|frame) \d+\/\d+/;

function fromHash(): PageId | null {
  const h = window.location.hash.slice(1);
  if (h === 'settings') return 'connection';
  return PAGE_LIST.includes(h as PageId) ? (h as PageId) : null;
}

function initialPage(): PageId {
  const h = fromHash();
  if (h) return h;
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
  const [actionError, setActionError] = useState('');
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [page, setPage] = useState<PageId>(initialPage);
  const [feed, setFeed] = useState<FeedLine[]>([]);
  const [feedSeq, setFeedSeq] = useState(0);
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
  const servedRef = useRef<string | null>(null);
  const mainRef = useRef<HTMLElement>(null);
  const refreshStateRef = useRef<() => void>(() => {});
  const confirmOpenRef = useRef(false);

  useEffect(() => installPressSpring(), []);

  useEffect(() => {
    const onError = (e: Event) => setActionError((e as CustomEvent<string>).detail);
    window.addEventListener(ACTION_ERROR, onError);
    return () => window.removeEventListener(ACTION_ERROR, onError);
  }, []);

  useEffect(() => {
    const onHash = () => setPage(fromHash() ?? 'home');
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
    const unlistenActive = listenWindowActive((active) => {
      document.documentElement.classList.toggle('inactive', !active);
    });
    window.addEventListener('hashchange', onHash);
    window.addEventListener('focus', onFocus);
    window.addEventListener('blur', onBlur);
    window.addEventListener('dragover', onDragDrop);
    window.addEventListener('drop', onDragDrop);
    window.addEventListener('contextmenu', onContextMenu);
    return () => {
      unlistenActive();
      window.removeEventListener('hashchange', onHash);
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
      const sec = main.querySelector<HTMLElement>(`#page-${page}`);
      if (sec && !window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
        sec.classList.remove('enter');
        void sec.offsetWidth;
        sec.classList.add('enter');
      }
    }
  }, [page]);

  const applyState = useCallback((next: DaemonUiState) => {
    if (!next || typeof next !== 'object' || !next.tunnel || !next.config) return;
    const served = `${next.page ?? ''} ${next.boot}`;
    if (servedRef.current == null) {
      servedRef.current = served;
    } else if (served !== servedRef.current) {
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
    setNowMs(Date.now());

    if (!routedRef.current) {
      routedRef.current = true;
      if (!window.location.hash && next.missing.length) {
        const { hasSsh, hasRelay } = connectionState(next);
        setPage(hasSsh || hasRelay ? 'workspaces' : 'connection');
      }
    }
  }, []);

  const refresh = useCallback(
    (s?: DaemonUiState) => {
      if (s) {
        applyState(s);
        return;
      }
      refreshStateRef.current();
    },
    [applyState]
  );

  // Local 1s tick for live countdowns, elapsed durations, and uptime
  useEffect(() => {
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    let request: AbortController | null = null;
    let streamHasState = false;
    const readState = () => {
      if (request) return;
      const current = new AbortController();
      request = current;
      const deadline = window.setTimeout(() => current.abort(), 5000);
      void fetchState(current.signal)
        .then((next) => {
          if (request === current) applyState(next);
        })
        .catch(() => {
          // A broken event stream doesn't mean ordinary requests are unavailable.
          if (request === current && !streamHasState) setGone(true);
        })
        .finally(() => {
          window.clearTimeout(deadline);
          if (request === current) request = null;
        });
    };
    refreshStateRef.current = readState;
    readState();
    const poll = window.setInterval(() => {
      if (!streamHasState) readState();
    }, 2500);
    const es = new EventSource('/events');
    es.onopen = () => {
      setFeed([]);
      setFeedSeq(0);
    };
    es.onmessage = (e) => {
      try {
        const next = JSON.parse(e.data) as DaemonUiState;
        if (!next?.tunnel || !next.config) return;
        streamHasState = true;
        const previous = request;
        request = null;
        previous?.abort();
        applyState(next);
      } catch {
        // ignore malformed state events
      }
    };
    es.addEventListener('lines', (e) => {
      try {
        const incoming = JSON.parse((e as MessageEvent<string>).data) as FeedLine[];
        if (!Array.isArray(incoming) || incoming.length === 0) return;
        const isLive = incoming.length <= 6 && !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        setFeed((prev) => {
          const merged = [...prev];
          for (const item of incoming) {
            const isProg = item.kind === 'out' && PROGRESS_RE.test(item.text);
            if (isProg) {
              for (let k = merged.length - 1; k >= 0; k--) {
                const cand = merged[k];
                if (item.job != null ? cand.job === item.job : true) {
                  if (cand.kind === 'out' && PROGRESS_RE.test(cand.text)) {
                    merged[k] = { ...cand, text: item.text };
                    break;
                  }
                  if (item.job != null) break;
                }
              }
              const lastIdx = merged.findIndex(
                (x) => x.kind === 'out' && PROGRESS_RE.test(x.text) && x.job === item.job
              );
              if (lastIdx >= 0) continue;
            }
            if (merged.some((x) => x.n === item.n)) continue;
            merged.push({ ...item, live: isLive });
          }
          merged.sort((a, b) => a.n - b.n);
          return merged.length > 600 ? merged.slice(merged.length - 600) : merged;
        });
        setFeedSeq((seq) => seq + 1);
      } catch {
        // ignore malformed feed lines
      }
    });
    es.onerror = () => {
      streamHasState = false;
      readState();
    };
    return () => {
      refreshStateRef.current = () => {};
      window.clearInterval(poll);
      const previous = request;
      request = null;
      previous?.abort();
      es.close();
    };
  }, [applyState]);

  useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onScheme = () => tellWindowLook();
    mq.addEventListener('change', onScheme);
    return () => mq.removeEventListener('change', onScheme);
  }, []);

  const connection = state ? connectionState(state) : null;
  const t = connection?.tunnel;
  const mode = !state || !t
    ? 'connecting'
    : gone
      ? 'gone'
      : state.running.length
        ? 'busy'
        : t.state === 'up' ? 'idle' : t.state;

  useEffect(() => {
    document.body.dataset.mode = mode;
    const color = `#${cssColorHex(`var(--${MODE_COLORS[mode] ?? 'off'})`)}`;
    paintFavicon(color);
    const label = !state ? '正在启动' : (MODE_LABELS[mode] ?? mode);
    document.title = `daumhost · ${label}`;
  }, [mode, state]);

  const ask = useCallback((opts: Omit<ConfirmState, 'resolve'>): Promise<boolean> => {
    if (confirmOpenRef.current) return Promise.resolve(false);
    confirmOpenRef.current = true;
    return new Promise((resolve) => {
      setConfirmState({ ...opts, resolve });
    });
  }, []);

  const handleConfirmClose = (ok: boolean) => {
    if (!confirmState) return;
    confirmOpenRef.current = false;
    const fn = confirmState.resolve;
    setConfirmState(null);
    fn(ok);
  };

  const onThemePick = (origin: [number, number]) => {
    themeOriginRef.current = origin;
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

  useEffect(() => setShellError(''), [state?.shell.pending?.id]);
  useEffect(() => setWsError(''), [state?.manage.pending?.id]);

  const handleShellDecide = async (action: 'deny' | 'once' | 'remember'): Promise<boolean> => {
    if (!state?.shell.pending) return false;
    setShellError('');
    try {
      const next = await postAction<DaemonUiState>(
        '/shell/decide',
        { id: state.shell.pending.id, action },
        true
      );
      applyState(next);
      return true;
    } catch (err) {
      setShellError(err instanceof Error ? err.message : '操作失败');
      return false;
    }
  };

  const handleWsDecide = async (action: 'deny' | 'allow'): Promise<boolean> => {
    if (!state?.manage.pending) return false;
    setWsError('');
    try {
      const next = await postAction<DaemonUiState>(
        '/manage/decide',
        { id: state.manage.pending.id, action },
        true
      );
      applyState(next);
      return true;
    } catch (err) {
      setWsError(err instanceof Error ? err.message : '操作失败');
      return false;
    }
  };

  const galleryCount = state ? state.shelf.reduce((acc, g) => acc + g.files.length, 0) : 0;
  const missingConnection = Boolean(connection && !connection.hasSsh && !connection.hasRelay);
  const missingWorkspaces = Boolean(
    state && state.workspaces.some((w) => w.missing.length > 0 || Boolean(w.error))
  );

  const secs = t?.retryAt ? Math.max(0, Math.ceil((t.retryAt - nowMs) / 1000)) : 0;
  const chipText = !state ? '正在启动' : (MODE_LABELS[mode] ?? mode);
  const chipSub = !state
    ? ''
    : mode === 'busy'
      ? state.running.length === 1
        ? state.running[0].what
        : `${state.running.length} 个任务运行中`
      : mode === 'idle'
        ? connection?.relayActive ? 'Relay 中继' : state.config.ssh.target || '已连接'
        : mode === 'connecting'
          ? connection?.relayActive ? 'Relay 中继' : state.config.ssh.target
          : mode === 'retry'
            ? connection?.relayActive ? 'Relay 中继重连中' : `${secs} 秒后重新连接`
            : mode === 'auth'
              ? '无法用密钥登录服务器'
              : mode === 'off'
                ? '不接收任务'
                : mode === 'unset'
                  ? '尚未填写服务器'
                  : '后台进程已停止';

  const activeSingle = state && state.running.length === 1 ? state.running[0] : null;
  const gaugePercent =
    mode === 'busy' && activeSingle?.total && activeSingle.total > 0
      ? activeSingle.n / activeSingle.total
      : mode === 'retry' && t?.wait
        ? (secs * 1000) / t.wait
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
                <h2 className="state-word">{gone ? '后台未连接' : '正在启动…'}</h2>
                {gone && (
                  <div className="actions">
                    <button type="button" onClick={() => refresh()}>重试连接</button>
                  </div>
                )}
              </div>
            </section>
          ) : (
            <>
              <div hidden={page !== 'home'}>
                <HomeView
                  state={state}
                  gone={gone}
                  nowMs={nowMs}
                  onRefresh={refresh}
                  onNavigate={setPage}
                  onOpenKept={handleOpenKept}
                />
              </div>
              <div hidden={page !== 'gallery'}>
                <GalleryView
                  groups={state.shelf}
                  onOpenLightbox={(items, index, fromRect) => {
                    setLbFrom(fromRect);
                    setLbItems(items);
                    setLbIndex(index);
                  }}
                />
              </div>
              <div hidden={page !== 'feed'}>
                <FeedView lines={feed} feedSeq={feedSeq} active={page === 'feed'} />
              </div>
              <div hidden={page !== 'connection'}>
                <ConnectionView
                  state={state}
                  gone={gone}
                  nowMs={nowMs}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              </div>
              <div hidden={page !== 'workspaces'}>
                <WorkspacesView
                  state={state}
                  gone={gone}
                  nowMs={nowMs}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              </div>
              <div hidden={page !== 'access'}>
                <AccessView
                  state={state}
                  gone={gone}
                  nowMs={nowMs}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              </div>
              <div hidden={page !== 'machine'}>
                <MachineView
                  state={state}
                  gone={gone}
                  nowMs={nowMs}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              </div>
              <div hidden={page !== 'about'}>
                <AboutView
                  state={state}
                  gone={gone}
                  nowMs={nowMs}
                  page={page}
                  onNavigate={setPage}
                  onRefresh={refresh}
                  onAsk={ask}
                  onThemePick={onThemePick}
                />
              </div>
            </>
          )}
        </main>
      </div>

      <ShellReviewDialog
        pending={state?.shell.pending ?? null}
        behind={state?.shell.behind ?? 0}
        error={shellError}
        onDecide={handleShellDecide}
      />

      <WsReviewDialog
        pending={state?.shell.pending ? null : state?.manage.pending ?? null}
        behind={state?.manage.behind ?? 0}
        error={wsError}
        onDecide={handleWsDecide}
      />

      <ConfirmDialog state={confirmState} onClose={handleConfirmClose} />

      {actionError && (
        <div className="action-error">
          <span role="alert">{actionError}</span>
          <button type="button" className="link" onClick={() => setActionError('')}>关闭提示</button>
        </div>
      )}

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
