interface SparkChartProps {
  id: string;
  className: string;
  label: string;
  values: number[];
  detail: string;
  hidden?: boolean;
}

const W = 240;
const H = 56;
const MAX_POINTS = 60;

export function SparkChart({ id, className, label, values, detail, hidden }: SparkChartProps) {
  if (hidden) return null;

  const latest = values.length > 0 ? Math.round(values[values.length - 1]) : null;
  const pts = values.slice(-MAX_POINTS);

  let linePath = '';
  let areaPath = '';
  if (pts.length > 1) {
    const step = W / (MAX_POINTS - 1);
    const offset = (MAX_POINTS - pts.length) * step;
    const coords = pts.map((v, i) => {
      const clamped = Math.max(0, Math.min(100, v));
      const x = offset + i * step;
      const y = H - 3 - (clamped / 100) * (H - 6);
      return [x, y] as const;
    });
    linePath = coords
      .map(([x, y], i) => `${i === 0 ? 'M' : 'L'}${x.toFixed(1)} ${y.toFixed(1)}`)
      .join(' ');
    const first = coords[0];
    const last = coords[coords.length - 1];
    areaPath = `${linePath} L${last[0].toFixed(1)} ${H} L${first[0].toFixed(1)} ${H} Z`;
  }

  return (
    <div className={`chart ${className}`} id={id}>
      <span>{label}</span>
      <b>{latest != null ? `${latest}%` : '—'}</b>
      <small>{detail}</small>
      <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" aria-hidden="true">
        {areaPath && <path className="area" d={areaPath} />}
        {linePath && <path className="line" d={linePath} />}
      </svg>
    </div>
  );
}
