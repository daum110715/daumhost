import { useEffect, useRef } from 'react';
import { act } from '../anim';
import { postAction } from '../api';
import { formatDay, formatTook } from '../host';
import type { LightboxItem } from '../components/Lightbox';
import type { ShelfGroup } from '../types';

interface GalleryViewProps {
  groups: ShelfGroup[];
  onOpenLightbox: (items: LightboxItem[], index: number, fromRect: DOMRect) => void;
}

const caption = (name: string) => name.split('/').pop() ?? name;
const isVideoFile = (name: string) => /\.(mp4|webm)$/i.test(name);

export function GalleryView({ groups, onOpenLightbox }: GalleryViewProps) {
  const seenRef = useRef<Set<string> | null>(null);
  const arrived = new Set<string>();
  if (seenRef.current) {
    for (const g of groups) {
      if (!seenRef.current.has(g.name)) arrived.add(g.name);
    }
  }
  useEffect(() => {
    seenRef.current = new Set(groups.map((g) => g.name));
  }, [groups]);

  const flatItems: LightboxItem[] = groups.flatMap((g) =>
    g.files
      .filter((f) => Boolean(f.url))
      .map((f) => ({ ...f, cap: caption(f.name), what: g.what }))
  );

  const firstPath = flatItems[0]?.path ?? groups.find((group) => group.files.length)?.files[0]?.path;

  return (
    <section className="page" id="page-gallery">
      <div className="page-head">
        <h2>输出</h2>
        <span className="sub-line" id="g-sub">
          {groups.length ? `${groups.length} 次任务，最新的在前` : ''}
        </span>
        <button
          type="button"
          className="link end"
          id="g-folder"
          hidden={!firstPath}
          onClick={(e) => {
            if (!firstPath) return;
            void act(e.currentTarget, async () => {
              await postAction('/reveal', { path: firstPath, show: true });
            });
          }}
        >
          打开文件夹
        </button>
      </div>

      <div id="groups" style={{ marginTop: '18px' }}>
        {groups.map((g) => (
          <section
            className={`group${arrived.has(g.name) ? ' arrive' : ''}`}
            key={`${g.name}-${g.at}`}
          >
            <div className="group-head">
              <b>{g.what}</b>
              <span>
                {formatDay(g.at)}
                {g.ms ? `，耗时 ${formatTook(g.ms)}` : ''}
              </span>
            </div>
            <div className="tiles">
              {g.files.map((f) => {
                const isVid = Boolean(f.url && isVideoFile(f.name));
                const isImg = Boolean(f.url && !isVid);
                const ext = (f.name.match(/\.([^./]{1,6})$/)?.[1] ?? '文件').toUpperCase();
                return (
                  <button
                    key={f.path}
                    type="button"
                    className={`tile${!f.url ? ' doc' : ''}`}
                    title={f.name}
                    data-path={f.path}
                    onClick={(e) => {
                      if (f.url) {
                        const idx = flatItems.findIndex((it) => it.path === f.path);
                        onOpenLightbox(flatItems, Math.max(0, idx), e.currentTarget.getBoundingClientRect());
                      } else {
                        void act(e.currentTarget, async () => {
                          await postAction('/reveal', { path: f.path, show: false });
                        });
                      }
                    }}
                  >
                    {!f.url ? (
                      <b>{ext}</b>
                    ) : isVid ? (
                      <>
                        <video
                          src={`${f.url}#t=0.1`}
                          muted
                          loop
                          playsInline
                          preload="metadata"
                          onMouseEnter={(e) => void e.currentTarget.play().catch(() => {})}
                          onMouseLeave={(e) => {
                            e.currentTarget.pause();
                            e.currentTarget.currentTime = 0.1;
                          }}
                        />
                        <i className="play">
                          <svg viewBox="0 0 10 12">
                            <path d="M0 0l10 6-10 6z" />
                          </svg>
                        </i>
                      </>
                    ) : isImg ? (
                      <img
                        src={f.url!}
                        alt=""
                        loading="lazy"
                        decoding="async"
                        onLoad={(e) => e.currentTarget.classList.add('in')}
                      />
                    ) : null}
                    <span className="cap">{caption(f.name)}</span>
                  </button>
                );
              })}
            </div>
          </section>
        ))}
      </div>

      <p className="empty panel" id="g-empty" style={{ marginTop: '18px' }} hidden={groups.length > 0}>
        任务生成并保留在本机的文件会列在这里，最多保留最近 30 次任务。图片和视频可以直接预览。
      </p>
    </section>
  );
}
