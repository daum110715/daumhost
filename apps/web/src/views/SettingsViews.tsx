import { useEffect, useState } from 'react';
import { postAction } from '../api';
import { formatClock } from '../host';
import type { ConfirmState } from '../components/Dialogs';
import type { DaemonUiState, ThemeName } from '../types';

interface SettingsSharedProps {
  state: DaemonUiState;
  onRefresh: (s?: DaemonUiState) => void;
  onAsk: (opts: Omit<ConfirmState, 'resolve'>) => Promise<boolean>;
  onThemePick: (theme: ThemeName, origin: [number, number]) => void;
}

export function ConnectionView({ state, onRefresh }: SettingsSharedProps) {
  const [target, setTarget] = useState(state.config.ssh.target);
  const [port, setPort] = useState(state.config.ssh.port);
  const [via, setVia] = useState(state.config.ssh.via);
  const [status, setStatus] = useState('');
  const [relayEnabled, setRelayEnabled] = useState(state.config.relay.enabled);
  const [relayUrl, setRelayUrl] = useState(state.config.relay.url);
  const [relayToken, setRelayToken] = useState(state.config.relay.token);
  const [relayStatus, setRelayStatus] = useState('');

  useEffect(() => {
    setTarget(state.config.ssh.target);
    setPort(state.config.ssh.port);
    setVia(state.config.ssh.via);
    setRelayEnabled(state.config.relay.enabled);
    setRelayUrl(state.config.relay.url);
    setRelayToken(state.config.relay.token);
  }, [
    state.config.ssh.target,
    state.config.ssh.port,
    state.config.ssh.via,
    state.config.relay.enabled,
    state.config.relay.url,
    state.config.relay.token
  ]);

  const saveSsh = async (next: { target: string; port: string; via: string }) => {
    setStatus('保存中…');
    try {
      const updated = await postAction<DaemonUiState>('/config', {
        ssh: next,
        relay: state.config.relay,
        workspaces: state.config.workspaces
      });
      onRefresh(updated);
      setStatus('已保存');
    } catch (err) {
      setStatus(err instanceof Error ? err.message : '保存失败');
    }
  };

  const saveRelay = async (nextRelay: typeof state.config.relay) => {
    setRelayStatus('保存中…');
    try {
      const updated = await postAction<DaemonUiState>('/config', {
        ssh: state.config.ssh,
        relay: nextRelay,
        workspaces: state.config.workspaces
      });
      onRefresh(updated);
      setRelayStatus('已保存');
    } catch (err) {
      setRelayStatus(err instanceof Error ? err.message : '保存失败');
    }
  };

  const t = state.tunnel;

  return (
    <section className="page" id="page-connection" data-group="settings">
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
                placeholder="用户名@服务器"
                spellCheck={false}
                autoComplete="off"
                value={target}
                onChange={(e) => setTarget(e.target.value)}
                onBlur={() => void saveSsh({ target, port, via })}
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
                onChange={(e) => setPort(e.target.value)}
                onBlur={() => void saveSsh({ target, port, via })}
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
              onChange={(e) => setVia(e.target.value)}
              onBlur={() => void saveSsh({ target, port, via })}
            />
          </label>
        </div>
      </div>
      <p className="hint">
        修改后自动保存，并重新连接。网络把 SSH 限速时，「经由」填服务器上 bridge 的 HTTPS 地址，隧道改走 HTTPS。
        <span className="status" id="ssh-status" role="status">
          {status ? ` ${status}` : ''}
        </span>
      </p>

      <section className="block">
        <div className="block-head">
          <h3>隧道</h3>
        </div>
        <div className="rows">
          <div className="row">
            <div className="text">
              <b id="tun-state">{t.state === 'up' ? '已连接' : t.state}</b>
              <small id="tun-detail">
                {t.state === 'up'
                  ? `服务器端口 ${t.port ?? ''}，于 ${formatClock(t.since)} 建立`
                  : t.error || ''}
              </small>
            </div>
            <div className="ctl">
              <button
                type="button"
                id="tun-reconnect"
                onClick={() => void postAction<DaemonUiState>('/reconnect').then(onRefresh).catch(() => {})}
              >
                重新连接
              </button>
              <button
                type="button"
                id="tun-toggle"
                onClick={() =>
                  void postAction<DaemonUiState>(t.state === 'off' ? '/resume' : '/pause')
                    .then(onRefresh)
                    .catch(() => {})
                }
              >
                {t.state === 'off' ? '恢复接收任务' : '暂停接收任务'}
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
            <label className="row" style={{ padding: 0, border: 0 }}>
              <span className="text">
                <b>启用 Ed25519 中继连接</b>
                <small>与反向 SSH 并行，支持通过中继网关双向通信</small>
              </span>
              <input
                type="checkbox"
                role="switch"
                checked={relayEnabled}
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
                onChange={(e) => setRelayUrl(e.target.value)}
                onBlur={() =>
                  void saveRelay({ ...state.config.relay, enabled: relayEnabled, url: relayUrl, token: relayToken })
                }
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
                onChange={(e) => setRelayToken(e.target.value)}
                onBlur={() =>
                  void saveRelay({ ...state.config.relay, enabled: relayEnabled, url: relayUrl, token: relayToken })
                }
              />
            </label>
          </div>
        </div>
        <p className="hint">
          {state.relay?.status.message || ''}
          {relayStatus ? ` ${relayStatus}` : ''}
        </p>
      </section>
    </section>
  );
}

