import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { formatClock } from '../host';
import type { FeedLine } from '../types';

type FeedFilter = 'all' | 'job' | 'tunnel';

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
    const wr = wrap.getBoundingClientRect();
    const ar = active.getBoundingClientRect();
    setKnobStyle({
      transform: `translateX(${ar.left - wr.left}px)`,
      width: `${ar.width}px`
    });
  }, [filter]);

  const filtered = lines.filter((line) => {
    if (filter === 'all') return true;
    if (filter === 'job') return line.kind.startsWith('job') || line.job != null;
    return line.kind.startsWith('tunnel') || line.kind === 'sys' || line.kind === 'relay';
  });

  useEffect(() => {
    const el = termRef.current;
    if (el && stickBottom) {
      el.scrollTop = el.scrollHeight;
    }
  }, [filtered.length, stickBottom]);

  const onScroll = () => {
    const el = termRef.current;
    if (!el) return;
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 36;
    setStickBottom(atBottom);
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
            if (el) el.scrollTop = el.scrollHeight;
            setStickBottom(true);
          }}
        >
          回到最新
        </button>
      </div>
      <div className="term panel" id="term" role="log" ref={termRef} onScroll={onScroll}>
        {filtered.map((line) => (
          <div key={line.n} className={`ev ${line.kind}`}>
            <span className="t num">{formatClock(line.t)}</span>
            <span className="msg">{line.text}</span>
          </div>
        ))}
      </div>
    </section>
  );
}
