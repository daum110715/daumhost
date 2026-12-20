import { useEffect, useRef } from 'react';
import { act, isReducedMotion, OUT } from '../anim';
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
  const boxRef = useRef<HTMLDivElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const atRef = useRef<number>(-1);
  const openSeqRef = useRef(0);

  useEffect(() => {
    const box = boxRef.current;
    const stage = stageRef.current;
    if (!box || !stage) return;

    if (!open || !item || !item.url) {
      atRef.current = -1;
      return;
    }

    const side = box.hidden ? 0 : Math.sign(index - atRef.current);
    atRef.current = index;
    const media = document.createElement(VIDEO_RE.test(item.name) ? 'video' : 'img');
    media.src = item.url;
    if (media instanceof HTMLVideoElement) {
      media.controls = true;
      media.autoplay = true;
      media.loop = true;
    }
    const useFrom = box.hidden ? fromRect : null;
    media.addEventListener(
      media instanceof HTMLVideoElement ? 'loadeddata' : 'load',
      () => {
        requestAnimationFrame(() => {
          if (useFrom) media.style.transition = 'none';
          media.classList.add('in');
          if (useFrom) fly(media, useFrom);
          else if (side && !isReducedMotion()) {
            media.animate(
              [
                { opacity: 0, translate: `${side * 56}px 0` },
                { opacity: 1, translate: '0 0' }
              ],
              { duration: 460, easing: OUT }
            );
          }
        });
      },
      { once: true }
    );

    const shown = stage.lastElementChild as HTMLElement | null;
    if (shown && side && !isReducedMotion()) {
      const anim = shown.animate(
        [
          { opacity: 1, translate: '0 0' },
          { opacity: 0, translate: `${-side * 56}px 0` }
        ],
        { duration: 320, easing: OUT, fill: 'forwards' }
      );
      anim.onfinish = () => shown.remove();
      stage.appendChild(media);
    } else {
      stage.replaceChildren(media);
    }

    if (box.hidden) {
      openSeqRef.current++;
      box.hidden = false;
      requestAnimationFrame(() => box.classList.add('on'));
    }
  }, [open, index, item?.path]);

  const handleClose = () => {
    const box = boxRef.current;
    const stage = stageRef.current;
    if (!box || !stage) return;
    const seq = openSeqRef.current;
    box.classList.remove('on');
    box.querySelector('video')?.pause();
    const media = stage.lastElementChild as HTMLElement | null;
    const curItem = items[atRef.current];
    const tile = curItem
      ? document.querySelector<HTMLElement>(`.tile[data-path="${CSS.escape(curItem.path)}"]`)
      : null;
    const r = tile?.getBoundingClientRect() ?? null;
    const seen = Boolean(r && r.bottom > 0 && r.top < window.innerHeight);
    if (media && !(seen && fly(media, r, true)) && !isReducedMotion()) {
      media.animate(
        [{ opacity: 1 }, { opacity: 0, transform: 'scale(0.97)' }],
        { duration: 260, easing: OUT, fill: 'forwards' }
      );
    }
    window.setTimeout(() => {
      if (openSeqRef.current === seq && !box.classList.contains('on')) {
        box.hidden = true;
        stage.replaceChildren();
        onClose();
      }
    }, 420);
  };

  useEffect(() => {
    const onVis = () => {
      if (document.hidden) boxRef.current?.querySelector('video')?.pause();
    };
    document.addEventListener('visibilitychange', onVis);
    return () => document.removeEventListener('visibilitychange', onVis);
  }, []);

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

  return (
    <div
      className="lightbox"
      id="lightbox"
      ref={boxRef}
      hidden
      onClick={(e) => {
        if (e.target === e.currentTarget || (e.target as HTMLElement).id === 'lb-stage') handleClose();
      }}
    >
      <div className="lb-stage" id="lb-stage" ref={stageRef} />
      <div className="lb-bar">
        <span id="lb-cap">{item ? `${item.what}：${item.cap}` : ''}</span>
        <span className="n num" id="lb-n">
          {open ? `${index + 1} / ${items.length}` : ''}
        </span>
        <button
          type="button"
          id="lb-open"
          onClick={(e) => {
            if (!item) return;
            void act(e.currentTarget, async () => {
              await postAction('/reveal', { path: item.path, show: false });
            });
          }}
        >
          用默认程序打开
        </button>
        <button
          type="button"
          id="lb-show"
          onClick={(e) => {
            if (!item) return;
            void act(e.currentTarget, async () => {
              await postAction('/reveal', { path: item.path, show: true });
            });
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
        onClick={() => open && onChangeIndex((index - 1 + items.length) % items.length)}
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
        onClick={() => open && onChangeIndex((index + 1) % items.length)}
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
