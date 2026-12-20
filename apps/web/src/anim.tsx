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

const tickTimers = new WeakMap<HTMLElement, number>();

export function ticked(button: HTMLElement | null): void {
  if (!button || isReducedMotion()) return;
  button.classList.remove('ticked');
  void button.offsetWidth;
  button.classList.add('ticked');
  const prev = tickTimers.get(button);
  if (prev != null) window.clearTimeout(prev);
  tickTimers.set(
    button,
    window.setTimeout(() => button.classList.remove('ticked'), 1100)
  );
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

const inFlightButtons = new WeakSet<HTMLElement>();

export async function act(
  button: HTMLElement | null,
  run: () => Promise<boolean | void>,
  tick = true
): Promise<boolean> {
  if (!button || inFlightButtons.has(button)) return false;
  inFlightButtons.add(button);
  const slow = window.setTimeout(() => button.classList.add('pending'), 150);
  let ok = false;
  try {
    ok = (await run()) !== false;
  } catch {
    ok = false;
  } finally {
    inFlightButtons.delete(button);
    window.clearTimeout(slow);
    button.classList.remove('pending');
  }
  if (!ok) shook(button);
  else if (tick) ticked(button);
  return ok;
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

export function useCountUp(
  to: number,
  fmt: (v: number) => string = (v) => String(Math.round(v))
): string {
  const fmtRef = useRef(fmt);
  fmtRef.current = fmt;
  const [text, setText] = useState(() => fmt(0));
  const curRef = useRef<number>(0);
  const toRef = useRef<number>(Number.NaN);

  useEffect(() => {
    if (toRef.current === to) return;
    toRef.current = to;
    const from = curRef.current;
    if (from === to || isReducedMotion()) {
      curRef.current = to;
      setText(fmtRef.current(to));
      return;
    }
    const t0 = performance.now();
    let raf = 0;
    const step = (now: number) => {
      const p = Math.min(1, (now - t0) / 700);
      const val = from + (to - from) * (1 - (1 - p) ** 3);
      curRef.current = val;
      setText(fmtRef.current(val));
      if (p < 1) raf = requestAnimationFrame(step);
    };
    raf = requestAnimationFrame(step);
    return () => cancelAnimationFrame(raf);
  }, [to]);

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

export function useRelabelAnim<T extends HTMLElement>(text: string) {
  const ref = useRef<T>(null);
  const prevRef = useRef<string>(text);
  useEffect(() => {
    const el = ref.current;
    const was = prevRef.current;
    prevRef.current = text;
    if (!el || was === text || !was || isReducedMotion()) return;
    el.animate(
      [{ webkitTextFillColor: 'transparent' }, { webkitTextFillColor: 'currentcolor' }],
      { duration: 380, easing: OUT }
    );
  }, [text]);
  return ref;
}

function heightsKeyframes(node: HTMLElement): Keyframe[] {
  const cs = getComputedStyle(node);
  return [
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
  ];
}

export function startCollapse(node: HTMLElement | null): {
  finished: Promise<void>;
  cancel: () => void;
} {
  if (!node || isReducedMotion()) {
    return { finished: Promise.resolve(), cancel: () => {} };
  }
  const anim = node.animate(heightsKeyframes(node), {
    duration: 340,
    easing: OUT,
    fill: 'forwards'
  });
  return {
    finished: anim.finished.then(() => undefined).catch(() => undefined),
    cancel: () => anim.cancel()
  };
}

export function useUnfold<T extends HTMLElement>(on: boolean) {
  const ref = useRef<T>(null);
  const wantRef = useRef<boolean | null>(null);

  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    if (wantRef.current === null) {
      wantRef.current = on;
      node.hidden = !on;
      return;
    }
    if (wantRef.current === on) return;
    wantRef.current = on;
    for (const a of node.getAnimations()) a.cancel();
    if (isReducedMotion()) {
      node.hidden = !on;
      return;
    }
    node.hidden = false;
    const [full, none] = heightsKeyframes(node);
    const a = node.animate(on ? [none, full] : [full, none], {
      duration: on ? 420 : 320,
      easing: OUT
    });
    if (!on) {
      a.onfinish = () => {
        if (wantRef.current === false) node.hidden = true;
      };
    }
  }, [on]);

  return ref;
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
      className={className}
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
  disabled?: boolean;
}

export function SegControl<T extends string>({ id, value, options, onChange, disabled }: SegControlProps<T>) {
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
    const group = groupRef.current;
    let ro: ResizeObserver | null = null;
    if (group && typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(syncKnob);
      ro.observe(group);
    }
    return () => {
      window.removeEventListener('resize', syncKnob);
      ro?.disconnect();
    };
  }, [value]);

  return (
    <span className="seg" id={id} ref={groupRef}>
      <i className="knob" aria-hidden="true" style={knobStyle} />
      {options.map((opt) => (
        <button
          key={opt.value}
          type="button"
          aria-pressed={value === opt.value}
          disabled={disabled}
          onClick={(e) => onChange(opt.value, e)}
          {...opt.dataAttr}
        >
          {opt.label}
        </button>
      ))}
    </span>
  );
}
