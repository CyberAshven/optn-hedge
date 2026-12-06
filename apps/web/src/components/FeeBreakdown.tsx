import type { FeeConfigSummaryDto, FeeOutputDto } from '@optn-hedge/shared';

interface FeeBreakdownProps {
  outputs: FeeOutputDto[];
  totalSats: string;
  feeConfig?: FeeConfigSummaryDto | null;
}

export function FeeBreakdown({
  outputs,
  totalSats,
  feeConfig,
}: FeeBreakdownProps) {
  const totalNum = Number(totalSats || '0');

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
        <strong style={{ fontSize: '0.9rem' }}>
          OPTN Labs Multi-Output Dev Fee (PR #130 Model)
        </strong>
        <span className="mono tag tag-green">
          {(totalNum / 1e8).toFixed(8)} BCH ({totalNum.toLocaleString()} sats)
        </span>
      </div>

      {outputs.length === 0 ? (
        <p style={{ color: 'var(--text-muted)', fontSize: '0.83rem', marginBottom: 0 }}>
          Dev fee is below AnyHedge&apos;s 1,332-satoshi dust threshold for this
          size, so 0 satoshis of platform fee outputs are attached.
        </p>
      ) : (
        <div style={{ marginTop: 10, display: 'grid', gap: 6 }}>
          {outputs.map((o) => (
            <div
              key={`${o.id}-${o.address}`}
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                gap: 8,
                fontSize: '0.82rem',
                padding: '6px 9px',
                borderRadius: 7,
                background: 'var(--bg-input)',
                border: '1px solid var(--border)',
                flexWrap: 'wrap',
              }}
            >
              <div>
                <strong>{o.id}</strong>{' '}
                <span className="mono" style={{ color: 'var(--text-muted)' }}>
                  {o.address}
                </span>
              </div>
              <span className="mono" style={{ color: 'var(--emerald)' }}>
                {Number(o.satoshis).toLocaleString()} sats
              </span>
            </div>
          ))}
        </div>
      )}

      {feeConfig && feeConfig.pendingRecipients.length > 0 && (
        <div
          style={{
            marginTop: 8,
            fontSize: '0.78rem',
            color: 'var(--text-muted)',
          }}
        >
          Pending recipient placeholder:{' '}
          {feeConfig.pendingRecipients.map((p) => p.id).join(', ')} (add via{' '}
          <span className="mono">OPTN_HEDGE_FEE_RECIPIENT_SAYOSHINAKAMARIO</span>{' '}
          or <span className="mono">optnFeeConfig.ts</span> when address is
          supplied).
        </div>
      )}
    </div>
  );
}
