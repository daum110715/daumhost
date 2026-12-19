import { useEffect, useRef } from 'react';
import { isReducedMotion, useCountUp } from '../anim';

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
const STEP = W / 59;

function curve(values: number[]): { line: string; area: string } {
  const n = values.length;
  const pts = values.map((v, i) => [
    W - (n - 1 - i) * STEP,
    H - 3 - (Math.max(0, Math.min(100, v)) / 100) * (H - 10)
  ]);
  let d = `M${pts[0][0].toFixed(1)},${pts[0][1].toFixed(1)}`;
  for (let i = 0; i < n - 1; i++) {
    const p0 = pts[i - 1] ?? pts[i];
    const p1 = pts[i];
    const p2 = pts[i + 1];
    const p3 = pts[i + 2] ?? pts[i + 1];
    const c1 = [p1[0] + (p2[0] - p0[0]) / 6, p1[1] + (p2[1] - p0[1]) / 6];
    const c2 = [p2[0] - (p3[0] - p1[0]) / 6, p2[1] - (p3[1] - p1[1]) / 6];
    d += ` C${c1[0].toFixed(1)},${c1[1].toFixed(1)} ${c2[0].toFixed(1)},${c2[1].toFixed(1)} ${p2[0].toFixed(1)},${p2[1].toFixed(1)}`;
  }
  return {
    line: d,
    area: `${d} L${pts[n - 1][0].toFixed(1)},${H} L${pts[0][0].toFixed(1)},${H} Z`
  };
}

export function SparkChart({ id, className, label, values, detail, hidden }: SparkChartProps) {
  const gRef = useRef<SVGGElement>(null);
  const lastSampleRef = useRef<string>('');
  const latest = values.length > 0 ? values[values.length - 1] : null;
  const countText = useCountUp(latest ?? 0, (v) => `${Math.round(v)}%`);

  const hasCurve = values.length >= 2;
  const paths = hasCurve ? curve(values.slice(-60)) : { line: '', area: '' };
  const sig = `${values.length}:${values.length ? values[values.length - 1] : ''}`;

  useEffect(() => {
    const g = gRef.current;
    if (!g || !hasCurve || isReducedMotion()) return;
    if (lastSampleRef.current === sig) return;
    lastSampleRef.current = sig;
    g.style.transition = 'none';
    g.style.transform = `translateX(${STEP}px)`;
    g.getBoundingClientRect();
    g.style.transition = 'transform 2s linear';
    g.style.transform = 'translateX(0)';
  }, [sig, hasCurve]);

  if (hidden) return null;

  const gradId = `g-${id}`;

  return (
    <div className={`chart ${className}`} id={id}>
      <span>{label}</span>
      <b>{latest != null ? countText : '—'}</b>
      <small>{detail}</small>
      <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" aria-hidden="true">
        <defs>
          <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" stopOpacity="0.22" />
            <stop offset="1" stopOpacity="0" />
          </linearGradient>
        </defs>
        <g ref={gRef}>
          {paths.area && <path fill={`url(#${gradId})`} d={paths.area} />}
          {paths.line && <path className="line" d={paths.line} />}
        </g>
      </svg>
    </div>
  );
}
