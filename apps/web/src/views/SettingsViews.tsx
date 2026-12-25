import { useEffect, useRef, useState } from 'react';
import {
  act,
  isReducedMotion,
  OUT,
  SegControl,
  shook,
  startCollapse,
  useRelabelAnim,
  useUnfold
} from '../anim';
import { postAction, reportActionError } from '../api';
import { connectionState } from '../connection';
import type { ConfirmState } from '../components/Dialogs';
import { SETTINGS_PAGES, type PageId } from '../components/Rail';
import { formatAgo, formatClock, formatDay, formatUptime, isFramed, openLog } from '../host';
import type { DaemonUiState } from '../types';
import { UpdateProgressPanel } from '../components/UpdateProgressPanel';

interface SettingsSharedProps {
  state: DaemonUiState;
  gone: boolean;
  nowMs: number;
  page: PageId;
  onNavigate: (page: PageId) => void;
  onRefresh: (s?: DaemonUiState) => void;
  onAsk: (opts: Omit<ConfirmState, 'resolve'>) => Promise<boolean>;
  onThemePick: (origin: [number, number]) => void;
}

function NarrowTabs({ page, onNavigate }: { page: PageId; onNavigate: (page: PageId) => void }) {
  return (
    <div className="tabs-narrow">
      {SETTINGS_PAGES.map((s) => (
        <button
          key={s.id}
          type="button"
          aria-current={page === s.id ? 'page' : undefined}
          onClick={() => onNavigate(s.id)}
        >
          {s.label}
        </button>
      ))}
    </div>
  );
}

