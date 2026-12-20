import { useEffect, useRef, useState } from 'react';
import {
  act,
  SegmentedStrip,
  useCountUp,
  useRelabelAnim,
  useSwapAnim,
  useUnfold
} from '../anim';
import { postAction } from '../api';
import { SparkChart } from '../components/Charts';
import { connectionState } from '../connection';
import type { PageId } from '../components/Rail';
import {
  elevateRestart,
  formatAgo,
  formatBytesShort,
  formatClock,
  formatTook,
  formatUptime,
  isFramed
} from '../host';
import type { DaemonUiState } from '../types';

interface HomeViewProps {
  state: DaemonUiState;
  gone: boolean;
  nowMs: number;
  onRefresh: (s?: DaemonUiState) => void;
  onNavigate: (page: PageId) => void;
  onOpenKept: (path: string, fromRect: DOMRect) => void;
}

const bytes = (n: number) =>
  n < 1024 ? `${n} B` : n < 1024 ** 2 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1024 ** 2).toFixed(1)} MB`;

export function HomeView({ state, gone, nowMs, onRefresh, onNavigate, onOpenKept }: HomeViewProps) {
  const [openJobs, setOpenJobs] = useState<Set<number>>(() => new Set());
  const [elevateNote, setElevateNote] = useState('');
  const [flyingElevate, setFlyingElevate] = useState<boolean | null>(null);
  const jobsSeenRef = useRef<Set<number> | null>(null);
  const clipShownRef = useRef<string>('');
  const clipFillRef = useRef<HTMLElement>(null);
  const framed = isFramed();

  const { hasSsh, hasRelay, paused, relayActive, tunnel: t } = connectionState(state);
  const many = state.running.length;
  const j = many === 1 ? state.running[0] : null;
  const waiting = state.queued.length ? `，另有 ${state.queued.length} 个任务排队` : '';
  const mode = gone ? 'gone' : many ? 'busy' : t.state === 'up' ? 'idle' : t.state;
  const target = state.config.ssh.target + (state.config.ssh.port ? ` -p ${state.config.ssh.port}` : '');
  const secs = t.retryAt ? Math.max(0, Math.ceil((t.retryAt - nowMs) / 1000)) : 0;
  const tunnelMsg = t.message || t.error || '';

  const modeCopy: Record<string, [string, string, string]> = {
    gone: [
      '未运行',
      '后台进程已停止',
      '托盘程序会在几秒内自动重启它。如果任务栏通知区域中也没有 daumhost，请双击桌面上的「daumhost」。'
    ],
    busy: j
      ? ['执行中', j.what, `${formatClock(j.started)} 开始，已运行 ${formatTook(nowMs - j.started)}${waiting}。`]
      : ['执行中', `正在执行 ${many} 个任务`, `各任务的进度见下方「运行中」${waiting}。`],
    idle: [
      '空闲',
      '等待服务器提交任务',
      relayActive
        ? '已通过 Relay 中继连接。服务器提交的任务会在这台电脑上运行。'
        : `已连接服务器，隧道于 ${t.since ? formatClock(t.since) : ''} 建立。服务器通过 daumhost 命令提交的任务会在这台电脑上运行。`
    ],
    connecting: ['连接中', '正在连接服务器', relayActive ? '正在连接 Relay 中继。' : `ssh ${target}`],
    retry: [
      '重连中',
      '无法连接服务器',
      tunnelMsg || '网络中断，或这台电脑刚从睡眠中唤醒。daumhost 会自动重新连接。'
    ],
    auth: [
      '登录失败',
      '无法登录服务器',
      `${tunnelMsg ? `${tunnelMsg}。` : ''}自动连接须使用无需密码的密钥登录：请在终端中运行 ssh ${target}，确认无需输入密码即可登录，然后单击「重新连接」。`
    ],
    off: ['已暂停', '不接收任务', '隧道已关闭，服务器无法提交任务。单击「恢复接收任务」即可重新连接。'],
    unset: ['未配置', '尚未填写服务器', '在「设置 → 连接」中填写 SSH 地址或 Relay 中继后，daumhost 会自动连接。']
  };

  const [word, what, detail] = modeCopy[mode] ?? [mode, '', ''];
  const wordRef = useSwapAnim<HTMLHeadingElement>(word);
  const whatRef = useSwapAnim<HTMLParagraphElement>(what);
  const toggleLabel = paused ? '恢复接收任务' : '暂停接收任务';
  const toggleRef = useRelabelAnim<HTMLButtonElement>(toggleLabel);

  const totalToday = state.today.done + state.today.failed;
  const todayText = useCountUp(totalToday);
  const queueText = useCountUp(state.queued.length);
  const lastJob = state.jobs[0];

  const showRetryStrip = !gone && mode === 'retry';
  const showJobStrip = Boolean(j?.total && j.total > 0);
  const stripFill = showJobStrip && j?.total
    ? Math.max(0, Math.min(1, j.n / j.total))
    : showRetryStrip
      ? (t.wait ? (secs * 1000) / t.wait : 0)
      : null;
  const stripWrapRef = useUnfold<HTMLDivElement>(showJobStrip || showRetryStrip);
  const noticeRef = useUnfold<HTMLDivElement>(!gone && state.missing.length > 0);

  const activeAll = [
    ...state.running.map((x) => ({ ...x, queued: false, at: x.started })),
    ...state.queued.map((x) => ({ ...x, queued: true, started: x.at, n: 0, total: null as number | null }))
  ];
  const activeSecRef = useUnfold<HTMLElement>(activeAll.length >= 2);

  const clip = state.clipboard;
  const clipSecRef = useUnfold<HTMLElement>(Boolean(clip?.on));
  const clipGoing = clip?.going as { at: number; way: string; type: 'text' | 'image'; size: number; sent: number } | null;
  const clipWaiting = clip?.waiting as { type: 'text' | 'image'; size: number } | null;
  const clipLast = clip?.last as { ok: boolean; way: string; type: 'text' | 'image'; size: number; why?: string; at: number; again?: boolean } | null;

  useEffect(() => {
    const fillEl = clipFillRef.current;
    const nowKey = clipGoing ? `${clipGoing.at}` : '';
    if (fillEl && nowKey && nowKey !== clipShownRef.current) {
      fillEl.style.transition = 'none';
      fillEl.style.width = '0%';
      void fillEl.offsetWidth;
      fillEl.style.transition = '';
    }
    clipShownRef.current = nowKey;
  }, [clipGoing?.at]);

  let clipLeft = '还没有同步过内容。在这台电脑上复制文字或图片，会同步到服务器的 ~/.daumhost/clipboard/。';
  let clipRight = '';
  let clipWidth = 0;
  if (clipGoing) {
    clipWidth = clipGoing.size ? clipGoing.sent / clipGoing.size : 1;
    clipLeft = `${clipGoing.way === 'up' ? '正在同步到服务器' : '服务器正在写入'}：${clipGoing.type === 'image' ? '图片' : '文字'}，${bytes(clipGoing.size)}`;
    clipRight = `${Math.floor(clipWidth * 100)}%`;
  } else if (clipWaiting) {
    clipLeft = `等隧道连上后同步：${clipWaiting.type === 'image' ? '图片' : '文字'}，${bytes(clipWaiting.size)}`;
  } else if (clipLast) {
    clipWidth = 1;
    clipLeft =
      clipLast.ok === false
        ? `${clipLast.way === 'up' ? '同步到服务器' : '写入剪贴板'}失败：${clipLast.why ?? ''}`
        : `${clipLast.way === 'up' ? '已同步到服务器' : '服务器已写入'}：${clipLast.type === 'image' ? '图片' : '文字'}，${bytes(clipLast.size)}`;
    clipRight = clipLast.ok === false && clipLast.again ? '15 秒后重试' : formatAgo(clipLast.at);
  }

  const cpuName = (state.machine?.cpuName || '')
    .replace(/\s+/g, ' ')
    .replace(/\(R\)|\(TM\)|CPU|Processor|\d+-Core/gi, '')
    .trim();
  const memSamples = state.machine?.mem ?? [];
  const memLast = memSamples.length ? memSamples[memSamples.length - 1] : 0;

  const arrivedIds = new Set<number>();
  if (jobsSeenRef.current) {
    for (const job of state.jobs) {
      if (!jobsSeenRef.current.has(job.id)) arrivedIds.add(job.id);
    }
  }
  useEffect(() => {
    jobsSeenRef.current = new Set(state.jobs.map((job) => job.id));
  }, [state.jobs]);

  const toggleJob = (id: number) => {
    setOpenJobs((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  return (
    <section className="page" id="page-home">
      <div className="state" aria-live="polite">
        <h2 className="state-word" id="state-word" ref={wordRef}>
          {word}
        </h2>
        <p className="state-what" id="state-what" ref={whatRef}>
          {what}
        </p>
        <p className="state-detail" id="state-detail">
          {detail}
        </p>
        <div className="actions">
          <button
            type="button"
            id="reconnect"
            hidden={!['retry', 'auth', 'connecting'].includes(t.state)}
            disabled={gone}
            className={t.state === 'auth' ? 'primary' : undefined}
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
            id="toggle"
            ref={toggleRef}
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
            {toggleLabel}
          </button>
        </div>

        <div className="strip-wrap" id="strip-wrap" ref={stripWrapRef} hidden>
          <SegmentedStrip id="strip" fill={stripFill} segs={48} />
          <div className="strip-meta">
            <span id="strip-left">
              {showJobStrip && j?.total
                ? `${j.n} / ${j.total}，${Math.floor((j.n / j.total) * 100)}%`
                : showRetryStrip
                  ? `${secs} 秒后重新连接`
                  : ''}
            </span>
            <span id="strip-right">
              {showJobStrip && j?.total && j.n
                ? `预计还需 ${formatTook(((j.total - j.n) * (nowMs - j.started)) / j.n)}`
                : ''}
            </span>
          </div>
        </div>
      </div>

      <div className="notice" id="notice" ref={noticeRef} hidden>
        <p id="notice-text">
          {`设置尚不完整，缺少${state.missing.join('、')}。补全之前，相关任务无法运行。`}
        </p>
        <button
          type="button"
          id="notice-go"
          onClick={() => onNavigate(hasSsh || hasRelay ? 'workspaces' : 'connection')}
        >
          去填写
        </button>
      </div>

      <div className="figures">
        <div className="figure">
          <span>今天</span>
          <b id="f-today">{todayText}</b>
          <small id="f-today-sub">
            {state.today.failed
              ? `个任务，${state.today.failed} 个失败`
              : totalToday
                ? '个任务，全部成功'
                : '个任务'}
          </small>
        </div>
        <div className="figure">
          <span>上一个任务</span>
          <b id="f-last">{lastJob ? formatTook(lastJob.ms) : '—'}</b>
          <small id="f-last-sub">
            {lastJob ? `${formatAgo(lastJob.started + lastJob.ms)}，${lastJob.ok ? '成功' : '失败'}` : '暂无'}
          </small>
        </div>
        <div className="figure">
          <span>排队</span>
          <b id="f-queue">{queueText}</b>
          <small>个任务等待</small>
        </div>
        <div className="figure">
          <span>隧道</span>
          <b id="f-tunnel">{!gone && t.state === 'up' && t.since ? formatUptime(nowMs - t.since) : '—'}</b>
          <small id="f-tunnel-sub">
            {!gone && t.state === 'up'
              ? `服务器端口 ${t.port ?? ''}`
              : gone
                ? ''
                : ({
                    connecting: '连接中',
                    retry: '重连中',
                    auth: '登录失败',
                    off: '已关闭',
                    unset: '未配置'
                  }[t.state] ?? '')}
          </small>
        </div>
      </div>

      <section className="block" id="active-sec" ref={activeSecRef} hidden>
        <div className="block-head">
          <h3>运行中</h3>
          <span className="sub-line" id="active-sub">
            {`${state.running.length} 个运行中${state.queued.length ? `，${state.queued.length} 个排队` : ''}，最多同时运行 ${state.parallel} 个`}
          </span>
        </div>
        <div className="panel">
          <ol className="list" id="active">
            {activeAll.map((x) => (
              <li className="job live" key={`${x.queued ? 'q' : 'r'}-${x.id}`}>
                <span className="at num">#{x.id}</span>
                <span className="what">
                  <span>{x.what}</span>
                  <SegmentedStrip
                    className="strip mini"
                    fill={x.total && x.total > 0 ? x.n / x.total : null}
                    segs={32}
                  />
                </span>
                <span className="took num">
                  {x.queued
                    ? `已等待 ${formatTook(nowMs - x.at)}`
                    : x.total && x.total > 0
                      ? `${x.n} / ${x.total}，已运行 ${formatTook(nowMs - x.started)}`
                      : `已运行 ${formatTook(nowMs - x.started)}`}
                </span>
                <span className={`tag ${x.queued ? 'wait' : 'run'}`}>
                  {x.queued ? '排队中' : '运行中'}
                </span>
              </li>
            ))}
          </ol>
        </div>
      </section>

      <section className="block" id="clip-sec" ref={clipSecRef} hidden>
        <div className="block-head">
          <h3>剪贴板</h3>
          <span className="sub-line">与服务器同步</span>
        </div>
        <div
          className={`clip-bar${clipGoing ? ' going' : clipWaiting ? ' wait' : clipLast?.ok === false ? ' bad' : ''}`}
          id="clip-bar"
        >
          <i id="clip-fill" ref={clipFillRef} style={{ width: `${clipWidth * 100}%` }} />
        </div>
        <div className="strip-meta">
          <span id="clip-left">{clipLeft}</span>
          <span className="num" id="clip-right">
            {clipRight}
          </span>
        </div>
      </section>

      <section className="block">
        <div className="block-head">
          <h3>本机</h3>
          <span className="sub-line" id="m-sub">
            {state.machine?.cores
              ? `${state.machine.cores} 个核心，${formatBytesShort(state.machine.memTotal)} 内存`
              : ''}
          </span>
        </div>
        <div className="panel">
          {state.platform === 'win32' && (
            <div className="machine-row" id="admin">
              <label>
                <span className="text">
                  以管理员身份运行
                  <small
                    id="elevate-hint"
                    style={{ display: 'block', fontSize: '12.5px', color: 'var(--ink-3)' }}
                  >
                    {elevateNote ||
                      (state.elevate.admin
                        ? '正以管理员身份运行，预设任务和 Shell 命令都具有管理员权限。'
                        : state.elevate.on
                          ? '下次启动时会请求「用户账户控制」以管理员身份运行。'
                          : '已关闭启动时自动提权。')}
                  </small>
                </span>
                <input
                  type="checkbox"
                  id="elevate"
                  role="switch"
                  checked={flyingElevate ?? state.elevate.on}
                  disabled={gone || flyingElevate !== null}
                  onChange={async (e) => {
                    const on = e.target.checked;
                    setElevateNote('');
                    setFlyingElevate(on);
                    try {
                      const next = await postAction<DaemonUiState>('/elevate', { on }, true);
                      onRefresh(next);
                    } catch (err) {
                      setElevateNote(err instanceof Error ? err.message : '操作失败');
                    } finally {
                      setFlyingElevate(null);
                    }
                  }}
                />
              </label>
              {!state.elevate.admin && framed && (
                <button
                  type="button"
                  id="elevate-now"
                  onClick={async (e) => {
                    const btn = e.currentTarget;
                    setElevateNote('');
                    void act(
                      btn,
                      async () => {
                        const res = await elevateRestart();
                        if (res === 'ok') return true;
                        if (res === 'busy') setElevateNote('当前有任务正在运行，请等待结束后再重新启动。');
                        else if (res === 'cancelled') setElevateNote('已取消「用户账户控制」授权。');
                        else if (res === 'unavailable') {
                          setElevateNote('桌面后台还未就绪或由其他窗口启动。可以完全退出 daumhost，再从启动图标选择「以管理员身份运行」。');
                        }
                        else setElevateNote(`无法以管理员身份重新启动（${res}）。`);
                        return false;
                      },
                      false
                    );
                  }}
                >
                  以管理员身份重新启动
                </button>
              )}
            </div>
          )}
          <div className="charts">
            <SparkChart
              id="c-cpu"
              className="c-cpu"
              label="处理器"
              values={state.machine?.cpu ?? []}
              sampleTime={state.machine?.t ?? 0}
              detail={cpuName}
            />
            <SparkChart
              id="c-mem"
              className="c-mem"
              label="内存"
              values={state.machine?.mem ?? []}
              sampleTime={state.machine?.t ?? 0}
              detail={`已用 ${formatBytesShort(((state.machine?.memTotal ?? 0) * memLast) / 100)}`}
            />
            <SparkChart
              id="c-gpu"
              className="c-gpu"
              label="显卡"
              values={state.machine?.gpu ?? []}
              sampleTime={state.machine?.t ?? 0}
              detail={state.machine?.gpuName ?? ''}
              hidden={!state.machine?.gpu || state.machine.gpu.length === 0}
            />
          </div>
        </div>
      </section>

      <section className="block">
        <div className="block-head">
          <h3>最近的任务</h3>
          <span className="sub-line" id="jobs-sub">
            {state.jobs.length ? `${state.jobs.length} 个，最新的在前` : ''}
          </span>
        </div>
        <div className="panel">
          <ol className="list" id="jobs">
            {state.jobs.map((job) => {
              const isOpen = openJobs.has(job.id);
              const kept = job.paths?.length ? job.paths : null;
              const arrived = arrivedIds.has(job.id);
              return (
                <li key={job.id} className={arrived ? 'arrive' : undefined}>
                  <div
                    className="job"
                    tabIndex={0}
                    role="button"
                    aria-expanded={isOpen}
                    style={
                      arrived
                        ? ({ '--flash': job.ok ? 'var(--ok)' : 'var(--bad)' } as React.CSSProperties)
                        : undefined
                    }
                    onClick={() => toggleJob(job.id)}
                    onKeyDown={(e) => {
                      if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) {
                        e.preventDefault();
                        toggleJob(job.id);
                      }
                    }}
                  >
                    <span className="at num">{formatClock(job.started)}</span>
                    <span className="what">{job.what}</span>
                    <span className="took num">{formatTook(job.ms)}</span>
                    <span className={`tag ${job.ok ? 'ok' : 'bad'}`}>{job.ok ? '成功' : '失败'}</span>
                    {kept && (
                      <button
                        type="button"
                        className="open"
                        onClick={(e) => {
                          e.stopPropagation();
                          onOpenKept(kept[0], e.currentTarget.getBoundingClientRect());
                        }}
                      >
                        打开
                      </button>
                    )}
                  </div>
                  <div className={`fold${isOpen ? ' open' : ''}`}>
                    <div>
                      {kept && (
                        <div className="acts">
                          <button
                            type="button"
                            onClick={(e) => onOpenKept(kept[0], e.currentTarget.getBoundingClientRect())}
                          >
                            在「输出」中查看
                          </button>
                          <button
                            type="button"
                            onClick={(e) => {
                              void act(e.currentTarget, async () => {
                                await postAction('/reveal', { path: kept[0], show: true });
                              });
                            }}
                          >
                            在文件夹中显示
                          </button>
                        </div>
                      )}
                      <pre className="out">
                        {(job.files?.length ? `已返回服务器：${job.files.join('、')}\n\n` : '') +
                          (job.tail || '（无输出）').trim()}
                      </pre>
                    </div>
                  </div>
                </li>
              );
            })}
          </ol>
          <p className="empty" id="empty" hidden={state.jobs.length > 0}>
            暂无任务。服务器通过 daumhost 命令提交的任务会列在这里：单击任务可以查看它的输出，单击「打开」可以查看它生成的文件。
          </p>
        </div>
      </section>

      <p className="foot">
        关闭此窗口后，daumhost 仍在后台运行。如需退出，请右键单击任务栏通知区域中的 daumhost 图标。
      </p>
    </section>
  );
}