export function WorkspacesView({ state, onRefresh, onAsk }: SettingsSharedProps) {
  const [adding, setAdding] = useState(false);
  const [newName, setNewName] = useState('');
  const [newPath, setNewPath] = useState('');
  const [newError, setNewError] = useState('');
  const [openIdx, setOpenIdx] = useState<number | null>(null);

  const handleAdd = async () => {
    setNewError('');
    if (!newPath.trim()) {
      setNewError('请填写文件夹路径');
      return;
    }
    const nextWs = [...state.config.workspaces, { name: newName.trim(), path: newPath.trim(), env: {} }];
    try {
      const updated = await postAction<DaemonUiState>('/config', {
        ssh: state.config.ssh,
        relay: state.config.relay,
        workspaces: nextWs
      });
      onRefresh(updated);
      setNewName('');
      setNewPath('');
      setAdding(false);
    } catch (err) {
      setNewError(err instanceof Error ? err.message : '添加失败');
    }
  };

  const handleRemove = async (idx: number) => {
    const entry = state.config.workspaces[idx];
    const seen = state.workspaces[idx];
    const label = seen?.name || entry.name || entry.path;
    const ok = await onAsk({
      title: '移除工作区',
      from: label,
      body: `移除工作区 ${label}？移除后，服务器无法再运行其中的预设任务；文件夹本身不受影响。`,
      ok: '移除'
    });
    if (!ok) return;
    const nextWs = state.config.workspaces.filter((_, i) => i !== idx);
    const updated = await postAction<DaemonUiState>('/config', {
      ssh: state.config.ssh,
      relay: state.config.relay,
      workspaces: nextWs
    });
    onRefresh(updated);
  };

  return (
    <section className="page" id="page-workspaces" data-group="settings">
      <div className="page-head">
        <h2>工作区</h2>
        <span className="sub-line" id="ws-sub">
          {state.config.workspaces.length} 个已登记
        </span>
      </div>
      <p className="lede">
        任务只在已登记的工作区中运行。工作区根目录下的 daumhost.json 规定它需要哪些设置、提供哪些预设任务；登记工作区，即表示信任它的预设任务。
      </p>

      <div id="ws-list">
        {state.config.workspaces.map((w, idx) => {
          const seen = state.workspaces[idx];
          const isOpen = openIdx === idx;
          return (
            <div className={`panel ws-item${isOpen ? ' open' : ''}`} key={`${w.name}-${w.path}-${idx}`}>
              <button
                type="button"
                className="ws-head"
                onClick={() => setOpenIdx(isOpen ? null : idx)}
              >
                <i className={`dot ${seen?.missing?.length || seen?.error ? 'wait' : 'ok'}`} />
                <b>{seen?.name || w.name || w.path}</b>
                <small>{w.path}</small>
              </button>
              {isOpen && (
                <div className="ws-body">
                  {seen?.error && <p className="err">{seen.error}</p>}
                  {seen?.presets?.length ? (
                    <ul className="ws-presets">
                      {seen.presets.map((p) => (
                        <li key={p.name}>
                          <code>{p.name}</code>
                          <span>{p.description}</span>
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="hint" style={{ margin: 0 }}>
                      暂无预设任务
                    </p>
                  )}
                  <div className="acts" style={{ marginTop: '12px' }}>
                    <button type="button" onClick={() => void handleRemove(idx)}>
                      移除工作区
                    </button>
                  </div>
                </div>
              )}
            </div>
          );
        })}
      </div>

      <div className="panel add-panel">
        {!adding ? (
          <button type="button" id="ws-add" onClick={() => setAdding(true)}>
            添加工作区
          </button>
        ) : (
          <div id="ws-add-form">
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
                  />
                </label>
              </div>
              <p className="hint" style={{ margin: 0 }}>
                名称留空时，使用 daumhost.json 中的名称，再没有就用文件夹名。
              </p>
              <div className="acts">
                <button type="button" className="primary" id="ws-new-add" onClick={() => void handleAdd()}>
                  添加
                </button>
                <button
                  type="button"
                  id="ws-new-cancel"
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
        )}
      </div>
    </section>
  );
}

export function AccessView({ state, onRefresh, onAsk }: SettingsSharedProps) {
  const [manageError, setManageError] = useState('');
  const [clipError, setClipError] = useState('');
  const [shellError, setShellError] = useState('');

  const setManage = async (mode: 'off' | 'ask' | 'allow') => {
    setManageError('');
    if (mode === 'allow') {
      const ok = await onAsk({
        title: '无需审批管理工作区',
        body: '选择「无需审批」后，服务器不经批准就能登记工作区、新建文件夹、查看这台电脑的任意文件夹，并运行工作区中的预设任务，这些任务以 daumhost 运行账户的权限执行。确定吗？'
      });
      if (!ok) return;
    }
    try {
      const next = await postAction<DaemonUiState>('/manage', { mode }, true);
      onRefresh(next);
    } catch (err) {
      setManageError(err instanceof Error ? err.message : '操作失败');
    }
  };

  const toggleClipboard = async (on: boolean) => {
    setClipError('');
    if (on) {
      const ok = await onAsk({
        title: '同步剪贴板',
        body: '开启后，在这台电脑上复制的所有文字和图片都会自动发送到服务器，服务器也可以随时改写这台电脑的剪贴板。确定开启吗？'
      });
      if (!ok) return;
    }
    try {
      const next = await postAction<DaemonUiState>('/clipboard', { on }, true);
      onRefresh(next);
    } catch (err) {
      setClipError(err instanceof Error ? err.message : '操作失败');
    }
  };

  const toggleYolo = async () => {
    setShellError('');
    const turningOn = !state.config.shell.yolo;
    if (turningOn) {
      const ok = await onAsk({
        title: '开启 YOLO 模式',
        body: '开启后，在手动关闭前（含重启后继承），服务器可以用 daumhost 账户的权限执行任意 Shell 命令，并使用任意工作目录。确定开启 YOLO 吗？'
      });
      if (!ok) return;
    }
    try {
      const next = await postAction<DaemonUiState>('/shell/yolo', { on: turningOn }, true);
      onRefresh(next);
    } catch (err) {
      setShellError(err instanceof Error ? err.message : '操作失败');
    }
  };

  return (
    <section className="page" id="page-access" data-group="settings">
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
            <small id="manage-hint">控制服务器能否新增、修改或浏览工作区目录</small>
            <small className="err" id="manage-error" role="alert">
              {manageError}
            </small>
          </div>
          <div className="ctl">
            <span className="seg" id="manage">
              {(
                [
                  ['off', '关闭'],
                  ['ask', '需要审批'],
                  ['allow', '无需审批']
                ] as const
              ).map(([m, label]) => (
                <button
                  key={m}
                  type="button"
                  data-manage={m}
                  aria-pressed={state.manage.mode === m}
                  onClick={() => void setManage(m)}
                >
                  {label}
                </button>
              ))}
            </span>
          </div>
        </div>

        <label className="row">
          <span className="text">
            <b>同步剪贴板</b>
            <small>
              在这台电脑上复制的文字和图片，约 1 秒内同步到服务器的 <code>~/.daumhost/clipboard/</code>；服务器也可以写入这台电脑的剪贴板。密码管理器标记为敏感的内容和超过 20 MB 的内容不同步。
            </small>
            <small className="err" id="clip-error" role="alert">
              {clipError}
            </small>
          </span>
          <input
            type="checkbox"
            id="clipboard"
            role="switch"
            checked={state.clipboard.on}
            onChange={(e) => void toggleClipboard(e.target.checked)}
          />
        </label>
      </div>

      <section className="block">
        <div className="block-head">
          <h3>Shell 任务</h3>
          <span className="sub-line" id="shell-mode">
            {state.shell.mode}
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
              checked={state.config.shell.enabled}
              onChange={(e) => {
                setShellError('');
                void postAction<DaemonUiState>('/shell/enabled', { on: e.target.checked }, true)
                  .then(onRefresh)
                  .catch((err) => setShellError(err instanceof Error ? err.message : '操作失败'));
              }}
            />
          </label>
          <div className="row">
            <div className="text">
              <b>YOLO 模式</b>
              <small>
                允许任意命令和任意工作目录，无需审批。开关状态会自动保存并在下次启动时继承。
              </small>
              <small id="shell-admin">
                {state.shell.admin ? '当前已以管理员身份运行' : '当前为普通权限'}
              </small>
            </div>
            <div className="ctl">
              <button type="button" id="shell-yolo" onClick={() => void toggleYolo()}>
                {state.config.shell.yolo ? '关闭 YOLO' : '开启 YOLO'}
              </button>
            </div>
          </div>
        </div>
        <p className="hint">
          目录检查和白名单是授权机制，不是系统沙箱：获准的命令和预设任务都拥有 daumhost 运行账户的全部权限。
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
              <li className="empty-rule">暂无白名单规则</li>
            ) : (
              state.shell.rules.map((r, i) => (
                <li key={`${r.command}-${r.cwd}-${i}`}>
                  <div>
                    <code>{r.command}</code>
                    <small>{r.cwd}</small>
                  </div>
                  <button
                    type="button"
                    className="link"
                    onClick={() =>
                      void postAction<DaemonUiState>('/shell/remove', { index: i }, true)
                        .then(onRefresh)
                        .catch((err) => setShellError(err instanceof Error ? err.message : '移除失败'))
                    }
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

export function MachineView({ state, onRefresh, onThemePick }: SettingsSharedProps) {
  return (
    <section className="page" id="page-machine" data-group="settings">
      <div className="page-head">
        <h2>本机</h2>
      </div>
      <p className="lede">这台电脑上的 daumhost 怎么运行。「以管理员身份运行」在「总览」页的「本机」中设置。</p>
      <div className="rows">
        <div className="row">
          <div className="text">
            <b>外观</b>
            <small>
              梅紫：暖白纸和梅紫墨色。青绿：略带青色的浅色纸，选中处和「执行中」用绿与青之间的一小段渐变。这两套随系统切换浅色和深色。奶白：daum.pw 的奶白底和琥珀色，只有浅色。
            </small>
          </div>
          <div className="ctl">
            <span className="seg" id="theme">
              {(
                [
                  ['plum', '梅紫'],
                  ['teal', '青绿'],
                  ['cream', '奶白']
                ] as Array<[ThemeName, string]>
              ).map(([name, label]) => (
                <button
                  key={name}
                  type="button"
                  data-theme-name={name}
                  aria-pressed={state.theme === name}
                  onClick={(e) => {
                    onThemePick(name, [e.clientX, e.clientY]);
                    void postAction<DaemonUiState>('/theme', { theme: name }).then(onRefresh).catch(() => {});
                  }}
                >
                  {label}
                </button>
              ))}
            </span>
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
                onClick={() =>
                  void postAction<DaemonUiState>('/parallel', { n: Math.max(1, state.parallel - 1) })
                    .then(onRefresh)
                    .catch(() => {})
                }
              >
                −
              </button>
              <b className="num" id="par-n">
                {state.parallel}
              </b>
              <button
                type="button"
                id="par-inc"
                aria-label="增加"
                onClick={() =>
                  void postAction<DaemonUiState>('/parallel', { n: Math.min(16, state.parallel + 1) })
                    .then(onRefresh)
                    .catch(() => {})
                }
              >
                +
              </button>
            </span>
          </div>
        </div>

        <label className="row" id="autostart-row">
          <span className="text">
            <b>登录 Windows 后自动启动</b>
            <small>登录后在后台运行，可在任务管理器的「启动应用」中查看。</small>
          </span>
          <input
            type="checkbox"
            id="autostart"
            role="switch"
            checked={state.autostart}
            onChange={(e) =>
              void postAction<DaemonUiState>('/autostart', { on: e.target.checked })
                .then(onRefresh)
                .catch(() => {})
            }
          />
        </label>

        {state.canShortcut && (
          <label className="row" id="shortcut-row">
            <span className="text">
              <b>在桌面和开始菜单中创建快捷方式</b>
              <small>双击「daumhost」即可打开此窗口，不显示终端窗口。</small>
            </span>
            <input
              type="checkbox"
              id="shortcut"
              role="switch"
              checked={state.shortcut}
              onChange={(e) =>
                void postAction<DaemonUiState>('/shortcut', { on: e.target.checked })
                  .then(onRefresh)
                  .catch(() => {})
              }
            />
          </label>
        )}
      </div>
    </section>
  );
}

export function AboutView({ state, onRefresh }: SettingsSharedProps) {
  const [busy, setBusy] = useState(false);
  const channel = state.updateChannel ?? state.config.updateChannel ?? 'stable';

  const run = async (path: string, body?: unknown, sensitive = false) => {
    setBusy(true);
    try {
      const res = await postAction<DaemonUiState | { state: DaemonUiState }>(path, body, sensitive);
      if (res && typeof res === 'object' && 'state' in res && res.state) {
        onRefresh(res.state);
      } else {
        onRefresh(res as DaemonUiState);
      }
    } catch {
      // state will hold update message
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="page" id="page-about" data-group="settings">
      <div className="page-head">
        <h2>更新与关于</h2>
      </div>
      <p className="lede">daumhost 让服务器上的 agent 把高负载任务交给这台电脑运行。</p>
      <div className="rows">
        <label className="row">
          <span className="text">
            <b>自动更新</b>
            <small id="u-hint">有新版本时自动下载并安装</small>
          </span>
          <input
            type="checkbox"
            id="autoupdate"
            role="switch"
            checked={state.autoUpdate}
            onChange={(e) => void run('/autoupdate', { on: e.target.checked })}
          />
        </label>

        <div className="row">
          <div className="text">
            <b>更新通道</b>
            <small>稳定版适合日常使用，预览版包含最新改动</small>
          </div>
          <div className="ctl">
            <span className="seg">
              <button
                type="button"
                aria-pressed={channel === 'stable'}
                onClick={() => void run('/update/channel', { channel: 'stable' })}
              >
                稳定版
              </button>
              <button
                type="button"
                aria-pressed={channel === 'preview'}
                onClick={() => void run('/update/channel', { channel: 'preview' })}
              >
                预览版
              </button>
            </span>
          </div>
        </div>

        <div className="row">
          <div className="text">
            <b id="u-state">{state.update.message || '尚未检查'}</b>
            <small id="version">
              当前版本 {state.version.name} ({state.version.kind})
              {state.deviceFingerprint ? ` · 指纹 ${state.deviceFingerprint.slice(0, 12)}` : ''}
            </small>
          </div>
          <div className="ctl">
            <button type="button" id="u-check" disabled={busy} onClick={() => void run('/update/check')}>
              立即检查
            </button>
            {state.update.available && (
              <button
                type="button"
                className="primary"
                disabled={busy}
                onClick={() => void run('/update/apply', undefined, true)}
              >
                下载并安装 {state.update.available.version}
              </button>
            )}
            {state.update.state === 'restart_required' && (
              <button
                type="button"
                className="primary"
                disabled={busy}
                onClick={() => void run('/update/restart', undefined, true)}
              >
                重启应用
              </button>
            )}
            {state.update.rollback_version && (
              <button
                type="button"
                disabled={busy}
                onClick={() => void run('/update/rollback', undefined, true)}
              >
                回滚至 {state.update.rollback_version}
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
              onClick={() =>
                void postAction('/reveal', { path: state.paths.log, select: false }).catch(() => {})
              }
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
