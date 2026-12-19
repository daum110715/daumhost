import { useEffect, useRef, useState } from 'react';
import { isReducedMotion, OUT, ticked } from '../anim';
import { postAction } from '../api';
import type { ShelfFile } from '../types';

export interface LightboxItem extends ShelfFile {
  cap: string;
  what: string;
}

interface LightboxProps {
  items: LightboxItem[];
  index: number;
  fromRect: DOMRect | null;
  onChangeIndex: (i: number) => void;
  onClose: () => void;
}

const VIDEO_RE = /\.(mp4|webm)$/i;

function fly(node: HTMLElement, from: DOMRect | null, back = false): boolean {
  const to = node.getBoundingClientRect();
  if (isReducedMotion() || !to.width || !from?.width) return false;
  const k = Math.max(from.width / to.width, from.height / to.height);
  const dx = from.left + from.width / 2 - (to.left + to.width / 2);
  const dy = from.top + from.height / 2 - (to.top + to.height / 2);
  const ix = Math.max(0, (to.width - from.width / k) / 2);
  const iy = Math.max(0, (to.height - from.height / k) / 2);
  const there = {
    transform: `translate(${dx}px, ${dy}px) scale(${k})`,
    clipPath: `inset(${iy}px ${ix}px round ${10 / k}px)`,
    opacity: 1
  };
  const here = { transform: 'none', clipPath: 'inset(0px 0px round 8px)', opacity: 1 };
  node.animate(back ? [here, there] : [there, here], {
    duration: back ? 420 : 600,
    easing: OUT,
    fill: back ? 'forwards' : 'none'
  });
  return true;
}

export function Lightbox({ items, index, fromRect, onChangeIndex, onClose }: LightboxProps) {
  const open = items.length > 0 && index >= 0 && index < items.length;
  const item = open ? items[index] : null;
  const [visible, setVisible] = useState(false);
  const [closing, setClosing] = useState(false);
  const mediaRef = useRef<HTMLImageElement | HTMLVideoElement | null>(null);
  const prevIdxRef = useRef<number>(-1);
  const fromUsedRef = useRef<boolean>(false);

  useEffect(() => {
    if (open) {
      setClosing(false);
      requestAnimationFrame(() => setVisible(true));
      fromUsedRef.current = false;
    } else {
      setVisible(false);
      prevIdxRef.current = -1;
    }
  }, [open]);

  const handleClose = () => {
    if (closing) return;
    setClosing(true);
    setVisible(false);
    const media = mediaRef.current;
    if (media && item) {
      const tile = document.querySelector<HTMLElement>(`.tile[data-path="${CSS.escape(item.path)}"]`);
      const r = tile?.getBoundingClientRect() ?? null;
      const seen = r && r.bottom > 0 && r.top < window.innerHeight;
      if (!(seen && fly(media, r, true)) && !isReducedMotion()) {
        media.animate(
          [{ opacity: 1 }, { opacity: 0, transform: 'scale(0.97)' }],
          { duration: 260, easing: OUT, fill: 'forwards' }
        );
      }
    }
    window.setTimeout(() => {
      setClosing(false);
      onClose();
    }, 420);
  };

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') handleClose();
      else if (e.key === 'ArrowLeft') onChangeIndex((index - 1 + items.length) % items.length);
      else if (e.key === 'ArrowRight') onChangeIndex((index + 1) % items.length);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, index, items.length]);

  if (!open || !item) return null;

  const isVideo = VIDEO_RE.test(item.name);

  const onMediaReady = (node: HTMLImageElement | HTMLVideoElement) => {
    mediaRef.current = node;
    const side = prevIdxRef.current < 0 ? 0 : Math.sign(index - prevIdxRef.current);
    prevIdxRef.current = index;
    requestAnimationFrame(() => {
      if (fromRect && !fromUsedRef.current) {
        fromUsedRef.current = true;
        node.style.transition = 'none';
        node.classList.add('in');
        fly(node, fromRect);
      } else {
        node.classList.add('in');
        if (side && !isReducedMotion()) {
          node.animate(
            [
              { opacity: 0, translate: `${side * 56}px 0` },
              { opacity: 1, translate: '0 0' }
            ],
            { duration: 460, easing: OUT }
          );
        }
      }
    });
  };

  return (
    <div
      className={`lightbox${visible ? ' on' : ''}`}
      id="lightbox"
      onClick={(e) => {
        if (e.target === e.currentTarget || (e.target as HTMLElement).id === 'lb-stage') handleClose();
      }}
    >
      <div className="lb-stage" id="lb-stage">
        {isVideo && item.url ? (
          <video
            key={item.path}
            src={item.url}
            controls
            autoPlay
            loop
            onLoadedData={(e) => onMediaReady(e.currentTarget)}
          />
        ) : item.url ? (
          <img
            key={item.path}
            src={item.url}
            alt=""
            onLoad={(e) => onMediaReady(e.currentTarget)}
          />
        ) : null}
      </div>
      <div className="lb-bar">
        <span id="lb-cap">
          {item.what}：{item.cap}
        </span>
        <span className="n num" id="lb-n">
          {index + 1} / {items.length}
        </span>
        <button
          type="button"
          id="lb-open"
          onClick={(e) => {
            ticked(e.currentTarget);
            void postAction('/reveal', { path: item.path, show: false }).catch(() => {});
          }}
        >
          用默认程序打开
        </button>
        <button
          type="button"
          id="lb-show"
          onClick={(e) => {
            ticked(e.currentTarget);
            void postAction('/reveal', { path: item.path, show: true }).catch(() => {});
          }}
        >
          在文件夹中显示
        </button>
      </div>
      <button
        type="button"
        className="lb-nav prev"
        id="lb-prev"
        aria-label="上一个"
        onClick={() => onChangeIndex((index - 1 + items.length) % items.length)}
      >
        <svg viewBox="0 0 16 16">
          <path d="M10 3 5 8l5 5" />
        </svg>
      </button>
      <button
        type="button"
        className="lb-nav next"
        id="lb-next"
        aria-label="下一个"
        onClick={() => onChangeIndex((index + 1) % items.length)}
      >
        <svg viewBox="0 0 16 16">
          <path d="m6 3 5 5-5 5" />
        </svg>
      </button>
      <button type="button" className="lb-close" id="lb-close" aria-label="关闭" onClick={handleClose}>
        <svg viewBox="0 0 16 16">
          <path d="m3.5 3.5 9 9m0-9-9 9" />
        </svg>
      </button>
    </div>
  );
}