const bytes = (n: number) =>
  n < 1024 ? `${n} B` : n < 1024 ** 2 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1024 ** 2).toFixed(1)} MB`;

export function ConnectionView({
  state,
  gone,
  nowMs,
  page,
  onNavigate,
  onRefresh
}: SettingsSharedProps) {
  const [target, setTarget] = useState(state.config.ssh.target);
  const [port, setPort] = useState(state.config.ssh.port);
  const [via, setVia] = useState(state.config.ssh.via);
  const [status, setStatus] = useState('');
  const [statusErr, setStatusErr] = useState(false);
  const [relayEnabled, setRelayEnabled] = useState(state.config.relay.enabled);
  const [relayUrl, setRelayUrl] = useState(state.config.relay.url);
  const [relayToken, setRelayToken] = useState(state.config.relay.token);
  const [relayStatus, setRelayStatus] = useState('');
  const [relaySaving, setRelaySaving] = useState(false);
  const editingRef = useRef<Set<string>>(new Set());
  const statusTimerRef = useRef<number | null>(null);

  useEffect(() => {
    if (!editingRef.current.has('ssh-target')) setTarget(state.config.ssh.target);
    if (!editingRef.current.has('ssh-port')) setPort(state.config.ssh.port);
    if (!editingRef.current.has('ssh-via')) setVia(state.config.ssh.via);
    if (!editingRef.current.has('relay-url')) setRelayUrl(state.config.relay.url);
    if (!editingRef.current.has('relay-token')) setRelayToken(state.config.relay.token);
    setRelayEnabled(state.config.relay.enabled);
  }, [
    state.config.ssh.target,
    state.config.ssh.port,
    state.config.ssh.via,
    state.config.relay.enabled,
    state.config.relay.url,
    state.config.relay.token
  ]);

  const flashSaved = (err?: string) => {
    if (statusTimerRef.current != null) window.clearTimeout(statusTimerRef.current);
    setStatusErr(Boolean(err));
    setStatus(err || '已保存');
    if (!err) {
      statusTimerRef.current = window.setTimeout(() => setStatus(''), 2200);
    }
  };

  const saveSsh = async (next: { target: string; port: string; via: string }) => {
    if (
      next.target === state.config.ssh.target &&
      next.port === state.config.ssh.port &&
      next.via === state.config.ssh.via
    ) {
      editingRef.current.delete('ssh-target');
      editingRef.current.delete('ssh-port');
      editingRef.current.delete('ssh-via');
      return;
    }
    try {
      const updated = await postAction<DaemonUiState>('/config', { ssh: next });
      editingRef.current.delete('ssh-target');
      editingRef.current.delete('ssh-port');
      editingRef.current.delete('ssh-via');
      onRefresh(updated);
      flashSaved();
    } catch (err) {
      flashSaved(err instanceof Error ? err.message : '保存失败');
    }
  };

  const saveRelay = async (nextRelay: typeof state.config.relay) => {
    if (
      nextRelay.enabled === state.config.relay.enabled &&
      nextRelay.url === state.config.relay.url &&
      nextRelay.token === state.config.relay.token
    ) {
      editingRef.current.delete('relay-url');
      editingRef.current.delete('relay-token');
      return;
    }
    setRelaySaving(true);
    try {
      const updated = await postAction<DaemonUiState>('/config', { relay: nextRelay });
      editingRef.current.delete('relay-url');
      editingRef.current.delete('relay-token');
      onRefresh(updated);
      setRelayStatus('已保存');
      window.setTimeout(() => setRelayStatus(''), 2200);
    } catch (err) {
      setRelayEnabled(state.config.relay.enabled);
      setRelayStatus(err instanceof Error ? err.message : '保存失败');
    } finally {
      setRelaySaving(false);
    }
  };

  const { hasSsh, hasRelay, paused } = connectionState(state);
  const t = state.tunnel;
  const secs = t.retryAt ? Math.max(0, Math.ceil((t.retryAt - nowMs) / 1000)) : 0;
  const tunnelMsg = t.message || t.error || '';
  const tunStateText = gone
    ? 'daumhost 未运行'
    : ({
        up: '已连接',
        connecting: '连接中',
        retry: '重连中',
        auth: '登录失败',
        off: '已暂停',
        unset: '未配置'
      }[t.state] ?? t.state);
  const tunDetailText = gone
    ? ''
    : t.state === 'up'
      ? `服务器端口 ${t.port ?? ''}，已持续 ${t.since ? formatUptime(nowMs - t.since) : '0:00:00'}`
      : t.state === 'retry'
        ? `${tunnelMsg ? `${tunnelMsg}，` : ''}${secs} 秒后重试`
        : t.state === 'connecting'
          ? `正在连接${t.port ? `，服务器端端口 ${t.port}` : ''}`
          : tunnelMsg;

  const tunToggleLabel = paused ? '恢复接收任务' : '暂停接收任务';
  const tunToggleRef = useRelabelAnim<HTMLButtonElement>(tunToggleLabel);

  return (
    <section className="page" id="page-connection" data-group="settings">
      <NarrowTabs page={page} onNavigate={onNavigate} />
      <div className="page-head">
        <h2>连接</h2>
      </div>
      <p className="lede">
        daumhost 通过 SSH 反向隧道连接服务器，本机不需要公网地址，也不用开放端口。登录须使用无需密码的密钥。
      </p>
      <div className="panel">
        <div className="fields">
          <div className="pair">
            <label className="field">
              <span>SSH 地址</span>
              <input
                type="text"
                id="ssh-target"
                className={!target.trim() ? 'missing' : undefined}
                placeholder="用户名@服务器"
                spellCheck={false}
                autoComplete="off"
                value={target}
                onChange={(e) => {
                  editingRef.current.add('ssh-target');
                  setTarget(e.target.value);
                }}
                onBlur={() => void saveSsh({ target, port, via })}
                onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
              />
            </label>
            <label className="field">
              <span>端口</span>
              <input
                type="text"
                id="ssh-port"
                inputMode="numeric"
                placeholder="22"
                autoComplete="off"
                value={port}
                onChange={(e) => {
                  editingRef.current.add('ssh-port');
                  setPort(e.target.value);
                }}
                onBlur={() => void saveSsh({ target, port, via })}
                onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
              />
            </label>
          </div>
          <label className="field">
            <span>经由</span>
            <input
              type="text"
              id="ssh-via"
              placeholder="https://服务器/令牌 不用就留空"
              spellCheck={false}
              autoComplete="off"
              value={via}
              onChange={(e) => {
                editingRef.current.add('ssh-via');
                setVia(e.target.value);
              }}
              onBlur={() => void saveSsh({ target, port, via })}
              onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
            />
          </label>
        </div>
      </div>
      <p className="hint">
        修改后自动保存，并重新连接。网络把 SSH 限速时，「经由」填服务器上 bridge.mjs 的 HTTPS 地址，隧道改走 HTTPS。
        <span className={`status${statusErr ? ' err' : ''}`} id="ssh-status" role="status">
          {status ? ` ${status}` : ''}
        </span>
      </p>

      <section className="block">
        <div className="block-head">
          <h3>连接控制</h3>
        </div>
        <div className="rows">
          <div className="row">
            <div className="text">
              <b id="tun-state">{!hasSsh && hasRelay ? 'Relay 中继' : tunStateText}</b>
              <small id="tun-detail">{tunDetailText}</small>
            </div>
            <div className="ctl">
              <button
                type="button"
                id="tun-reconnect"
                hidden={paused || (!hasSsh && !hasRelay)}
                disabled={gone}
                onClick={(e) => {
                  const btn = e.currentTarget;
                  void act(btn, async () => {
                    const next = await postAction<DaemonUiState>('/reconnect');
                    onRefresh(next);
                  });
                }}
              >
                重新连接
              </button>
              <button
                type="button"
                id="tun-toggle"
                ref={tunToggleRef}
                hidden={!paused && !hasSsh && !hasRelay}
                disabled={gone}
                className={paused ? 'primary' : undefined}
                onClick={(e) => {
                  const btn = e.currentTarget;
                  void act(
                    btn,
                    async () => {
                      const next = await postAction<DaemonUiState>(paused ? '/resume' : '/pause');
                      onRefresh(next);
                    },
                    false
                  );
                }}
              >
                {tunToggleLabel}
              </button>
            </div>
          </div>
        </div>
        <p className="hint">暂停接收任务会关闭隧道，服务器无法再提交任务；已在运行的任务不受影响。</p>
      </section>

      <section className="block">
        <div className="block-head">
          <h3>Relay 中继</h3>
          <span className="sub-line">{state.relay?.status.state || 'off'}</span>
        </div>
        <div className="panel">
          <div className="fields">
            <label className="switch-field">
              <span>
                启用 Ed25519 中继连接
                <small>与反向 SSH 并行，支持通过中继网关双向通信</small>
              </span>
              <input
                type="checkbox"
                role="switch"
                checked={relayEnabled}
                disabled={relaySaving}
                onChange={(e) => {
                  const enabled = e.target.checked;
                  setRelayEnabled(enabled);
                  void saveRelay({ ...state.config.relay, enabled, url: relayUrl, token: relayToken });
                }}
              />
            </label>
            <label className="field">
              <span>中继地址</span>
              <input
                type="text"
                placeholder="https://relay.example.com"
                spellCheck={false}
                autoComplete="off"
                value={relayUrl}
                onChange={(e) => {
                  editingRef.current.add('relay-url');
                  setRelayUrl(e.target.value);
                }}
                onBlur={() =>
                  void saveRelay({ ...state.config.relay, enabled: relayEnabled, url: relayUrl, token: relayToken })
                }
                onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
              />
            </label>
            <label className="field">
              <span>认证令牌</span>
              <input
                type="password"
                placeholder="留空则沿用已有令牌"
                spellCheck={false}
                autoComplete="off"
                value={relayToken}
                onChange={(e) => {
                  editingRef.current.add('relay-token');
                  setRelayToken(e.target.value);
                }}
                onBlur={() =>
                  void saveRelay({ ...state.config.relay, enabled: relayEnabled, url: relayUrl, token: relayToken })
                }
                onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
              />
            </label>
          </div>
        </div>
        <p className="hint" role="status">
          {state.relay?.status.message || ''}
          {relayStatus ? ` ${relayStatus}` : ''}
        </p>
      </section>
    </section>
  );
}

function wsStatus(seen?: DaemonUiState['workspaces'][number]): [string, string] {
  if (!seen) return ['tag wait', '读取中'];
  if (seen.error) return ['tag bad', seen.error === 'folder not found' ? '找不到文件夹' : '文件有误'];
  if (seen.missing.length) return ['tag wait', `缺少 ${seen.missing.length} 项设置`];
  return ['tag ok', '可以使用'];
}

export function WorkspacesView({
  state,
  page,
  onNavigate,
  onRefresh,
  onAsk
}: SettingsSharedProps) {
  const [adding, setAdding] = useState(false);
  const [savingWorkspace, setSavingWorkspace] = useState(false);
  const savingWorkspaceRef = useRef(false);
  const [newName, setNewName] = useState('');
  const [newPath, setNewPath] = useState('');
  const [newError, setNewError] = useState('');
  const [openIdx, setOpenIdx] = useState<Set<number>>(() => new Set());
  const [arriveIdx, setArriveIdx] = useState<number>(-1);
  const [cardStatus, setCardStatus] = useState<Record<number, { msg: string; err: boolean }>>({});
  const cardRefs = useRef<Record<number, HTMLDivElement | null>>({});
  const addFormRef = useUnfold<HTMLDivElement>(adding);

  const toggleOpen = (idx: number) => {
    setOpenIdx((prev) => {
      const next = new Set(prev);
      if (next.has(idx)) next.delete(idx);
      else next.add(idx);
      return next;
    });
  };

  const handleAdd = async (btn?: HTMLButtonElement) => {
    setNewError('');
    const trimmedPath = newPath.trim();
    if (!trimmedPath) {
      setNewError('请填写路径');
      if (btn) shook(btn);
      return;
    }
    if (savingWorkspaceRef.current) return;
    savingWorkspaceRef.current = true;
    setSavingWorkspace(true);
    const nextWs = [...state.config.workspaces, { name: newName.trim(), path: trimmedPath, env: {} }];
    const newIndex = nextWs.length - 1;
    try {
      const updated = await postAction<DaemonUiState>('/config', { workspaces: nextWs });
      onRefresh(updated);
      setNewName('');
      setNewPath('');
      setAdding(false);
      setArriveIdx(newIndex);
      setOpenIdx((prev) => new Set(prev).add(newIndex));
      window.setTimeout(() => setArriveIdx(-1), 800);
    } catch (err) {
      setNewError(err instanceof Error ? err.message : '添加失败');
      if (btn) shook(btn);
    } finally {
      savingWorkspaceRef.current = false;
      setSavingWorkspace(false);
    }
  };

  const saveCard = async (idx: number) => {
    const card = cardRefs.current[idx];
    if (!card) return;
    const entry = state.config.workspaces[idx];
    if (!entry) return;
    const nameInput = card.querySelector<HTMLInputElement>('[data-k="name"]');
    const pathInput = card.querySelector<HTMLInputElement>('[data-k="path"]');
    const extraInput = card.querySelector<HTMLTextAreaElement>('[data-k="extra"]');
    const env: Record<string, string> = {};

    const extraLines = (extraInput?.value ?? '').split('\n');
    for (let n = 0; n < extraLines.length; n++) {
      const raw = extraLines[n].trim();
      if (!raw) continue;
      const eq = raw.indexOf('=');
      const key = eq > 0 ? raw.slice(0, eq).trim() : '';
      if (eq <= 0 || !/^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) {
        setCardStatus((s) => ({
          ...s,
          [idx]: { msg: `第 ${n + 1} 行应写成 名称=值`, err: true }
        }));
        return;
      }
      env[key] = raw.slice(eq + 1).trim();
    }
    card.querySelectorAll<HTMLInputElement>('[data-env]').forEach((el) => {
      const k = el.dataset.env;
      if (!k) return;
      if (el.type === 'checkbox') env[k] = el.checked ? '1' : '0';
      else if (el.value !== '') env[k] = el.value;
    });

    const nextWs = state.config.workspaces.map((w, j) =>
      j === idx
        ? { ...entry, name: nameInput?.value ?? w.name, path: pathInput?.value ?? w.path, env }
        : w
    );
    try {
      const updated = await postAction<DaemonUiState>('/config', { workspaces: nextWs });
      onRefresh(updated);
      setCardStatus((s) => ({ ...s, [idx]: { msg: '已保存', err: false } }));
      window.setTimeout(() => {
        setCardStatus((s) => (s[idx]?.err ? s : { ...s, [idx]: { msg: '', err: false } }));
      }, 2200);
    } catch (err) {
      setCardStatus((s) => ({
        ...s,
        [idx]: { msg: err instanceof Error ? err.message : '保存失败', err: true }
      }));
    }
  };

  const handleRemove = async (idx: number, btn: HTMLButtonElement) => {
    const entry = state.config.workspaces[idx];
    const seen = state.workspaces[idx];
    const ok = await onAsk({
      title: '移除工作区',
      from: seen?.name || entry.name || entry.path,
      body: '移除后，服务器无法再运行其中的预设任务；文件夹本身不受影响。',
      ok: '移除'
    });
    if (!ok) return;
    const going = startCollapse(cardRefs.current[idx] ?? null);
    await going.finished;
    try {
      const nextWs = state.config.workspaces.filter((_, j) => j !== idx);
      const updated = await postAction<DaemonUiState>('/config', { workspaces: nextWs });
      setOpenIdx(new Set());
      onRefresh(updated);
    } catch (err) {
      going.cancel();
      shook(btn);
      setCardStatus((s) => ({
        ...s,
        [idx]: { msg: err instanceof Error ? err.message : '移除失败', err: true }
      }));
    }
  };

  return (
    <section className="page" id="page-workspaces" data-group="settings">
      <NarrowTabs page={page} onNavigate={onNavigate} />
      <div className="page-head">
        <h2>工作区</h2>
        <span className="sub-line" id="ws-sub">
          {state.config.workspaces.length ? `${state.config.workspaces.length} 个` : ''}
        </span>
      </div>
      <p className="lede">
        任务只在已登记的工作区中运行。工作区根目录下的 daumhost.json 规定它需要哪些设置、提供哪些预设任务；登记工作区，即表示信任它的预设任务。
      </p>

      <div id="ws-list">
        {state.config.workspaces.map((w, i) => {
          const seen = state.workspaces[i];
          const isOpen = openIdx.has(i);
          const [tagClass, tagText] = wsStatus(seen);
          const fields = seen?.fields ?? [];
          const declared = new Set(fields.map((f) => f.key));
          const extraVal = Object.entries(w.env ?? {})
            .filter(([k]) => !declared.has(k))
            .map(([k, v]) => `${k}=${v}`)
            .join('\n');
          const st = cardStatus[i];

          return (
            <div
              className={`panel wsc${i === arriveIdx ? ' arrive' : ''}`}
              data-i={i}
              key={seen?.name || w.name || w.path}
              ref={(el) => {
                cardRefs.current[i] = el;
              }}
            >
              <button
                type="button"
                className="wsc-head"
                aria-expanded={isOpen}
                onClick={() => toggleOpen(i)}
              >
                <span>
                  <b>{seen?.name || w.name || '新工作区'}</b>
                  <small>{w.path}</small>
                </span>
                <span className={tagClass}>{tagText}</span>
                <svg className="chev" viewBox="0 0 14 14" aria-hidden="true">
                  <path d="m5 2.5 4.5 4.5L5 11.5" />
                </svg>
              </button>
              <div
                className={`fold${isOpen ? ' open' : ''}`}
                ref={(el) => {
                  if (el) (el as HTMLElement & { inert: boolean }).inert = !isOpen;
                }}
              >
                <div>
                  <div className="wsc-body">
                    <div className="fields">
                      <div className="pair wide">
                        <label className="field">
                          <span>名称</span>
                          <input
                            type="text"
                            data-k="name"
                            defaultValue={w.name ?? ''}
                            placeholder="留空时使用 daumhost.json 中的名称"
                            spellCheck={false}
                            autoComplete="off"
                            onBlur={() => void saveCard(i)}
                          />
                        </label>
                        <label className="field">
                          <span>路径</span>
                          <input
                            type="text"
                            data-k="path"
                            defaultValue={w.path ?? ''}
                            placeholder="D:\projects\…"
                            spellCheck={false}
                            autoComplete="off"
                            onBlur={() => void saveCard(i)}
                          />
                        </label>
                      </div>
                      {seen?.error && (
                        <p className="err">
                          {seen.error === 'folder not found' ? '找不到该文件夹。请检查路径。' : seen.error}
                        </p>
                      )}
                      {fields.map((f) => {
                        const given = w.env?.[f.key];
                        const isMissing = seen?.missing.includes(f.key) ?? false;
                        if (f.type === 'switch') {
                          return (
                            <label className="switch-field" key={f.key}>
                              <span>
                                {f.label || f.key}
                                {f.hint && <small>{f.hint}</small>}
                              </span>
                              <input
                                type="checkbox"
                                role="switch"
                                data-env={f.key}
                                defaultChecked={(given ?? f.default ?? '0') === '1'}
                                onChange={() => void saveCard(i)}
                              />
                            </label>
                          );
                        }
                        return (
                          <label className="field" key={f.key} title={f.hint ?? undefined}>
                            <span>
                              {f.label || f.key}
                              <code>{f.key}</code>
                              {isMissing && <small>必填</small>}
                            </span>
                            <input
                              type="text"
                              data-env={f.key}
                              className={isMissing ? 'missing' : undefined}
                              defaultValue={given ?? ''}
                              placeholder={f.placeholder ?? ''}
                              spellCheck={false}
                              autoComplete="off"
                              onBlur={() => void saveCard(i)}
                            />
                          </label>
                        );
                      })}
                      <label className="field">
                        <span>
                          其他环境变量<small>每行一个，格式为 名称=值</small>
                        </span>
                        <textarea
                          data-k="extra"
                          rows={2}
                          spellCheck={false}
                          defaultValue={extraVal}
                          onBlur={() => void saveCard(i)}
                        />
                      </label>
                      {seen && !seen.error && (
                        <div className="field">
                          <span>预设任务</span>
                          {seen.presets.length ? (
                            <ul className="presets">
                              {seen.presets.map((p) => (
                                <li key={p.name}>
                                  <code>{`${seen.name}/${p.name}`}</code>
                                  {p.description && <span>{p.description}</span>}
                                </li>
                              ))}
                            </ul>
                          ) : (
                            <p className="hint">该文件夹中没有 daumhost.json，只能运行 Shell 任务。</p>
                          )}
                        </div>
                      )}
                    </div>
                    <div className="wsc-foot">
                      <span className={`status${st?.err ? ' err' : ''}`} role="status">
                        {st?.msg ?? ''}
                      </span>
                      <button
                        type="button"
                        className="link danger"
                        onClick={(e) => void handleRemove(i, e.currentTarget)}
                      >
                        移除工作区
                      </button>
                    </div>
                  </div>
                </div>
              </div>
            </div>
          );
        })}
      </div>

      <div className="panel add-panel">
        <button type="button" id="ws-add" hidden={adding} onClick={() => setAdding(true)}>
          添加工作区
        </button>
        <div id="ws-add-form" ref={addFormRef} hidden>
          <div className="fields">
            <div className="pair wide">
              <label className="field">
                <span>名称</span>
                <input
                  type="text"
                  id="ws-new-name"
                  placeholder="可留空"
                  spellCheck={false}
                  autoComplete="off"
                  value={newName}
                  onChange={(e) => setNewName(e.target.value)}
                />
              </label>
              <label className="field">
                <span>路径</span>
                <input
                  type="text"
                  id="ws-new-path"
                  placeholder="D:\projects\…"
                  spellCheck={false}
                  autoComplete="off"
                  value={newPath}
                  onChange={(e) => setNewPath(e.target.value)}
                  onKeyDown={(e) => e.key === 'Enter' && void handleAdd()}
                />
              </label>
            </div>
            <p className="hint" style={{ margin: 0 }}>
              名称留空时，使用 daumhost.json 中的名称，再没有就用文件夹名。如果该文件夹中留有旧版 daumhost 的设置，会自动导入。
            </p>
            <div className="acts">
              <button
                type="button"
                className="primary"
                id="ws-new-add"
                disabled={savingWorkspace}
                onClick={(e) => void handleAdd(e.currentTarget)}
              >
                添加
              </button>
              <button
                type="button"
                id="ws-new-cancel"
                disabled={savingWorkspace}
                onClick={() => {
                  setAdding(false);
                  setNewError('');
                }}
              >
                取消
              </button>
              <span className="status err" id="ws-new-error" role="alert">
                {newError}
              </span>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}

const MANAGE_HINTS: Record<'off' | 'ask' | 'allow', string> = {
  off: '服务器不能添加、修改或移除工作区，也不能查看这台电脑的文件夹。',
  ask: '服务器可以请求添加、修改或移除工作区（可以新建文件夹），或查看这台电脑的文件夹，每项请求都须在这里批准。查看已登记工作区内的文件夹无需批准。',
  allow: '服务器可以直接添加、修改或移除工作区，新建文件夹，查看这台电脑的任意文件夹，无需批准。登记工作区即表示信任它的预设任务。'
};

export function AccessView({
  state,
  page,
  onNavigate,
  onRefresh,
  onAsk
}: SettingsSharedProps) {
  const [manageError, setManageError] = useState('');
  const [clipError, setClipError] = useState('');
  const [shellError, setShellError] = useState('');
  const [flyingClip, setFlyingClip] = useState<boolean | null>(null);
  const [flyingShell, setFlyingShell] = useState<boolean | null>(null);
  const ruleRefs = useRef<Record<number, HTMLLIElement | null>>({});
  const yoloLabel = state.shell.mode === 'yolo' ? '关闭 YOLO' : '开启 YOLO';
  const yoloRef = useRelabelAnim<HTMLButtonElement>(yoloLabel);

  const setManage = async (mode: 'off' | 'ask' | 'allow', btn: HTMLButtonElement) => {
    if (mode === state.manage.mode) return;
    setManageError('');
    if (mode === 'allow') {
      const ok = await onAsk({
        title: '改为无需审批',
        from: '服务器管理工作区',
        body: '选择「无需审批」后，服务器不经批准就能登记工作区、新建文件夹、查看这台电脑的任意文件夹，并运行工作区中的预设任务，这些任务以 daumhost 运行账户的权限执行。',
        ok: '设为无需审批'
      });
      if (!ok) return;
    }
    void act(
      btn,
      async () => {
        try {
          const next = await postAction<DaemonUiState>('/manage', { mode }, true);
          onRefresh(next);
          return true;
        } catch (err) {
          setManageError(err instanceof Error ? err.message : '操作失败');
          return false;
        }
      },
      false
    );
  };

  const toggleClipboard = async (on: boolean) => {
    setClipError('');
    setFlyingClip(on);
    try {
      if (on) {
        const ok = await onAsk({
          title: '开启同步剪贴板',
          from: '剪贴板同步',
          body: '开启后，在这台电脑上复制的所有文字和图片都会自动发送到服务器，服务器也可以随时改写这台电脑的剪贴板。',
          ok: '开启同步'
        });
        if (!ok) return;
      }
      const next = await postAction<DaemonUiState>('/clipboard', { on }, true);
      onRefresh(next);
    } catch (err) {
      setClipError(err instanceof Error ? err.message : '操作失败');
    } finally {
      setFlyingClip(null);
    }
  };

  const toggleYolo = async (btn: HTMLButtonElement) => {
    setShellError('');
    const turningOn = state.shell.mode !== 'yolo';
    if (turningOn) {
      const ok = await onAsk({
        title: '开启 YOLO 模式',
        from: 'Shell 任务',
        body: '开启后，在手动关闭前（含重启后继承），服务器可以用 daumhost 账户的权限执行任意 Shell 命令，并使用任意工作目录。',
        ok: '开启 YOLO'
      });
      if (!ok) return;
    }
    void act(
      btn,
      async () => {
        try {
          const next = await postAction<DaemonUiState>('/shell/yolo', { on: turningOn }, true);
          onRefresh(next);
          return true;
        } catch (err) {
          setShellError(err instanceof Error ? err.message : '操作失败');
          return false;
        }
      },
      false
    );
  };

  const clipLast = state.clipboard.last as { ok: boolean; way: string; type: 'text' | 'image'; size: number; why?: string; at: number } | null;
  const clipLastText = !clipLast
    ? state.clipboard.on
      ? '还没有同步过内容。'
      : ''
    : clipLast.ok === false
      ? `上次同步失败（${formatAgo(clipLast.at)}）：${clipLast.why ?? ''}`
      : `上次同步：${formatAgo(clipLast.at)}，${clipLast.way === 'up' ? '同步到服务器' : '服务器写入'}${clipLast.type === 'image' ? '图片' : '文字'}（${bytes(clipLast.size)}）`;

  return (
    <section className="page" id="page-access" data-group="settings">
      <NarrowTabs page={page} onNavigate={onNavigate} />
      <div className="page-head">
        <h2>权限与审批</h2>
      </div>
      <p className="lede">
        服务器的哪些请求可以直接执行，哪些须在本机批准。等待审批的请求会在窗口中弹出，托盘图标也会弹出通知。
      </p>

      <div className="rows">
        <div className="row">
          <div className="text">
            <b>服务器管理工作区</b>
            <small id="manage-hint">{MANAGE_HINTS[state.manage.mode]}</small>
            <small className="err" id="manage-error" role="alert">
              {manageError}
            </small>
          </div>
          <div className="ctl">
            <SegControl
              id="manage"
              value={state.manage.mode}
              options={[
                { value: 'off', label: '关闭', dataAttr: { 'data-manage': 'off' } },
                { value: 'ask', label: '需要审批', dataAttr: { 'data-manage': 'ask' } },
                { value: 'allow', label: '无需审批', dataAttr: { 'data-manage': 'allow' } }
              ]}
              onChange={(m, e) => void setManage(m, e.currentTarget)}
            />
          </div>
        </div>

        <label className="row">
          <span className="text">
            <b>同步剪贴板</b>
            <small>
              在这台电脑上复制的文字和图片，约 1 秒内同步到服务器的 <code>~/.daumhost/clipboard/</code>；服务器也可以写入这台电脑的剪贴板。密码管理器标记为敏感的内容和超过 20 MB 的内容不同步。不弹出通知，只在「动态」和日志中记录。
            </small>
            <small id="clip-last">{clipLastText}</small>
            <small className="err" id="clip-error" role="alert">
              {clipError}
            </small>
          </span>
          <input
            type="checkbox"
            id="clipboard"
            role="switch"
            checked={flyingClip ?? state.clipboard.on}
            onChange={(e) => void toggleClipboard(e.target.checked)}
          />
        </label>
      </div>

      <section className="block">
        <div className="block-head">
          <h3>Shell 任务</h3>
          <span className="sub-line" id="shell-mode">
            {{ disabled: '已关闭', auto: 'auto 模式', yolo: 'YOLO 模式' }[state.shell.mode] ?? state.shell.mode}
          </span>
        </div>
        <div className="rows">
          <label className="row">
            <span className="text">
              <b>允许接收 Shell 任务</b>
              <small>
                开启后为 auto 模式：工作目录限定在工作区内；完整命令和工作目录都与白名单中的某条一致时自动执行，其余请求须在本机批准。
              </small>
            </span>
            <input
              type="checkbox"
              id="shell-enabled"
              role="switch"
              checked={flyingShell ?? state.shell.mode !== 'disabled'}
              onChange={async (e) => {
                const on = e.target.checked;
                setShellError('');
                setFlyingShell(on);
                try {
                  const next = await postAction<DaemonUiState>('/shell/enabled', { on }, true);
                  onRefresh(next);
                } catch (err) {
                  setShellError(err instanceof Error ? err.message : '操作失败');
                } finally {
                  setFlyingShell(null);
                }
              }}
            />
          </label>
          <div className="row">
            <div className="text">
              <b>YOLO 模式</b>
              <small>
                允许任意命令和任意工作目录，无需审批。只能在 daumhost 以管理员身份运行时开启，开关状态会自动保存并在下次启动时继承。
              </small>
              <small id="shell-admin">
                {state.shell.admin
                  ? 'daumhost 正以管理员身份运行，可以开启。'
                  : 'daumhost 当前以普通权限运行：请先在「总览」页单击「以管理员身份重新启动」，并在「用户账户控制」窗口中选择「是」。'}
              </small>
            </div>
            <div className="ctl">
              <button
                type="button"
                id="shell-yolo"
                ref={yoloRef}
                disabled={!state.shell.admin || state.shell.mode === 'disabled'}
                onClick={(e) => void toggleYolo(e.currentTarget)}
              >
                {yoloLabel}
              </button>
            </div>
          </div>
        </div>
        <p className="hint">
          目录检查和白名单是授权机制，不是系统沙箱：获准的命令和预设任务都拥有 daumhost 运行账户的全部权限。关闭 Shell 或暂停接收任务，不会中止已在运行的命令。
        </p>
      </section>

      <section className="block">
        <div className="block-head">
          <h3>白名单</h3>
          <span className="sub-line">工作目录和完整命令都一致时自动执行</span>
        </div>
        <div className="panel">
          <ul className="rules" id="shell-rules">
            {state.shell.rules.length === 0 ? (
              <li className="empty">白名单为空。批准 Shell 请求时可以选择加入白名单。</li>
            ) : (
              state.shell.rules.map((r, i) => (
                <li
                  key={`${r.command}-${r.cwd}-${i}`}
                  ref={(el) => {
                    ruleRefs.current[i] = el;
                  }}
                >
                  <pre>
                    <span>{`${r.cwd}\n`}</span>
                    {r.command}
                  </pre>
                  <button
                    type="button"
                    className="link danger"
                    onClick={async () => {
                      const going = startCollapse(ruleRefs.current[i] ?? null);
                      await going.finished;
                      try {
                        const next = await postAction<DaemonUiState>('/shell/remove', { index: i }, true);
                        onRefresh(next);
                      } catch (err) {
                        going.cancel();
                        setShellError(err instanceof Error ? err.message : '移除失败');
                      }
                    }}
                  >
                    移除
                  </button>
                </li>
              ))
            )}
          </ul>
        </div>
        <p className="hint err" id="shell-error" role="alert">
          {shellError}
        </p>
      </section>
    </section>
  );
}

export function MachineView({
  state,
  page,
  onNavigate,
  onRefresh,
  onThemePick
}: SettingsSharedProps) {
  const parRef = useRef<HTMLElement>(null);
  const prevParRef = useRef<number>(state.parallel);
  const [flyingAuto, setFlyingAuto] = useState<boolean | null>(null);
  const [flyingShort, setFlyingShort] = useState<boolean | null>(null);

  useEffect(() => {
    const el = parRef.current;
    const was = prevParRef.current;
    prevParRef.current = state.parallel;
    if (!el || was === state.parallel || isReducedMotion()) return;
    el.animate(
      [
        { opacity: 0, translate: `0 ${state.parallel > was ? 9 : -9}px` },
        { opacity: 1, translate: '0 0' }
      ],
      { duration: 380, easing: OUT }
    );
  }, [state.parallel]);

  return (
    <section className="page" id="page-machine" data-group="settings">
      <NarrowTabs page={page} onNavigate={onNavigate} />
      <div className="page-head">
        <h2>本机</h2>
      </div>
      <p className="lede">这台电脑上的 daumhost 怎么运行。运行权限在「总览」页的「本机」中查看。</p>
      <div className="rows">
        <div className="row">
          <div className="text">
            <b>外观</b>
            <small>
              梅紫：暖白纸和梅紫墨色。青绿：略带青色的浅色纸，选中处和「执行中」用绿与青之间的一小段渐变。这两套随系统切换浅色和深色。奶白：daum.pw 的奶白底和琥珀色，只有浅色。
            </small>
          </div>
          <div className="ctl">
            <SegControl
              id="theme"
              value={state.theme}
              options={[
                { value: 'plum', label: '梅紫', dataAttr: { 'data-theme-name': 'plum' } },
                { value: 'teal', label: '青绿', dataAttr: { 'data-theme-name': 'teal' } },
                { value: 'cream', label: '奶白', dataAttr: { 'data-theme-name': 'cream' } }
              ]}
              onChange={(name, e) => {
                const r = e.currentTarget.getBoundingClientRect();
                const origin: [number, number] = e.detail
                  ? [e.clientX, e.clientY]
                  : [r.left + r.width / 2, r.top + r.height / 2];
                void act(e.currentTarget, async () => {
                  const next = await postAction<DaemonUiState>('/theme', { name });
                  onThemePick(origin);
                  onRefresh(next);
                }, false);
              }}
            />
          </div>
        </div>

        <div className="row">
          <div className="text">
            <b>同时运行的任务数</b>
            <small>超出的任务排队等候。同一工作区的预设任务默认一次只运行一个，工作区可在 daumhost.json 中用 parallel 放宽。</small>
          </div>
          <div className="ctl">
            <span className="seg">
              <button
                type="button"
                id="par-dec"
                aria-label="减少"
                disabled={state.parallel <= 1}
                onClick={(e) => {
                  const btn = e.currentTarget;
                  void act(
                    btn,
                    async () => {
                      const next = await postAction<DaemonUiState>('/parallel', {
                        n: Math.max(1, state.parallel - 1)
                      });
                      onRefresh(next);
                    },
                    false
                  );
                }}
              >
                −
              </button>
              <b className="num" id="par-n" ref={parRef}>
                {state.parallel}
              </b>
              <button
                type="button"
                id="par-inc"
                aria-label="增加"
                disabled={state.parallel >= 16}
                onClick={(e) => {
                  const btn = e.currentTarget;
                  void act(
                    btn,
                    async () => {
                      const next = await postAction<DaemonUiState>('/parallel', {
                        n: Math.min(16, state.parallel + 1)
                      });
                      onRefresh(next);
                    },
                    false
                  );
                }}
              >
                +
              </button>
            </span>
          </div>
        </div>

        <label className="row" id="autostart-row" hidden={state.platform !== 'win32'}>
          <span className="text">
            <b>登录 Windows 后自动启动</b>
            <small>登录后在后台运行，可在任务管理器的「启动应用」中查看。</small>
          </span>
          <input
            type="checkbox"
            id="autostart"
            role="switch"
            checked={flyingAuto ?? state.autostart}
            disabled={flyingAuto !== null}
            onChange={async (e) => {
              const on = e.target.checked;
              setFlyingAuto(on);
              try {
                const next = await postAction<DaemonUiState>('/autostart', { on });
                onRefresh(next);
              } catch {
                // The request has already shown its error.
              } finally {
                setFlyingAuto(null);
              }
            }}
          />
        </label>

        <label className="row" id="shortcut-row" hidden={!state.canShortcut}>
          <span className="text">
            <b>在桌面和开始菜单中创建快捷方式</b>
            <small>双击「daumhost」即可打开此窗口，不显示终端窗口。</small>
          </span>
          <input
            type="checkbox"
            id="shortcut"
            role="switch"
            checked={flyingShort ?? state.shortcut}
            disabled={flyingShort !== null}
            onChange={async (e) => {
              const on = e.target.checked;
              setFlyingShort(on);
              try {
                const next = await postAction<DaemonUiState>('/shortcut', { on });
                onRefresh(next);
              } catch {
                // The request has already shown its error.
              } finally {
                setFlyingShort(null);
              }
            }}
          />
        </label>
      </div>
    </section>
  );
}

export function AboutView({ state, nowMs, page, onNavigate, onRefresh }: SettingsSharedProps) {
  const [busy, setBusy] = useState(false);
  const [restartRequested, setRestartRequested] = useState(false);
  useEffect(() => {
    if (!restartRequested) return;
    const timer = window.setTimeout(() => {
      setRestartRequested(false);
      reportActionError(new Error('已请求重启，但尚未检测到后台重新连接。请先查看进程状态。'));
    }, 12000);
    return () => window.clearTimeout(timer);
  }, [restartRequested]);
  const busyRef = useRef(false);
  const [flyingUpdate, setFlyingUpdate] = useState<boolean | null>(null);
  const channel = state.updateChannel ?? state.config.updateChannel ?? 'stable';
  const u = state.update;
  const going = ['checking', 'downloading', 'installing'].includes(u.state);
  const recoveryRequired = u.state === 'recovery_required';
  // Old daemons report only the update state and leave a stale rollback button.
  const legacyPending = u.state === 'rolled_back'
    ? (u.rollback_version !== state.version.name && u.rollback_version ? u.rollback_version : null)
    : null;
  const pendingVersion = recoveryRequired ? null : (u.pending_version === undefined ? legacyPending : u.pending_version);
  const canRestart = !recoveryRequired && (Boolean(pendingVersion) ||
    (u.pending_version === undefined && ['installed', 'restart_required'].includes(u.state)));
  const canRollback = Boolean(u.rollback_version && u.state !== 'rolled_back');
  const fromGit = state.version?.kind === 'git';
  const progress = u.progress ?? null;
  const downloadInterrupted = u.state === 'error' && progress?.phase === 'download';
  const uText =
    ({
      idle: u.message || '尚未检查更新',
      checking: '正在检查更新…',
      current: u.message || '当前通道未发现可安装的更新',
      latest: u.message || '当前通道未发现可安装的更新'
    }[u.state] ?? u.message) + (u.at && !going ? `（${formatClock(u.at)}）` : '');

  const run = async (path: string, body?: unknown, sensitive = false, expectState = true) => {
    if (busyRef.current || restartRequested) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const res = await postAction<DaemonUiState | { state?: DaemonUiState }>(path, body, sensitive);
      if (!expectState) {
        if ('ok' in res && res.ok === true) setRestartRequested(true);
        else reportActionError(new Error('后台未确认重启，未自动重试。'));
        return;
      }
      if (res && typeof res === 'object' && 'state' in res && res.state) {
        onRefresh(res.state);
      } else if (res && typeof res === 'object' && 'tunnel' in res) {
        onRefresh(res as DaemonUiState);
      }
    } catch {
      // postAction reports the error even if the daemon state never changed.
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  return (
    <section className="page" id="page-about" data-group="settings">
      <NarrowTabs page={page} onNavigate={onNavigate} />
      <div className="page-head">
        <h2>更新与关于</h2>
      </div>
      <p className="lede">daumhost 让服务器上的 agent 把高负载任务交给这台电脑运行。</p>
      <div className="rows">
        <label className="row">
          <span className="text">
            <b>自动更新</b>
            <small id="u-hint">
              {recoveryRequired
                ? '恢复旧版本前不会自动更新'
                : fromGit
                  ? '跟随仓库的新版本自动更新；仓库中有本地改动时不更新'
                  : '有新版本时自动下载并安装；有任务运行时，等任务结束后再更新'}
            </small>
          </span>
          <input
            type="checkbox"
            id="autoupdate"
            role="switch"
            checked={flyingUpdate ?? state.autoUpdate}
            disabled={busy || going || restartRequested || recoveryRequired}
            onChange={async (e) => {
              const on = e.target.checked;
              setFlyingUpdate(on);
              try {
                await run('/autoupdate', { on });
              } finally {
                setFlyingUpdate(null);
              }
            }}
          />
        </label>

        <div className="row">
          <div className="text">
            <b>更新通道</b>
            <small>稳定版适合日常使用，预览版包含最新改动</small>
          </div>
          <div className="ctl">
            <SegControl
              value={channel}
              disabled={busy || going || restartRequested || canRestart || recoveryRequired}
              options={[
                { value: 'stable', label: '稳定版' },
                { value: 'preview', label: '预览版' }
              ]}
              onChange={(c) => void run('/update/channel', { channel: c })}
            />
          </div>
        </div>

        <div className="row">
          <div className="text">
            <b id="u-state" role="status">
              {restartRequested ? '已请求重启，等待后台重新连接…' :
                busy && !going ? '正在请求后台…' :
                going && progress && u.available ? `正在更新至 ${u.available.version}` : uText}
            </b>
            <small id="version">
              {`${fromGit ? '当前版本' : '后台版本'} ${state.version.name}`}
              {state.desktopVersion ? `；桌面版本 ${state.desktopVersion}` : ''}
              {fromGit && state.version.at ? `，提交于${formatDay(state.version.at)}` : ''}
              {pendingVersion ? `；重启后切换至 ${pendingVersion}` : ''}
              {state.deviceFingerprint ? `，指纹 ${state.deviceFingerprint.slice(0, 12)}` : ''}
            </small>
            {progress && (going || downloadInterrupted) && (
              <UpdateProgressPanel
                progress={progress}
                elapsed={u.at == null ? null : Math.max(0, nowMs - u.at)}
                stopped={downloadInterrupted}
              />
            )}
          </div>
          <div className="ctl">
            <button
              type="button"
              id="u-check"
              className={going && !progress ? 'pending' : undefined}
              disabled={busy || going || restartRequested || canRestart || recoveryRequired}
              onClick={() => void run('/update/check')}
            >
              {u.state === 'checking' ? '正在检查…' : '立即检查'}
            </button>
            {u.available && !canRestart && !recoveryRequired && (
              <button
                type="button"
                className="primary"
                disabled={busy || going || restartRequested}
                onClick={() => void run('/update/apply', undefined, true)}
              >
                {downloadInterrupted ? '继续下载安装' : '下载并安装'} {u.available.version}
              </button>
            )}
            {canRestart && (
              <button
                type="button"
                className="primary"
                disabled={busy || going || restartRequested}
                onClick={() => void run('/update/restart', undefined, true, false)}
              >
                重启应用
              </button>
            )}
            {canRollback && (
              <button
                type="button"
                className={recoveryRequired ? 'primary' : undefined}
                disabled={busy || going || restartRequested}
                onClick={() => void run('/update/rollback', undefined, true)}
              >
                回滚至 {u.rollback_version}
              </button>
            )}
          </div>
        </div>

        <div className="row">
          <div className="text">
            <b>日志</b>
            <small id="log-path">{state.paths.log}</small>
          </div>
          <div className="ctl">
            <button
              type="button"
              id="log-open"
              onClick={(e) => {
                void act(e.currentTarget, async () => {
                  if (isFramed() && await openLog()) return;
                  await postAction('/reveal', { path: state.paths.log, show: false });
                });
              }}
            >
              打开日志
            </button>
          </div>
        </div>
      </div>
      <p className="hint">源代码：github.com/daum110715/daumhost，MIT 许可。</p>
    </section>
  );
}
