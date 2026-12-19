import { useEffect, useRef } from 'react';
import type { PendingManageApproval, PendingShellApproval } from '../types';

export interface ConfirmState {
  title: string;
  from?: string;
  body: string;
  ok?: string;
  cancel?: string;
  resolve: (ok: boolean) => void;
}

interface ShellReviewDialogProps {
  pending: PendingShellApproval | null;
  behind: number;
  error: string;
  onDecide: (action: 'deny' | 'once' | 'remember') => void;
}

export function ShellReviewDialog({
  pending,
  behind,
  error,
  onDecide
}: ShellReviewDialogProps) {
  const ref = useRef<HTMLDialogElement>(null);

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
        onDecide('deny');
      }}
    >
      <header>
        <h3 id="shell-review-title">服务器请求执行命令</h3>
        <span className="from">Shell 任务，等待你的批准</span>
      </header>
      <div className="body">
        <dl>
          <dt>工作区</dt>
          <dd id="shell-review-ws">{pending?.workspace || '—'}</dd>
          <dt>工作目录</dt>
          <dd id="shell-review-cwd">{pending?.cwd || '—'}</dd>
          <dt>原因</dt>
          <dd id="shell-review-timeout">{pending?.reason || '等待本地确认'}</dd>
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
        <span className="more" id="shell-review-more" hidden={behind <= 0}>
          后面还有 {behind} 条请求
        </span>
        <button type="button" onClick={() => onDecide('deny')}>
          拒绝
        </button>
        <button type="button" onClick={() => onDecide('once')}>
          仅本次允许
        </button>
        <button type="button" className="primary" onClick={() => onDecide('remember')}>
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
  onDecide: (action: 'deny' | 'allow') => void;
}

export function WsReviewDialog({ pending, behind, error, onDecide }: WsReviewDialogProps) {
  const ref = useRef<HTMLDialogElement>(null);

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (pending && !d.open) d.showModal();
    else if (!pending && d.open) d.close();
  }, [pending]);

  const lines = pending
    ? [`操作：${pending.action}`, pending.name ? `名称：${pending.name}` : '', pending.path ? `路径：${pending.path}` : '']
        .filter(Boolean)
        .join('\n')
    : '';

  return (
    <dialog
      ref={ref}
      className="review"
      id="ws-review"
      aria-labelledby="ws-review-title"
      onCancel={(e) => {
        e.preventDefault();
        onDecide('deny');
      }}
    >
      <header>
        <h3 id="ws-review-title">服务器的请求</h3>
        <span className="from" id="ws-review-from">
          工作区管理，等待你的批准
        </span>
      </header>
      <div className="body">
        <pre id="ws-review-lines">{lines}</pre>
        <p className="note" id="ws-review-note">
          批准后，服务器可以对登记的工作区执行对应操作。请在 5 分钟内处理。
        </p>
        <p className="err" id="ws-review-error" role="alert">
          {error}
        </p>
      </div>
      <footer>
        <span className="more" id="ws-review-more" hidden={behind <= 0}>
          后面还有 {behind} 条请求
        </span>
        <button type="button" onClick={() => onDecide('deny')}>
          拒绝
        </button>
        <button type="button" className="primary" onClick={() => onDecide('allow')}>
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
