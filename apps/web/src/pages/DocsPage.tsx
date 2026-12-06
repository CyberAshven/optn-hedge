import type {
  FeeConfigSummaryDto,
  OracleRelayStatusDto,
} from '@optn-hedge/shared';
import type { OracleWithTick } from '../api';

interface DocsPageProps {
  oracles: OracleWithTick[];
  oracleStatus: OracleRelayStatusDto | null;
  feeConfig: FeeConfigSummaryDto | null;
}

export function DocsPage({ oracles, oracleStatus, feeConfig }: DocsPageProps) {
  return (
    <div style={{ display: 'grid', gap: 20 }}>
      <div className="card">
        <h2 style={{ marginTop: 0 }}>
          OPTN Hedge Architecture, Audits &amp; Whitepaper
        </h2>
        <p style={{ color: 'var(--text-muted)', lineHeight: 1.6 }}>
          OPTN Hedge is an MIT-licensed, non-custodial P2P trading platform
          built by <strong>OPTN Labs</strong> on top of{' '}
          <strong>AnyHedge v0.12</strong> CashScript covenants and the{' '}
          <strong>PriceOracle</strong> specification. OPTN Hedge takes zero
          counterparty balance-sheet liability: peers match directly on the
          orderbook and lock BCH on-chain.
        </p>

        <div style={{ display: 'flex', gap: 12, flexWrap: 'wrap' }}>
          <a
            className="btn btn-primary"
            href="/docs/archive/AnyHedge_Whitepaper.pdf"
            target="_blank"
            rel="noreferrer"
          >
            Download AnyHedge Whitepaper (PDF)
          </a>
          <a
            className="btn"
            href="/docs/archive/AnyHedge_Numerical_Analysis_Audit.pdf"
            target="_blank"
            rel="noreferrer"
          >
            Download Numerical Analysis Audit (PDF)
          </a>
        </div>
      </div>

      <div className="card">
        <h3 style={{ marginTop: 0 }}>OPTN Settlement Service Fee</h3>
        <p style={{ color: 'var(--text-muted)' }}>
          Fees follow OPTN&apos;s deterministic local duration-based settlement
          schedule (with zero external fee API dependency) and are attached via{' '}
          <span className="mono">AnyHedgeManager.addContractFee()</span>{' '}
          directly into each collaborative funding transaction, respecting
          AnyHedge&apos;s <span className="mono">1,332 satoshi</span> dust
          floor.
        </p>
        {feeConfig && (
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Recipient ID</th>
                  <th>Status</th>
                  <th>Payout Address / Env Override</th>
                </tr>
              </thead>
              <tbody>
                {feeConfig.activeRecipients.map((r) => (
                  <tr key={r.id}>
                    <td>
                      <strong>{r.id}</strong>
                    </td>
                    <td>
                      <span className="tag tag-green">Active</span>
                    </td>
                    <td className="mono">{r.address}</td>
                  </tr>
                ))}
                {feeConfig.pendingRecipients.map((p) => (
                  <tr key={p.id}>
                    <td>
                      <strong>{p.id}</strong>
                    </td>
                    <td>
                      <span className="tag tag-amber">Pending Address</span>
                    </td>
                    <td className="mono">{p.envKey}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      <div className="card">
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            gap: 12,
            flexWrap: 'wrap',
            marginBottom: 10,
          }}
        >
          <h3 style={{ margin: 0 }}>Active Price Oracles</h3>
          {oracleStatus && (
            <span className="tag tag-green mono">
              Active Relay:{' '}
              {oracleStatus.activeSource === 'primary'
                ? 'Primary (Self-Hosted OPTN Oracle)'
                : oracleStatus.activeSource === 'fallback'
                  ? 'Fallback Relay'
                  : 'Connecting'}
            </span>
          )}
        </div>
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Pair</th>
                <th>Scaling</th>
                <th>Live Price</th>
                <th>Oracle Public Key</th>
                <th>Nominal Range</th>
              </tr>
            </thead>
            <tbody>
              {oracles.map((o) => (
                <tr key={o.publicKey}>
                  <td>
                    <strong>{o.pairLabel}</strong> ({o.unitName})
                  </td>
                  <td className="mono">{o.attestationScaling}</td>
                  <td className="mono">
                    {o.latestTick ? o.latestTick.humanPrice : '—'}
                  </td>
                  <td className="mono" style={{ fontSize: '0.78rem' }}>
                    {o.publicKey}
                  </td>
                  <td className="mono">
                    {o.minimumNominalUnits.toLocaleString()} –{' '}
                    {o.maximumNominalUnits.toLocaleString()}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
