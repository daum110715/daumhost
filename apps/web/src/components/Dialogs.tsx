import { useEffect, useRef, useState } from 'react';
import { act, isReducedMotion, OUT } from '../anim';
import type { PendingManageApproval, PendingShellApproval } from '../types';

export interface ConfirmState {
  title: string;
  from?: string;
  body: string;
  ok?: string;
  cancel?: string;
  resolve: (ok: boolean) => void;
}

function useHold(dialogRef: React.RefObject<HTMLDialogElement>, pendingId: string | null) {
  const [holding, setHolding] = useState(false);
  const shownRef = useRef<string | null>(null);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog || !pendingId) {
      shownRef.current = null;
      setHolding(false);
      return;
    }
    if (shownRef.current === pendingId) return;
    shownRef.current = pendingId;
    if (dialog.open && !isReducedMotion()) {
      dialog.querySelectorAll('header, .body').forEach((part) => {
        (part as HTMLElement).animate(
          [
            { opacity: 0, transform: 'translateY(6px)' },
            { opacity: 1, transform: 'none' }
          ],
          { duration: 380, easing: OUT }
        );
      });
    }
    setHolding(true);
    const t = window.setTimeout(() => setHolding(false), 600);
    return () => window.clearTimeout(t);
  }, [dialogRef, pendingId]);

  return Boolean(pendingId && (holding || shownRef.current !== pendingId));
}

function useDecisionGuard(holding: boolean) {
  const sendingRef = useRef(false);
  const [sending, setSending] = useState(false);
  const decide = async (action: () => Promise<boolean>) => {
    if (holding || sendingRef.current) return false;
    sendingRef.current = true;
    setSending(true);
    try {
      return await action();
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  };
  return { locked: holding || sending, decide };
}

interface ShellReviewDialogProps {
  pending: PendingShellApproval | null;
  behind: number;
  error: string;
  onDecide: (action: 'deny' | 'once' | 'remember') => Promise<boolean>;
}

export function ShellReviewDialog({
  pending,
  behind,
  error,
  onDecide
}: ShellReviewDialogProps) {
  const ref = useRef<HTMLDialogElement>(null);
  const { locked, decide } = useDecisionGuard(useHold(ref, pending?.id ?? null));

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (pending && !d.open) d.showModal();
    else if (!pending && d.open) d.close();
  }, [pending]);

  return (
    <dialog
      ref={ref}
      className="review"
      id="shell-review"
      aria-labelledby="shell-review-title"
      onCancel={(e) => {
        e.preventDefault();
        void decide(() => onDecide('deny'));
      }}
    >
      <header>
        <h3 id="shell-review-title">服务器请求执行命令</h3>
        <span className="from">Shell 任务，等待你的批准</span>
      </header>
      <div className="body">
        <dl>
          <dt>工作区</dt>
          <dd id="shell-review-ws">{pending?.workspace ?? '（无）'}</dd>
          <dt>工作目录</dt>
          <dd id="shell-review-cwd">{pending?.cwd || ''}</dd>
          <dt>执行时限</dt>
          <dd id="shell-review-timeout">{pending ? `${pending.timeout} 秒` : ''}</dd>
        </dl>
        <pre id="shell-review-command">{pending?.command || ''}</pre>
        <p className="note">
          请只批准你信任的完整命令。加入白名单后，同一工作目录中的同一命令将自动执行；命令引用的脚本此后仍可能被修改。请在 5 分钟内处理。
        </p>
        <p className="err" id="shell-review-error" role="alert">
          {error}
        </p>
      </div>
      <footer>
        <span className="more" id="shell-review-more" hidden={!behind}>
          {`另有 ${behind} 个请求，将依次显示`}
        </span>
        <button
          type="button"
          disabled={locked}
          onClick={(e) => void act(e.currentTarget, () => decide(() => onDecide('deny')), false)}
        >
          拒绝
        </button>
        <button
          type="button"
          disabled={locked}
          onClick={(e) => void act(e.currentTarget, () => decide(() => onDecide('once')), false)}
        >
          仅本次允许
        </button>
        <button
          type="button"
          className="primary"
          disabled={locked}
          onClick={(e) => void act(e.currentTarget, () => decide(() => onDecide('remember')), false)}
        >
          允许并加入白名单
        </button>
      </footer>
    </dialog>
  );
}

interface WsReviewDialogProps {
  pending: PendingManageApproval | null;
  behind: number;
  error: string;
  onDecide: (action: 'deny' | 'allow') => Promise<boolean>;
}

const WS_TITLES: Record<string, string> = {
  add: '服务器请求添加工作区',
  set: '服务器请求修改工作区',
  remove: '服务器请求移除工作区',
  browse: '服务器请求查看文件夹'
};

