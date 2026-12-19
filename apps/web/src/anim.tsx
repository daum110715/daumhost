import { useEffect, useLayoutEffect, useRef, useState } from 'react';

export const OUT = 'cubic-bezier(0.22, 1, 0.36, 1)';
export const SPRING = 'cubic-bezier(0.34, 1.45, 0.64, 1)';

export function isReducedMotion(): boolean {
  return typeof window !== 'undefined' && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

const GIVE: Array<[string, number]> = [
  ['.tb', 1],
  ['.job, .wsc-head', 0.985],
  ['.nav button', 0.97],
  ['.seg button, .chips button', 0.9],
  ['.lb-nav, .lb-close', 0.88],
  ['.tile', 0.96],
  ['*', 0.95]
];

export function installPressSpring(): () => void {
  let pressed: { b: HTMLElement; a: Animation } | null = null;
  const onDown = (e: PointerEvent) => {
    if (e.button !== 0 || isReducedMotion()) return;
    const target = e.target as HTMLElement | null;
    const b = target?.closest?.('button, [role="button"]') as (HTMLElement & { disabled?: boolean }) | null;
    if (!b || b.disabled) return;
    const match = GIVE.find(([sel]) => b.matches(sel));
    const give = match ? match[1] : 1;
    if (give === 1) return;
    pressed = {
      b,
      a: b.animate([{ scale: String(give) }], { duration: 90, easing: 'ease-out', fill: 'forwards' })
    };
  };
  const letGo = () => {
    if (!pressed) return;
    const { b, a } = pressed;
    pressed = null;
    const now = getComputedStyle(b).scale;
    a.cancel();
    b.animate([{ scale: now }, { scale: '1' }], { duration: 560, easing: SPRING });
  };
  window.addEventListener('pointerdown', onDown);
  window.addEventListener('pointerup', letGo);
  window.addEventListener('pointercancel', letGo);
  window.addEventListener('blur', letGo);
  return () => {
    window.removeEventListener('pointerdown', onDown);
    window.removeEventListener('pointerup', letGo);
    window.removeEventListener('pointercancel', letGo);
    window.removeEventListener('blur', letGo);
  };
}

export function ticked(button: HTMLElement | null): void {
  if (!button || isReducedMotion()) return;
  button.classList.remove('ticked');
  void button.offsetWidth;
  button.classList.add('ticked');
  window.setTimeout(() => button.classList.remove('ticked'), 1100);
}

export function shook(node: HTMLElement | null): void {
  if (!node || isReducedMotion()) return;
  node.animate(
    [
      { translate: '0' },
      { translate: '-6px' },
      { translate: '5px' },
      { translate: '-3px' },
      { translate: '2px' },
      { translate: '0' }
    ],
    { duration: 440, easing: 'ease-out' }
  );
}

export function drawRailIcon(svg: SVGSVGElement | null): void {
  if (!svg || isReducedMotion()) return;
  Array.from(svg.children).forEach((part, i) => {
    const el = part as SVGElement;
    if (el.matches('.dot')) {
      el.animate([{ opacity: 0 }, { opacity: 1 }], {
        duration: 700,
        delay: i * 80,
        easing: OUT,
        fill: 'backwards'
      });
    } else {
      el.setAttribute('pathLength', '1');
      el.animate(
        [
          { strokeDasharray: '1 1', strokeDashoffset: '1' },
          { strokeDasharray: '1 1', strokeDashoffset: '0' }
        ],
        { duration: 700, delay: i * 80, easing: OUT, fill: 'backwards' }
      );
    }
  });
}

export function useCountUp(to: number, fmt: (v: number) => string = (v) => String(Math.round(v))): string {
  const [text, setText] = useState(() => fmt(to));
  const curRef = useRef<number>(to);

  useEffect(() => {
    const from = curRef.current;
    if (from === to || isReducedMotion()) {
      curRef.current = to;
      setText(fmt(to));
      return;
    }
    const t0 = performance.now();
    let raf = 0;
    const step = (now: number) => {
      const p = Math.min(1, (now - t0) / 700);
      const val = from + (to - from) * (1 - (1 - p) ** 3);
      curRef.current = val;
      setText(fmt(val));
      if (p < 1) raf = requestAnimationFrame(step);
    };
    raf = requestAnimationFrame(step);
    return () => cancelAnimationFrame(raf);
  }, [to, fmt]);

  return text;
}

export function useSwapAnim<T extends HTMLElement>(value: string) {
  const ref = useRef<T>(null);
  const prevRef = useRef<string>(value);
  useEffect(() => {
    const el = ref.current;
    const was = prevRef.current;
    prevRef.current = value;
    if (!el || was === value || !was || was === '…' || isReducedMotion()) return;
    el.animate(
      [
        { opacity: 0, transform: 'translateY(0.2em)' },
        { opacity: 1, transform: 'none' }
      ],
      { duration: 420, easing: OUT }
    );
  }, [value]);
  return ref;
}

export function useCollapse(node: HTMLElement | null): Promise<void> {
  if (!node || isReducedMotion()) return Promise.resolve();
  const cs = getComputedStyle(node);
  const anim = node.animate(
    [
      {
        height: `${node.offsetHeight}px`,
        opacity: 1,
        paddingTop: cs.paddingTop,
        paddingBottom: cs.paddingBottom,
        marginTop: cs.marginTop,
        marginBottom: cs.marginBottom,
        overflow: 'hidden'
      },
      {
        height: '0px',
        opacity: 0,
        paddingTop: '0px',
        paddingBottom: '0px',
        marginTop: '0px',
        marginBottom: '0px',
        overflow: 'hidden'
      }
    ],
    { duration: 340, easing: OUT, fill: 'forwards' }
  );
  return anim.finished.then(() => undefined).catch(() => undefined);
}

interface SegmentedStripProps {
  id?: string;
  className?: string;
  fill: number | null;
  segs?: number;
}

export function SegmentedStrip({ id, className = 'strip', fill, segs = 48 }: SegmentedStripProps) {
  const clamped = fill != null ? Math.max(0, Math.min(1, fill)) : null;
  const lit = clamped != null ? Math.floor(clamped * segs) : -1;
  return (
    <div
      id={id}
      className={`${className}${clamped == null ? ' indet' : ''}`}
      style={{ '--segs': segs } as React.CSSProperties}
      hidden={fill == null}
    >
      {Array.from({ length: segs }, (_, i) => (
        <i key={i} className={clamped != null && i < lit ? 'on' : undefined} />
      ))}
    </div>
  );
}

interface SegOption<T extends string> {
  value: T;
  label: string;
  dataAttr?: Record<string, string>;
}

interface SegControlProps<T extends string> {
  id?: string;
  value: T;
  options: Array<SegOption<T>>;
  onChange: (value: T, event: React.MouseEvent<HTMLButtonElement>) => void;
}

export function SegControl<T extends string>({ id, value, options, onChange }: SegControlProps<T>) {
  const groupRef = useRef<HTMLSpanElement>(null);
  const [knobStyle, setKnobStyle] = useState<React.CSSProperties>({});
  const firstRef = useRef(true);

  const syncKnob = () => {
    const group = groupRef.current;
    if (!group) return;
    const on = group.querySelector<HTMLButtonElement>('[aria-pressed="true"]');
    if (!on || !on.offsetWidth) return;
    if (firstRef.current) {
      firstRef.current = false;
      setKnobStyle({
        width: `${on.offsetWidth}px`,
        transform: `translateX(${on.offsetLeft}px)`,
        transition: 'none'
      });
      requestAnimationFrame(() => {
        setKnobStyle((s) => ({ ...s, transition: '' }));
      });
    } else {
      setKnobStyle({
        width: `${on.offsetWidth}px`,
        transform: `translateX(${on.offsetLeft}px)`
      });
    }
  };

  useLayoutEffect(syncKnob, [value, options.length]);
  useEffect(() => {
    window.addEventListener('resize', syncKnob);
    return () => window.removeEventListener('resize', syncKnob);
  }, [value]);

  return (
    <span className="seg" id={id} ref={groupRef}>
      <i className="knob" aria-hidden="true" style={knobStyle} />
      {options.map((opt) => (
        <button
          key={opt.value}
          type="button"
          aria-pressed={value === opt.value}
          onClick={(e) => onChange(opt.value, e)}
          {...opt.dataAttr}
        >
          {opt.label}
        </button>
      ))}
    </span>
  );
}

export function formatDay(ts?: number | null): string {
  if (!ts) return '';
  const d = new Date(ts);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getMonth() + 1}月${d.getDate()}日 ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function formatStamp(ts?: number | null): string {
  if (!ts) return '';
  const d = new Date(ts);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}
