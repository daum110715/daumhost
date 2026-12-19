import { useEffect } from 'react';
import { postAction } from '../api';
import type { ShelfFile } from '../types';

interface LightboxProps {
  items: ShelfFile[];
  index: number;
  onChangeIndex: (i: number) => void;
  onClose: () => void;
}

const IMAGE_RE = /\.(png|jpe?g|gif|webp|avif|svg|bmp)$/i;
const VIDEO_RE = /\.(mp4|webm|mov|m4v|ogv)$/i;

export function Lightbox({ items, index, onChangeIndex, onClose }: LightboxProps) {
  const open = items.length > 0 && index >= 0 && index < items.length;
  const item = open ? items[index] : null;

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
      if (e.key === 'ArrowLeft' && index > 0) onChangeIndex(index - 1);
      if (e.key === 'ArrowRight' && index < items.length - 1) onChangeIndex(index + 1);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, index, items.length, onChangeIndex, onClose]);

  if (!open || !item) return null;

  const isVideo = VIDEO_RE.test(item.name);
  const isImage = IMAGE_RE.test(item.name);

  return (
    <div
      className="lightbox"
      id="lightbox"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="lb-stage" id="lb-stage">
        {isVideo && item.url ? (
          <video src={item.url} controls autoPlay />
        ) : isImage && item.url ? (
          <img src={item.url} alt={item.name} />
        ) : (
          <div style={{ color: '#fff', padding: '24px' }}>{item.name}</div>
        )}
      </div>
      <div className="lb-bar">
        <span id="lb-cap">{item.name}</span>
        <span className="n num" id="lb-n">
          {index + 1} / {items.length}
        </span>
        <button
          type="button"
          id="lb-open"
          onClick={() => void postAction('/reveal', { path: item.path, select: false }).catch(() => {})}
        >
          用默认程序打开
        </button>
        <button
          type="button"
          id="lb-show"
          onClick={() => void postAction('/reveal', { path: item.path, select: true }).catch(() => {})}
        >
          在文件夹中显示
        </button>
      </div>
      <button
        type="button"
        className="lb-nav prev"
        id="lb-prev"
        aria-label="上一个"
        disabled={index <= 0}
        onClick={() => onChangeIndex(Math.max(0, index - 1))}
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
        disabled={index >= items.length - 1}
        onClick={() => onChangeIndex(Math.min(items.length - 1, index + 1))}
      >
        <svg viewBox="0 0 16 16">
          <path d="m6 3 5 5-5 5" />
        </svg>
      </button>
      <button type="button" className="lb-close" id="lb-close" aria-label="关闭" onClick={onClose}>
        <svg viewBox="0 0 16 16">
          <path d="m3.5 3.5 9 9m0-9-9 9" />
        </svg>
      </button>
    </div>
  );
}