export function WsReviewDialog({ pending, behind, error, onDecide }: WsReviewDialogProps) {
  const ref = useRef<HTMLDialogElement>(null);
  const { locked, decide } = useDecisionGuard(useHold(ref, pending?.id ?? null));

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (pending && !d.open) d.showModal();
    else if (!pending && d.open) d.close();
  }, [pending]);

  const browse = pending?.action === 'browse';
  const lines = pending
    ? browse
      ? pending.path ?? '这台电脑的磁盘列表'
      : (pending.lines ?? []).join('\n')
    : '';
  const presets = pending?.presets ?? [];

  return (
    <dialog
      ref={ref}
      className="review"
      id="ws-review"
      aria-labelledby="ws-review-title"
      onCancel={(e) => {
        e.preventDefault();
        void decide(() => onDecide('deny'));
      }}
    >
      <header>
        <h3 id="ws-review-title">
          {(pending && WS_TITLES[pending.action]) || '服务器的请求'}
        </h3>
        <span className="from" id="ws-review-from">
          {!pending
            ? ''
            : browse
              ? '查看文件夹，等待你的批准'
              : `工作区 ${pending.name ?? ''}，等待你的批准`}
        </span>
      </header>
      <div className="body">
        <pre id="ws-review-lines">{lines}</pre>
        <p className="note" id="ws-review-presets" hidden={!pending || browse || pending.action === 'remove'}>
          {!pending || browse
            ? ''
            : presets.length
              ? `该文件夹的 daumhost.json 提供这些预设任务：${presets.join('、')}。`
              : '该文件夹中没有预设任务。'}
        </p>
        <p className="note" id="ws-review-note">
          {!pending
            ? ''
            : browse
              ? `批准后，服务器可以看到${pending.path ? '该文件夹中各文件和文件夹的名称、大小和修改时间，但看不到文件内容；10 分钟内查看其中的子文件夹无需再次批准' : '这台电脑有哪些磁盘'}。请在 5 分钟内处理。`
              : pending.action === 'remove'
                ? '移除后，服务器无法再在该工作区中运行任务。请在 5 分钟内处理。'
                : '批准后，服务器可以随时运行该工作区的预设任务，这些任务以 daumhost 运行账户的权限执行。请只批准你认可的变更，并在 5 分钟内处理。'}
        </p>
        <p className="err" id="ws-review-error" role="alert">
          {error}
        </p>
      </div>
      <footer>
        <span className="more" id="ws-review-more" hidden={!behind}>
          {`另有 ${behind} 个请求，将依次显示`}
        </span>
        <button
          type="button"
          disabled={locked}
          onClick={(e) => void act(e.currentTarget, () => decide(() => onDecide('deny')), false)}
        >
          拒绝
        </button>
        <button
          type="button"
          className="primary"
          disabled={locked}
          onClick={(e) => void act(e.currentTarget, () => decide(() => onDecide('allow')), false)}
        >
          批准
        </button>
      </footer>
    </dialog>
  );
}

interface ConfirmDialogProps {
  state: ConfirmState | null;
  onClose: (ok: boolean) => void;
}

export function ConfirmDialog({ state, onClose }: ConfirmDialogProps) {
  const ref = useRef<HTMLDialogElement>(null);
  const outsideRef = useRef(false);

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (state && !d.open) d.showModal();
    else if (!state && d.open) d.close();
  }, [state]);

  const isOutside = (e: React.MouseEvent<HTMLDialogElement>) => {
    const d = ref.current;
    if (!d || e.target !== d) return false;
    const r = d.getBoundingClientRect();
    return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
  };

  return (
    <dialog
      ref={ref}
      className="review confirm"
      id="confirm"
      aria-labelledby="confirm-title"
      aria-describedby="confirm-body"
      onCancel={(e) => {
        e.preventDefault();
        onClose(false);
      }}
      onMouseDown={(e) => {
        outsideRef.current = isOutside(e);
      }}
      onClick={(e) => {
        if (!outsideRef.current) return;
        outsideRef.current = false;
        if (isOutside(e)) onClose(false);
      }}
    >
      <header>
        <h3 id="confirm-title">{state?.title ?? ''}</h3>
        <span className="from" id="confirm-from" hidden={!state?.from}>
          {state?.from ?? ''}
        </span>
      </header>
      <div className="body">
        <p className="msg" id="confirm-body">
          {state?.body ?? ''}
        </p>
      </div>
      <footer>
        <button type="button" id="confirm-no" autoFocus onClick={() => onClose(false)}>
          {state?.cancel ?? '取消'}
        </button>
        <button type="button" className="primary" id="confirm-yes" onClick={() => onClose(true)}>
          {state?.ok ?? '确定'}
        </button>
      </footer>
    </dialog>
  );
}
