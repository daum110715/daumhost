import { formatBytes } from '../api';
import { formatTook } from '../host';
import type { UpdateProgress } from '../types';

const steps: Record<UpdateProgress['phase'], string> = {
  manifest: '第 1/4 步：获取并校验更新清单',
  download: '第 2/4 步：下载更新文件',
  apply: '第 3/4 步：备份并安装',
  verify: '第 4/4 步：检查安装结果',
  rollback: '安装未通过，正在恢复旧版本'
};

export function UpdateProgressPanel({ progress, elapsed, stopped }: {
  progress: UpdateProgress;
  elapsed: number | null;
  stopped: boolean;
}) {
  const downloading = progress.phase === 'download';
  const hasSize = downloading && progress.bytes_total > 0;
  const percent = hasSize
    ? Math.min(100, Math.floor(100 * progress.bytes_done / progress.bytes_total))
    : null;
  return (
    <div className="update-progress">
      <small id="update-step">
        {stopped ? '已中断 • 上次进度' : steps[progress.phase]}
        {!stopped && progress.attempt != null ? ` · 正在重连（第 ${progress.attempt} 次尝试）` : ''}
      </small>
      {percent != null && (
        <>
          <progress aria-label="更新下载进度" max={100} value={percent} />
          <small>
            {`${percent}% · ${formatBytes(progress.bytes_done)} / ${formatBytes(progress.bytes_total)} · 已校验 ${progress.files_done}/${progress.files_total} 个文件`}
          </small>
        </>
      )}
      {((downloading && progress.file) || (!stopped && elapsed != null)) && (
        <small>
          {downloading && progress.file ? `${stopped ? '中断文件' : '当前'}：${progress.file}` : ''}
          {downloading && progress.file && !stopped && elapsed != null ? ' · ' : ''}
          {!stopped && elapsed != null ? `已用时 ${formatTook(elapsed)}` : ''}
        </small>
      )}
      {stopped && downloading && <small>已保留下载内容；下载源支持时，重试会接着下载。</small>}
    </div>
  );
}
