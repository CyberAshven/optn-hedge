import { useEffect, useRef, useState } from 'react';
import type { Row, Scale } from '../market';

const HEIGHT = 280;
const TOP = 6;
const BOTTOM = HEIGHT - 26;
/** Room for the prices of the axis. */
const LEFT = 46;
const RADIUS = 7;
/** Below this width the prices of two dates would touch. */
const LEAST_BAND = 52;

type Side = 'sell' | 'buy';

/** Half a disc whose straight edge is the price. So the two of one date never cover each other, however close they are. */
function Mark({ side, x, y }: { side: Side; x: number; y: number }) {
  const sweep = side === 'sell' ? 0 : 1;
  return (
    <path
      className={`mark-${side}`}
      d={`M ${x - RADIUS} ${y} A ${RADIUS} ${RADIUS} 0 0 ${sweep} ${x + RADIUS} ${y} Z`}
    />
  );
}

/** The same mark in a line of text. */
export const MarkKey = ({ side }: { side: Side }) => (
  <svg width={16} height={10} aria-hidden="true">
    <Mark side={side} x={8} y={side === 'sell' ? 1 : 9} />
  </svg>
);

const describe = ({ label, sell, buy }: Row): string => {
  const price = (cell: Row['sell']) => cell?.price.toFixed(2) ?? 'no offer';
  return `${label}: sell BCH at ${price(sell)}, buy BCH at ${price(buy)}`;
};

interface RangeChartProps {
  title: string;
  rows: Row[];
  /** The same for every picture on the page, so that they can be compared. */
  scale: Scale;
  /** What BCH costs now. */
  now: number | null;
}

/** For every date, how far the price to sell at is from the price to buy at. */
export function RangeChart({ title, rows, scale, now }: RangeChartProps) {
  const frame = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [active, setActive] = useState<string | null>(null);

  useEffect(() => {
    if (!frame.current) return undefined;
    const observer = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    observer.observe(frame.current);
    return () => observer.disconnect();
  }, []);

  const right = Math.max(width, LEFT + LEAST_BAND);
  const shown = rows.slice(0, Math.floor((right - LEFT) / LEAST_BAND));
  const band = (right - LEFT) / Math.max(1, shown.length);
  const centerOf = (index: number) => LEFT + band * (index + 0.5);
  const heightOf = (price: number) =>
    TOP + ((scale.high - price) / (scale.high - scale.low)) * (BOTTOM - TOP);
  const nowAt = now === null ? null : heightOf(now);
  const decimals = scale.ticks.every((tick) => Math.abs(tick - Math.round(tick)) < 1e-6) ? 0 : 2;
  const activeIndex = shown.findIndex(({ key }) => key === active);

  return (
    <div className="range-chart" ref={frame}>
      {width > 0 && (
        <svg width={right} height={HEIGHT} role="group" aria-label={title}>
          {scale.ticks.map((tick) => (
            <g key={tick}>
              <line className="grid" x1={LEFT} x2={right} y1={heightOf(tick)} y2={heightOf(tick)} />
              {(nowAt === null || Math.abs(heightOf(tick) - nowAt) > 14) && (
                <text className="axis" x={LEFT - 8} y={heightOf(tick) + 4} textAnchor="end">
                  {tick.toFixed(decimals)}
                </text>
              )}
            </g>
          ))}
          {now !== null && nowAt !== null && (
            <g>
              <line className="now" x1={LEFT} x2={right} y1={nowAt} y2={nowAt} />
              <text className="value" x={LEFT - 6} y={nowAt + 4} textAnchor="end">
                {now.toFixed(2)}
              </text>
            </g>
          )}
          {shown.map((row, index) => {
            const [x, { sell, buy }] = [centerOf(index), row];
            return (
              <g key={row.key}>
                {index === activeIndex && (
                  <rect className="band" x={x - band / 2} y={0} width={band} height={HEIGHT} rx={8} />
                )}
                {sell && buy && <line className="range" x1={x} x2={x} y1={heightOf(sell.price)} y2={heightOf(buy.price)} />}
                {buy && (
                  <>
                    <Mark side="buy" x={x} y={heightOf(buy.price)} />
                    <text className="value" x={x} y={heightOf(buy.price) - RADIUS - 6} textAnchor="middle">
                      {buy.price.toFixed(2)}
                    </text>
                  </>
                )}
                {sell && (
                  <>
                    <Mark side="sell" x={x} y={heightOf(sell.price)} />
                    <text className="value" x={x} y={heightOf(sell.price) + RADIUS + 14} textAnchor="middle">
                      {sell.price.toFixed(2)}
                    </text>
                  </>
                )}
                {!sell && !buy && (
                  <text className="axis" x={x} y={BOTTOM - 8} textAnchor="middle">
                    no offers
                  </text>
                )}
                <text className="axis" x={x} y={HEIGHT - 8} textAnchor="middle">
                  {row.short}
                </text>
                <rect
                  className="target"
                  x={x - band / 2}
                  y={0}
                  width={band}
                  height={HEIGHT}
                  tabIndex={0}
                  role="img"
                  aria-label={describe(row)}
                  onPointerEnter={() => setActive(row.key)}
                  onPointerLeave={() => setActive(null)}
                  onFocus={() => setActive(row.key)}
                  onBlur={() => setActive(null)}
                />
              </g>
            );
          })}
        </svg>
      )}
      {activeIndex >= 0 && <Tip row={shown[activeIndex]} x={centerOf(activeIndex)} band={band} width={right} />}
    </div>
  );
}

/** Beside the date it is about, on the side that has more room. */
function Tip({ row, x, band, width }: { row: Row; x: number; band: number; width: number }) {
  const place = x < width / 2 ? { left: x + band / 2 + 6 } : { right: width - x + band / 2 + 6 };
  const line = (side: Side, action: string) => {
    const cell = row[side];
    return (
      <div>
        <MarkKey side={side} />
        <strong className="mono">{cell ? cell.price.toFixed(2) : 'No offer'}</strong> {cell && action}
      </div>
    );
  };
  return (
    <div className="chart-tip" style={place}>
      <div className="muted">{row.label}</div>
      {line('buy', 'to buy')}
      {line('sell', 'to sell')}
      {row.middle !== null && <div className="muted">Middle {row.middle.toFixed(2)}</div>}
    </div>
  );
}
