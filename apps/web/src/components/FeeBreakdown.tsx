import type { FeeOutputDto } from '@optn-hedge/shared';

interface FeeBreakdownProps {
  outputs: FeeOutputDto[];
  totalSats: string;
}

export function FeeBreakdown({ totalSats }: FeeBreakdownProps) {
  const totalNum = Number(totalSats || '0');
  if (totalNum <= 0) return null;

  return (
    <div className="card-subtle" style={{ marginTop: 14 }}>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          gap: 8,
          flexWrap: 'wrap',
        }}
      >
        <strong style={{ fontSize: '0.9rem' }}>Settlement Service Fee</strong>
        <span className="mono tag tag-green">
          {(totalNum / 1e8).toFixed(8)} BCH ({totalNum.toLocaleString()} sats)
        </span>
      </div>
    </div>
  );
}
