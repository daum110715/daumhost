import { useState } from 'react';
import { postAction } from '../api';
import { SparkChart } from '../components/Charts';
import { formatAgo, formatBytesShort, formatClock, formatTook, formatUptime } from '../host';
import type { DaemonUiState } from '../types';
import type { PageId } from '../components/Rail';

interface HomeViewProps {
  state: DaemonUiState;
  gone: boolean;
  onRefresh: (s?: DaemonUiState) => void;
  onNavigate: (page: PageId) => void;
}

export function HomeView({ state, gone, onRefresh, onNavigate }: HomeViewProps) {
  const [openJob, setOpenJob] = useState<number | null>(null);
  const [elevateError, setElevateError] = useState('');
  const [busyAction, setBusyAction] = useState(false);

  const t = state.tunnel;
  const now = Date.now();
  const many = state.running.length;
  const j = many === 1 ? state.running[0] : null;
  const waiting = state.queued.length ? `，另有 ${state.queued.length} 个任务排队` : '';
  const mode = gone ? 'gone' : many ? 'busy' : t.state === 'up' ? 'idle' : t.state;
  const target = state.config.ssh.target + (state.config.ssh.port ? ` -p ${state.config.ssh.port}` : '');

  const modeCopy: Record<string, [string, string, string]> = {
    gone: [
      '未运行',
      '后台进程已停止',
      '托盘程序会在几秒内自动重启它。如果任务栏通知区域中也没有 daumhost，请双击桌面上的「daumhost」。'
    ],
    busy: j
      ? ['执行中', j.what, `${formatClock(j.started)} 开始，已运行 ${formatTook(now - j.started)}${waiting}。`]
      : ['执行中', `正在执行 ${many} 个任务`, `各任务的进度见下方「运行中」${waiting}。`],
    idle: [
      '空闲',
      '等待服务器提交任务',
      `已连接服务器，隧道于 ${t.since ? formatClock(t.since) : ''} 建立。服务器通过 daumhost 命令提交的任务会在这台电脑上运行。`
    ],
    connecting: ['连接中', '正在连接服务器', `ssh ${target}`],
    retry: [
      '重连中',
      '无法连接服务器',
      t.error || '网络中断，或这台电脑刚从睡眠中唤醒。daumhost 会自动重新连接。'
    ],
    auth: [
      '登录失败',
      '无法登录服务器',
      `${t.error ? `${t.error}。` : ''}自动连接须使用无需密码的密钥登录：请在终端中运行 ssh ${target}，确认无需输入密码即可登录，然后单击「重新连接」。`
    ],
    off: ['已暂停', '不接收任务', '隧道已关闭，服务器无法提交任务。单击「恢复接收任务」即可重新连接。'],
    unset: ['未配置', '尚未填写服务器', '在「设置 → 连接」中填写服务器的 SSH 地址后，daumhost 会自动连接。']
  };

  const [word, what, detail] = modeCopy[mode] ?? [mode, '', ''];

  const totalToday = state.today.done + state.today.failed;
  const lastJob = state.jobs[0];
  const progress = j?.total && j.total > 0 ? Math.max(0, Math.min(1, j.n / j.total)) : null;

  const cpuName = (state.machine?.cpuName || '')
    .replace(/\s+/g, ' ')
    .replace(/\(R\)|\(TM\)|CPU|Processor|\d+-Core/gi, '')
    .trim();
  const memSamples = state.machine?.mem ?? [];
  const memLast = memSamples.length ? memSamples[memSamples.length - 1] : 0;

  const runAction = async (path: string, body?: unknown) => {
    setBusyAction(true);
    try {
      const next = await postAction<DaemonUiState>(path, body);
      onRefresh(next);
    } catch {
      // ignore transient error
    } finally {
      setBusyAction(false);
    }
  };

  const missingText = state.missing.length
    ? state.config.ssh.target
      ? '还有工作区配置未完成，填写后即可接收任务。'
      : '尚未填写服务器 SSH 地址，填写后会自动连接。'
    : '';

  return (
    <section className="page" id="page-home">
      <div className="state" aria-live="polite">
        <h2 className="state-word" id="state-word">
          {word}
        </h2>
        <p className="state-what" id="state-what">
          {what}
        </p>
        <p className="state-detail" id="state-detail">
          {detail}
        </p>
        <div className="actions">
          <button
            type="button"
            id="reconnect"
            hidden={gone || !['retry', 'auth', 'connecting'].includes(t.state)}
            className={t.state === 'auth' ? 'primary' : undefined}
            disabled={busyAction}
            onClick={() => void runAction('/reconnect')}
          >
            重新连接
          </button>
          <button
            type="button"
            id="toggle"
            hidden={gone}
            className={t.state === 'off' ? 'primary' : undefined}
            disabled={busyAction}
            onClick={() => void runAction(t.state === 'off' ? '/resume' : '/pause')}
          >
            {t.state === 'off' ? '恢复接收任务' : '暂停接收任务'}
          </button>
        </div>

        <div className={`strip-wrap${progress != null ? ' open' : ''}`} id="strip-wrap" hidden={progress == null}>
          <div className="strip" id="strip">
            <i style={{ width: `${(progress ?? 0) * 100}%` }} />
          </div>
          <div className="strip-meta">
            <span id="strip-left">
              {j && j.total ? `${j.n} / ${j.total}，${Math.floor((j.n / j.total) * 100)}%` : ''}
            </span>
            <span id="strip-right">
              {j && j.total && j.n
                ? `预计还需 ${formatTook(((j.total - j.n) * (now - j.started)) / j.n)}`
                : ''}
            </span>
          </div>
        </div>
      </div>

      <div className="notice" id="notice" hidden={!state.missing.length}>
        <p id="notice-text">{missingText}</p>
        <button
          type="button"
          id="notice-go"
          onClick={() => onNavigate(state.config.ssh.target ? 'workspaces' : 'connection')}
        >
          去填写
        </button>
      </div>

      <div className="figures">
        <div className="figure">
          <span>今天</span>
          <b id="f-today" className="num">
            {totalToday}
          </b>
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
          <b id="f-queue" className="num">
            {state.queued.length}
          </b>
          <small>个任务等待</small>
        </div>
        <div className="figure">
          <span>隧道</span>
          <b id="f-tunnel">{!gone && t.state === 'up' && t.since ? formatUptime(now - t.since) : '—'}</b>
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

      <section className="block" id="active-sec" hidden={state.running.length === 0}>
        <div className="block-head">
          <h3>运行中</h3>
          <span className="sub-line" id="active-sub">
            {state.running.length} / {state.parallel}
          </span>
        </div>
        <div className="panel">
          <ol className="list" id="active">
            {state.running.map((job) => (
              <li key={job.id}>
                <div className="line">
                  <i className="dot running" />
                  <span className="what">{job.what}</span>
                  <span className="when num">{formatClock(job.started)}</span>
                  <span className="took num">{formatTook(now - job.started)}</span>
                </div>
              </li>
            ))}
          </ol>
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
                    {state.elevate.admin
                      ? `正以管理员身份运行，预设任务和 Shell 命令都具有管理员权限。${state.elevate.on ? '' : '下次打开时将不再申请管理员权限。'}`
                      : '当前以普通权限运行。'}
                  </small>
                  <small
                    className="err"
                    id="elevate-error"
                    role="alert"
                    style={{ display: 'block', fontSize: '12.5px' }}
                  >
                    {elevateError}
                  </small>
                </span>
                <input
                  type="checkbox"
                  id="elevate"
                  role="switch"
                  checked={state.elevate.on}
                  onChange={async (e) => {
                    setElevateError('');
                    try {
                      const next = await postAction<DaemonUiState>('/elevate', { on: e.target.checked });
                      onRefresh(next);
                    } catch (err) {
                      setElevateError(err instanceof Error ? err.message : '操作失败');
                    }
                  }}
                />
              </label>
            </div>
          )}
          <div className="charts">
            <SparkChart
              id="c-cpu"
              className="c-cpu"
              label="处理器"
              values={state.machine?.cpu ?? []}
              detail={cpuName}
            />
            <SparkChart
              id="c-mem"
              className="c-mem"
              label="内存"
              values={state.machine?.mem ?? []}
              detail={`已用 ${formatBytesShort(((state.machine?.memTotal ?? 0) * memLast) / 100)}`}
            />
            <SparkChart
              id="c-gpu"
              className="c-gpu"
              label="显卡"
              values={state.machine?.gpu ?? []}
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
            {state.jobs.length ? `共 ${state.jobs.length} 条` : ''}
          </span>
        </div>
        <div className="panel">
          <ol className="list" id="jobs">
            {state.jobs.map((job) => {
              const isOpen = openJob === job.id;
              return (
                <li key={job.id} className={isOpen ? 'open' : undefined}>
                  <button
                    type="button"
                    className="line"
                    aria-expanded={isOpen}
                    onClick={() => setOpenJob(isOpen ? null : job.id)}
                  >
                    <i className={`dot ${job.ok ? 'ok' : 'bad'}`} />
                    <span className="what">{job.what}</span>
                    <span className="when num">{formatClock(job.started)}</span>
                    <span className="took num">{formatTook(job.ms)}</span>
                  </button>
                  {isOpen && (
                    <div className="job-detail">
                      <pre>{job.tail || '无输出'}</pre>
                      {job.paths.length > 0 && (
                        <div className="job-files">
                          {job.paths.map((p, i) => (
                            <button
                              key={p}
                              type="button"
                              className="link"
                              onClick={() => void postAction('/reveal', { path: p, select: true }).catch(() => {})}
                            >
                              打开 {job.files[i] || p}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                  )}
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
