import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { isReducedMotion } from '../anim';
import { formatStamp } from '../host';
import type { FeedLine } from '../types';

type FeedFilter = 'all' | 'job' | 'tunnel';

const KINDS: Record<FeedFilter, string[] | null> = {
  all: null,
  job: ['job', 'out', 'shell'],
  tunnel: ['tunnel', 'ssh', 'relay']
};

const TAGS: Record<string, string> = {
  job: '任务',
  tunnel: '连接',
  daumhost: 'daumhost',
  shell: 'Shell',
  relay: 'Relay',
  update: '更新'
};

interface FeedViewProps {
  lines: FeedLine[];
  feedSeq: number;
  active: boolean;
}

export function FeedView({ lines, feedSeq, active }: FeedViewProps) {
  const [filter, setFilter] = useState<FeedFilter>('all');
  const [stickBottom, setStickBottom] = useState(true);
  const chipsRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<HTMLDivElement>(null);
  const [knobStyle, setKnobStyle] = useState<React.CSSProperties>({});
  const knobFirstRef = useRef(true);
  const mountedRef = useRef(false);

  const placeKnob = () => {
    const wrap = chipsRef.current;
    if (!wrap) return;
    const btn = wrap.querySelector<HTMLButtonElement>(`button[data-filter="${filter}"]`);
    if (!btn || !btn.offsetWidth) return;
    if (knobFirstRef.current) {
      knobFirstRef.current = false;
      setKnobStyle({
        width: `${btn.offsetWidth}px`,
        transform: `translateX(${btn.offsetLeft}px)`,
        transition: 'none'
      });
      requestAnimationFrame(() => {
        setKnobStyle((s) => ({ ...s, transition: '' }));
      });
    } else {
      setKnobStyle({
        width: `${btn.offsetWidth}px`,
        transform: `translateX(${btn.offsetLeft}px)`
      });
    }
  };

  useLayoutEffect(() => {
    if (active) placeKnob();
  }, [filter, active]);

  useEffect(() => {
    window.addEventListener('resize', placeKnob);
    return () => window.removeEventListener('resize', placeKnob);
  }, [filter, active]);

  const allowed = KINDS[filter];
  const filtered = allowed ? lines.filter((l) => allowed.includes(l.kind)) : lines;

  useEffect(() => {
    const el = termRef.current;
    if (!el || !active) return;
    if (!mountedRef.current) {
      mountedRef.current = true;
      el.scrollTop = el.scrollHeight;
      return;
    }
    if (stickBottom) {
      el.scrollTo({ top: el.scrollHeight, behavior: isReducedMotion() ? 'auto' : 'smooth' });
    }
  }, [feedSeq, filter, active, stickBottom]);

  const onScroll = () => {
    const el = termRef.current;
    if (!el) return;
    const atEnd = el.scrollTop + el.clientHeight >= el.scrollHeight - 16;
    setStickBottom(atEnd);
  };

  return (
    <section className="page" id="page-feed">
      <div className="page-head">
        <h2>动态</h2>
        <span className="sub-line">连接过程，以及 ssh 和任务的输出</span>
      </div>
      <div className="bar">
        <div className="chips" id="chips" ref={chipsRef}>
          <i className="knob" id="knob" aria-hidden="true" style={knobStyle} />
          {(
            [
              ['all', '全部'],
              ['job', '任务'],
              ['tunnel', '连接']
            ] as Array<[FeedFilter, string]>
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              data-filter={id}
              aria-pressed={filter === id}
              onClick={() => {
                setFilter(id);
                setStickBottom(true);
              }}
            >
              {label}
            </button>
          ))}
        </div>
        <button
          type="button"
          className="link"
          id="to-end"
          hidden={stickBottom}
          onClick={() => {
            const el = termRef.current;
            if (el) el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' });
            setStickBottom(true);
          }}
        >
          回到最新
        </button>
      </div>
      <div className="term panel" id="term" role="log" ref={termRef} onScroll={onScroll}>
        {filtered.map((item) => {
          const raw = item.kind === 'out' || item.kind === 'ssh';
          return (
            <div
              key={item.n}
              className={`ln k-${item.kind}${raw ? ' raw' : ''}${raw && item.job ? ' of-job' : ''}${item.live ? ' new' : ''}`}
            >
              <time>{raw ? '' : formatStamp(item.t)}</time>
              <i>{raw && item.job ? `#${item.job}` : (TAGS[item.kind] ?? '')}</i>
              <span>{item.text}</span>
            </div>
          );
        })}
      </div>
    </section>
  );
}
