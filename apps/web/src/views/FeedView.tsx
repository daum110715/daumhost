import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { formatStamp, isReducedMotion } from '../anim';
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
  relay: 'Relay'
};

interface FeedViewProps {
  lines: FeedLine[];
}

export function FeedView({ lines }: FeedViewProps) {
  const [filter, setFilter] = useState<FeedFilter>('all');
  const [stickBottom, setStickBottom] = useState(true);
  const chipsRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<HTMLDivElement>(null);
  const [knobStyle, setKnobStyle] = useState<React.CSSProperties>({});

  useLayoutEffect(() => {
    const wrap = chipsRef.current;
    if (!wrap) return;
    const active = wrap.querySelector<HTMLButtonElement>(`button[data-filter="${filter}"]`);
    if (!active) return;
    setKnobStyle({
      width: `${active.offsetWidth}px`,
      transform: `translateX(${active.offsetLeft}px)`
    });
  }, [filter]);

  const allowed = KINDS[filter];
  const filtered = allowed ? lines.filter((l) => allowed.includes(l.kind)) : lines;

  useEffect(() => {
    const el = termRef.current;
    if (!el || !stickBottom) return;
    el.scrollTo({ top: el.scrollHeight, behavior: isReducedMotion() ? 'auto' : 'smooth' });
  }, [filtered.length, stickBottom]);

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
          <i className="knob" id="knob" style={knobStyle} />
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
              onClick={() => setFilter(id)}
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
              className={`ln k-${item.kind}${raw ? ' raw' : ''}${raw && item.job ? ' of-job' : ''}`}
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
