import { postAction } from '../api';
import { formatClock, formatTook } from '../host';
import type { ShelfFile, ShelfGroup } from '../types';

interface GalleryViewProps {
  groups: ShelfGroup[];
  onOpenLightbox: (items: ShelfFile[], index: number) => void;
}

const IMAGE_RE = /\.(png|jpe?g|gif|webp|avif|svg|bmp)$/i;
const VIDEO_RE = /\.(mp4|webm|mov|m4v|ogv)$/i;

export function GalleryView({ groups, onOpenLightbox }: GalleryViewProps) {
  const totalFiles = groups.reduce((acc, g) => acc + g.files.length, 0);

  return (
    <section className="page" id="page-gallery">
      <div className="page-head">
        <h2>输出</h2>
        <span className="sub-line" id="g-sub">
          {totalFiles > 0 ? `${groups.length} 组，共 ${totalFiles} 个文件` : ''}
        </span>
      </div>

      <div id="groups" style={{ marginTop: '18px' }}>
        {groups.map((g) => (
          <section className="group" key={`${g.name}-${g.at}`}>
            <div className="group-head">
              <b>{g.what || g.name}</b>
              <span className="sub-line">
                {formatClock(g.at)}
                {g.ms ? ` · ${formatTook(g.ms)}` : ''}
              </span>
            </div>
            <div className="tiles">
              {g.files.map((f, idx) => {
                const isImg = IMAGE_RE.test(f.name);
                const isVid = VIDEO_RE.test(f.name);
                return (
                  <button
                    key={f.path}
                    type="button"
                    className="tile"
                    onClick={() => {
                      if ((isImg || isVid) && f.url) {
                        onOpenLightbox(g.files, idx);
                      } else {
                        void postAction('/reveal', { path: f.path, select: true }).catch(() => {});
                      }
                    }}
                  >
                    {isImg && f.url ? (
                      <img src={f.url} alt={f.name} loading="lazy" />
                    ) : isVid && f.url ? (
                      <video src={f.url} muted preload="metadata" />
                    ) : (
                      <span className="file-ext">{f.name.split('.').pop()?.toUpperCase() || 'FILE'}</span>
                    )}
                    <span className="cap">{f.name}</span>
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
