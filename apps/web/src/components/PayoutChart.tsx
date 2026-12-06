import type { PayoutCurvePoint } from '@optn-hedge/shared';

interface PayoutChartProps {
  curve: PayoutCurvePoint[];
  humanStartPrice: number;
  humanLowLiqPrice: number;
  humanHighLiqPrice: number;
  unitCode: string;
}

export function PayoutChart({
  curve,
  humanStartPrice,
  humanLowLiqPrice,
  humanHighLiqPrice,
  unitCode,
}: PayoutChartProps) {
  if (curve.length < 2) return null;

  const width = 640;
  const height = 240;
  const padL = 56;
  const padR = 20;
  const padT = 22;
  const padB = 34;
  const plotW = width - padL - padR;
  const plotH = height - padT - padB;

  const minP = curve[0].humanPrice;
  const maxP = curve[curve.length - 1].humanPrice;
  const maxBch = Math.max(
    0.001,
    ...curve.map((c) => Math.max(c.shortPayoutBch, c.longPayoutBch)),
  );

  const mapX = (p: number) =>
    padL + ((p - minP) / Math.max(1e-9, maxP - minP)) * plotW;
  const mapY = (bch: number) =>
    padT + plotH - (bch / maxBch) * plotH;

  const shortPath = curve
    .map(
      (pt, i) =>
        `${i === 0 ? 'M' : 'L'} ${mapX(pt.humanPrice).toFixed(1)} ${mapY(pt.shortPayoutBch).toFixed(1)}`,
    )
    .join(' ');
  const longPath = curve
    .map(
      (pt, i) =>
        `${i === 0 ? 'M' : 'L'} ${mapX(pt.humanPrice).toFixed(1)} ${mapY(pt.longPayoutBch).toFixed(1)}`,
    )
    .join(' ');

  const startX = mapX(humanStartPrice);
  const lowX = mapX(humanLowLiqPrice);
  const highInRange = humanHighLiqPrice <= maxP;
  const highX = mapX(humanHighLiqPrice);

  return (
    <div className="card-subtle" style={{ marginTop: 16 }}>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          marginBottom: 8,
          fontSize: '0.84rem',
        }}
      >
        <strong>On-Chain Payout Curve (BCH vs {unitCode})</strong>
        <div style={{ display: 'flex', gap: 14 }}>
          <span style={{ color: '#38bdf8' }}>● Short / Hedge</span>
          <span style={{ color: '#26de81' }}>● Long</span>
        </div>
      </div>

      <svg
        viewBox={`0 0 ${width} ${height}`}
        style={{ width: '100%', height: 'auto', display: 'block' }}
      >
        {/* Grid lines */}
        {[0, 0.25, 0.5, 0.75, 1].map((frac) => {
          const y = padT + plotH * (1 - frac);
          const val = (maxBch * frac).toFixed(2);
          return (
            <g key={frac}>
              <line
                x1={padL}
                y1={y}
                x2={width - padR}
                y2={y}
                stroke="#1e2c3d"
                strokeDasharray="3 4"
              />
              <text
                x={padL - 8}
                y={y + 4}
                textAnchor="end"
                fill="#93a7be"
                fontSize="11"
              >
                {val}
              </text>
            </g>
          );
        })}

        {/* Low Liquidation Marker */}
        {humanLowLiqPrice >= minP && (
          <g>
            <line
              x1={lowX}
              y1={padT}
              x2={lowX}
              y2={height - padB}
              stroke="#fb7185"
              strokeDasharray="4 3"
            />
            <text
              x={lowX}
              y={padT - 6}
              textAnchor="middle"
              fill="#fb7185"
              fontSize="10"
            >
              Low Liq
            </text>
          </g>
        )}

        {/* Start Price Marker */}
        {humanStartPrice >= minP && humanStartPrice <= maxP && (
          <g>
            <line
              x1={startX}
              y1={padT}
              x2={startX}
              y2={height - padB}
              stroke="#93a7be"
              strokeDasharray="2 3"
            />
            <text
              x={startX}
              y={padT - 6}
              textAnchor="middle"
              fill="#eef4fa"
              fontSize="10"
            >
              Start
            </text>
          </g>
        )}

        {/* High Liquidation Marker */}
        {highInRange && (
          <g>
            <line
              x1={highX}
              y1={padT}
              x2={highX}
              y2={height - padB}
              stroke="#f59e0b"
              strokeDasharray="4 3"
            />
            <text
              x={highX}
              y={padT - 6}
              textAnchor="middle"
              fill="#f59e0b"
              fontSize="10"
            >
              High Liq
            </text>
          </g>
        )}

        <path d={shortPath} fill="none" stroke="#38bdf8" strokeWidth="2.6" />
        <path d={longPath} fill="none" stroke="#26de81" strokeWidth="2.6" />

        {/* X Axis labels */}
        <text
          x={padL}
          y={height - 10}
          textAnchor="start"
          fill="#93a7be"
          fontSize="11"
        >
          {minP.toFixed(2)} {unitCode}
        </text>
        <text
          x={padL + plotW / 2}
          y={height - 10}
          textAnchor="middle"
          fill="#93a7be"
          fontSize="11"
        >
          Start: {humanStartPrice.toFixed(2)} {unitCode}
        </text>
        <text
          x={width - padR}
          y={height - 10}
          textAnchor="end"
          fill="#93a7be"
          fontSize="11"
        >
          {maxP.toFixed(2)} {unitCode}
        </text>
      </svg>
    </div>
  );
}
