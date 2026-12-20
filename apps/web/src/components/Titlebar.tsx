import { useEffect, useRef, useState } from 'react';
import { isReducedMotion, OUT } from '../anim';
import { reportActionError } from '../api';
import { getTauriWindow, type ResizeEdge } from '../host';

interface TitlebarProps {
  framed: boolean;
}

const EDGE_MAP: Record<string, ResizeEdge> = {
  top: 'North',
  topleft: 'NorthWest',
  topright: 'NorthEast'
};

export function Titlebar({ framed }: TitlebarProps) {
  const [maximized, setMaximized] = useState(false);
  const maxSvgRef = useRef<SVGSVGElement>(null);
  const prevMaxRef = useRef(false);

  useEffect(() => {
    if (!framed) return;
    const win = getTauriWindow();
    if (!win) return;
    let unlisten: (() => void) | undefined;
    const sync = () => {
      void win.isMaximized().then(setMaximized).catch(() => {});
    };
    sync();
    void win
      .onResized(sync)
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});
    return () => {
      if (unlisten) unlisten();
    };
  }, [framed]);

  useEffect(() => {
    document.documentElement.classList.toggle('framed', framed);
    document.documentElement.classList.toggle('max', framed && maximized);
    if (prevMaxRef.current !== maximized && !isReducedMotion() && maxSvgRef.current) {
      maxSvgRef.current.animate(
        [
          { opacity: 0, scale: '0.6' },
          { opacity: 1, scale: '1' }
        ],
        { duration: 260, easing: OUT }
      );
    }
    prevMaxRef.current = maximized;
  }, [framed, maximized]);

  if (!framed) return null;

  const win = getTauriWindow();
  const windowAction = async (action: 'minimize' | 'toggleMaximize' | 'hide') => {
    try {
      if (!win) throw new Error('桌面窗口接口不可用，请重新打开 daumhost。');
      await win[action]();
    } catch {
      reportActionError(new Error('无法操作桌面窗口，请重新打开 daumhost 后再试。'));
    }
  };

  const onResizeDown = (edge: string) => (e: React.MouseEvent) => {
    if (e.button !== 0 || maximized) return;
    const dir = EDGE_MAP[edge];
    if (dir && win) void win.startResizeDragging(dir).catch(() => {});
  };

  const onDragDown = (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    if (e.detail === 2) {
      if (win) void win.toggleMaximize().catch(() => {});
      return;
    }
    if (win) void win.startDragging().catch(() => {});
  };

  return (
    <>
      <div className="grip" id="grip" hidden={maximized}>
        <i data-edge="top" onMouseDown={onResizeDown('top')} />
        <i data-edge="topleft" onMouseDown={onResizeDown('topleft')} />
        <i data-edge="topright" onMouseDown={onResizeDown('topright')} />
      </div>
      <div className="titlebar" id="titlebar">
        <div className="drag" id="drag" data-tauri-drag-region onMouseDown={onDragDown} />
        <button
          type="button"
          className="tb"
          id="tb-min"
          aria-label="最小化"
          onClick={() => void windowAction('minimize')}
        >
          <svg viewBox="0 0 10 10" aria-hidden="true">
            <path d="M0 5.5h10" />
          </svg>
        </button>
        <button
          type="button"
          className="tb"
          id="tb-max"
          aria-label={maximized ? '向下还原' : '最大化'}
          onClick={() => void windowAction('toggleMaximize')}
        >
          <svg ref={maxSvgRef} viewBox="0 0 10 10" aria-hidden="true">
            <path
              id="tb-max-icon"
              d={maximized ? 'M2.5 2.5V0.5h7v7h-2M0.5 2.5h7v7h-7z' : 'M0.5 0.5h9v9h-9z'}
            />
          </svg>
        </button>
        <button
          type="button"
          className="tb close"
          id="tb-close"
          aria-label="关闭"
          onClick={() => void windowAction('hide')}
        >
          <svg viewBox="0 0 10 10" aria-hidden="true">
            <path d="M0.5 0.5l9 9M9.5 0.5l-9 9" />
          </svg>
        </button>
      </div>
    </>
  );
}
