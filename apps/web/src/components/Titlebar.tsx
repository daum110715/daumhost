import { useEffect, useRef, useState } from 'react';
import { isReducedMotion, OUT } from '../anim';
import { getTauriWindow, runWindowAction, type ResizeEdge } from '../host';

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
    let disposed = false;
    const sync = () => {
      void win.isMaximized().then((value) => {
        if (!disposed) setMaximized(value);
      }).catch(() => {});
    };
    sync();
    void win
      .onResized(sync)
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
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

  const onResizeDown = (edge: string) => (e: React.MouseEvent) => {
    if (e.button !== 0 || maximized) return;
    const dir = EDGE_MAP[edge];
    if (dir) void runWindowAction((win) => win.startResizeDragging(dir), '调整窗口大小');
  };

  const onDragDown = (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    if (e.detail === 2) void runWindowAction((win) => win.toggleMaximize(), '切换窗口大小');
    else void runWindowAction((win) => win.startDragging(), '拖动窗口');
  };

  return (
    <>
      <div className="grip" id="grip" hidden={maximized}>
        <i data-edge="top" onMouseDown={onResizeDown('top')} />
        <i data-edge="topleft" onMouseDown={onResizeDown('topleft')} />
        <i data-edge="topright" onMouseDown={onResizeDown('topright')} />
      </div>
      <div className="titlebar" id="titlebar">
        <div className="drag" id="drag" onMouseDown={onDragDown} />
        <button
          type="button"
          className="tb"
          id="tb-min"
          aria-label="最小化"
          onClick={() => void runWindowAction((win) => win.minimize(), '最小化窗口')}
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
          onClick={() => void runWindowAction((win) => win.toggleMaximize(), '切换窗口大小')}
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
          onClick={() => void runWindowAction((win) => win.hide(), '关闭窗口')}
        >
          <svg viewBox="0 0 10 10" aria-hidden="true">
            <path d="M0.5 0.5l9 9M9.5 0.5l-9 9" />
          </svg>
        </button>
      </div>
    </>
  );
}
