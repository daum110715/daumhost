import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { act, drawRailIcon, useCountUp } from '../anim';
import { reportActionError } from '../api';
import { getTauriWindow, openBrowser } from '../host';

export type PageId =
  | 'home'
  | 'gallery'
  | 'feed'
  | 'connection'
  | 'workspaces'
  | 'access'
  | 'machine'
  | 'about';

export const SETTINGS_PAGES: Array<{ id: PageId; label: string }> = [
  { id: 'connection', label: '连接' },
  { id: 'workspaces', label: '工作区' },
  { id: 'access', label: '权限与审批' },
  { id: 'machine', label: '本机' },
  { id: 'about', label: '更新与关于' }
];

interface RailProps {
  page: PageId;
  onSelect: (page: PageId) => void;
  framed: boolean;
  galleryCount: number;
  missingConnection: boolean;
  missingWorkspaces: boolean;
  chipText: string;
  chipSub: string;
  gaugePercent: number | null;
}

export function Rail({
  page,
  onSelect,
  framed,
  galleryCount,
  missingConnection,
  missingWorkspaces,
  chipText,
  chipSub,
  gaugePercent
}: RailProps) {
  const navRef = useRef<HTMLElement>(null);
  const subRef = useRef<HTMLDivElement>(null);
  const hoverOnRef = useRef(false);
  const plateOnRef = useRef(false);
  const prevTopRef = useRef<string>('');

  const [sliderStyle, setSliderStyle] = useState<React.CSSProperties>({});
  const [hoverClass, setHoverClass] = useState('hover');
  const [hoverStyle, setHoverStyle] = useState<React.CSSProperties>({});
  const [plateStyle, setPlateStyle] = useState<React.CSSProperties>({ opacity: 0 });
  const galleryText = useCountUp(galleryCount);

  const inSettings = SETTINGS_PAGES.some((s) => s.id === page);
  const topGroup = inSettings ? 'settings' : page;
  const missingAny = missingConnection || missingWorkspaces;

  const placeSlider = () => {
    const nav = navRef.current;
    if (!nav) return;
    const active = nav.querySelector<HTMLButtonElement>(
      inSettings ? 'button[data-group="settings"]' : `button[data-page="${page}"]`
    );
    if (active) {
      setSliderStyle({
        transform: `translateY(${active.offsetTop}px)`
      });
    }
    const sub = subRef.current;
    const subBtn = sub?.querySelector<HTMLButtonElement>(`button[data-page="${page}"]`);
    if (!subBtn || !inSettings) {
      plateOnRef.current = false;
      setPlateStyle({ opacity: 0 });
      return;
    }
    if (!plateOnRef.current) {
      plateOnRef.current = true;
      setPlateStyle({
        opacity: 1,
        transition: 'none',
        transform: `translateY(${subBtn.offsetTop}px)`
      });
      requestAnimationFrame(() => {
        setPlateStyle({
          opacity: 1,
          transform: `translateY(${subBtn.offsetTop}px)`
        });
      });
    } else {
      setPlateStyle({
        opacity: 1,
        transform: `translateY(${subBtn.offsetTop}px)`
      });
    }
  };

  useLayoutEffect(() => {
    placeSlider();
    const timer = window.setTimeout(placeSlider, 360);
    return () => window.clearTimeout(timer);
  }, [page, inSettings]);

  useEffect(() => {
    if (prevTopRef.current === topGroup) return;
    prevTopRef.current = topGroup;
    const nav = navRef.current;
    if (!nav) return;
    const selector = inSettings ? 'button[data-group="settings"]' : `button[data-page="${page}"]`;
    drawRailIcon(nav.querySelector<SVGSVGElement>(`${selector} svg`));
  }, [topGroup, page, inSettings]);

  useEffect(() => {
    window.addEventListener('resize', placeSlider);
    return () => window.removeEventListener('resize', placeSlider);
  }, [page, inSettings]);

  const onNavPointerOver = (e: React.PointerEvent<HTMLElement>) => {
    const b = (e.target as HTMLElement).closest<HTMLButtonElement>('.nav > button');
    if (!b || b.getAttribute('aria-current') === 'page') {
      hoverOnRef.current = false;
      setHoverClass('hover');
      return;
    }
    if (!hoverOnRef.current) {
      hoverOnRef.current = true;
      setHoverStyle({ transition: 'none', transform: `translateY(${b.offsetTop}px)` });
      requestAnimationFrame(() => {
        setHoverStyle({ transform: `translateY(${b.offsetTop}px)` });
        setHoverClass('hover on');
      });
    } else {
      setHoverStyle({ transform: `translateY(${b.offsetTop}px)` });
      setHoverClass('hover on');
    }
  };

  const onRailMouseDown = (e: React.MouseEvent) => {
    if (!framed || e.button !== 0) return;
    if ((e.target as HTMLElement).closest('button, input, a, label')) return;
    const win = getTauriWindow();
    if (!win) return;
    if (e.detail === 2) void win.toggleMaximize().catch(() => {});
    else void win.startDragging().catch(() => {});
  };

  return (
    <aside className="rail" id="rail" onMouseDown={onRailMouseDown}>
      <div className="brand">
        <svg className="logo" viewBox="0 0 32 32" aria-hidden="true">
          <circle cx="16" cy="16" r="15" />
          <path d="M12.5 9 23.5 16 12.5 23z" />
        </svg>
        <div>
          <b>daumhost</b>
          <small>为服务器分担任务</small>
        </div>
      </div>

      <nav
        className="nav"
        aria-label="页面"
        ref={navRef}
        onPointerOver={onNavPointerOver}
        onPointerLeave={() => {
          hoverOnRef.current = false;
          setHoverClass('hover');
        }}
      >
        <i className={hoverClass} id="hover" aria-hidden="true" style={hoverStyle} />
        <i className="slider" id="slider" aria-hidden="true" style={sliderStyle} />

        <button
          type="button"
          data-page="home"
          title="总览"
          aria-current={page === 'home' ? 'page' : undefined}
          onClick={() => onSelect('home')}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M6 18A8.5 8.5 0 1 1 18 18" pathLength="1" />
            <path d="M12 12l3.6-3.6" pathLength="1" />
            <circle className="dot" cx="12" cy="12" r="1.4" />
          </svg>
          <span>总览</span>
        </button>

        <button
          type="button"
          data-page="gallery"
          title="输出"
          aria-current={page === 'gallery' ? 'page' : undefined}
          onClick={() => onSelect('gallery')}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <rect x="3.5" y="4.5" width="17" height="15" rx="3.5" pathLength="1" />
            <path d="M3.8 15.4 9 11l3.6 3.1 2.8-2.2 4.8 3.8" pathLength="1" />
            <circle cx="15.6" cy="8.4" r="1.3" pathLength="1" />
          </svg>
          <span>输出</span>
          <b className="count num" id="n-gallery">
            {galleryCount > 0 ? galleryText : ''}
          </b>
        </button>

        <button
          type="button"
          data-page="feed"
          title="动态"
          aria-current={page === 'feed' ? 'page' : undefined}
          onClick={() => onSelect('feed')}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M3 12h3.8l2.3-5 4.6 10 2.5-5H21" pathLength="1" />
          </svg>
          <span>动态</span>
        </button>

        <button
          type="button"
          data-page="connection"
          data-group="settings"
          title="设置"
          aria-current={inSettings ? 'page' : undefined}
          onClick={() => onSelect('connection')}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M4 8h8.4M17.6 8H20M4 16h2.4M11.6 16H20" pathLength="1" />
            <circle cx="15" cy="8" r="2.6" pathLength="1" />
            <circle cx="9" cy="16" r="2.6" pathLength="1" />
          </svg>
          <span>设置</span>
          <i className="badge" id="badge" hidden={!missingAny} />
        </button>

        <div className={`sub${inSettings ? ' open' : ''}`} id="sub" ref={subRef}>
          <div>
            <i className="plate" id="plate" aria-hidden="true" style={plateStyle} />
            {SETTINGS_PAGES.map((item) => (
              <button
                key={item.id}
                type="button"
                data-page={item.id}
                aria-current={page === item.id ? 'page' : undefined}
                onClick={() => onSelect(item.id)}
              >
                {item.label}
                {item.id === 'connection' && (
                  <i className="badge" id="badge-connection" hidden={!missingConnection} />
                )}
                {item.id === 'workspaces' && (
                  <i className="badge" id="badge-workspaces" hidden={!missingWorkspaces} />
                )}
              </button>
            ))}
          </div>
        </div>
      </nav>

      <div className="rail-foot">
        <i className={`gauge${gaugePercent != null ? ' on' : ''}`} id="gauge" aria-hidden="true">
          <i id="gauge-fill" style={{ width: `${(gaugePercent ?? 0) * 100}%` }} />
        </i>
        <div className="standing">
          <i className="dot" />
          <span aria-live="polite" title={chipSub}>
            <b id="chip">{chipText}</b>
            <small id="chip-sub">{chipSub}</small>
          </span>
          <button
            type="button"
            className="link"
            id="in-browser"
            hidden={!framed}
            aria-label="在浏览器中打开"
            title="在浏览器中打开"
            onClick={(e) => {
              void act(e.currentTarget, async () => {
                try {
                  await openBrowser();
                } catch (error) {
                  reportActionError(error);
                  return false;
                }
              });
            }}
          >
            <svg viewBox="0 0 16 16" aria-hidden="true">
              <path d="M9.5 2.5h4v4M13.5 2.5 8 8M11.5 9.5V12a1.5 1.5 0 0 1-1.5 1.5H4A1.5 1.5 0 0 1 2.5 12V6A1.5 1.5 0 0 1 4 4.5h2.5" />
            </svg>
          </button>
        </div>
      </div>
    </aside>
  );
}
