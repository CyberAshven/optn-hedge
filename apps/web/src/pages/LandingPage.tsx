import { ArrowRight, FileCheck2, Lock, Scale, Shield } from 'lucide-react';
import type {
  FeeConfigSummaryDto,
  OracleRelayStatusDto,
} from '@optn-hedge/shared';
import type { OracleWithTick } from '../api';
import type { PageTab } from '../components/Navbar';

interface LandingPageProps {
  oracles: OracleWithTick[];
  oracleStatus: OracleRelayStatusDto | null;
  openOffersCount: number;
  contractsCount: number;
  feeConfig: FeeConfigSummaryDto | null;
  onNavigate: (tab: PageTab) => void;
}

export function LandingPage({
  oracles,
  oracleStatus,
  openOffersCount,
  contractsCount,
  feeConfig,
  onNavigate,
}: LandingPageProps) {
  const oracleSourceBadge =
    oracleStatus?.activeSource === 'primary'
      ? 'Primary (OPTN Oracle)'
      : oracleStatus?.activeSource === 'fallback'
        ? 'Fallback Relay'
        : 'Syncing';

  return (
    <div>
      <section className="hero">
        <div>
          <span className="tag tag-green" style={{ marginBottom: 12 }}>
            Built by OPTN Labs · Powered by AnyHedge v0.12
          </span>
          <h1>
            Non-Custodial P2P Hedging &amp; Leverage on Bitcoin Cash.
          </h1>
          <p>
            <strong>OPTN Hedge</strong> brings Layer-1 AnyHedge v0.12 contracts
            to Bitcoin Cash with a pure peer-to-peer orderbook, zero
            liquidity-provider counterparty liability, redundant price oracle
            infrastructure, and a self-hosted settlement watcher.
          </p>
          <div style={{ display: 'flex', gap: 12, flexWrap: 'wrap' }}>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => onNavigate('trade')}
            >
              Launch OPTN Hedge <ArrowRight size={17} />
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => onNavigate('orderbook')}
            >
              Browse P2P Orderbook ({openOffersCount})
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => onNavigate('docs')}
            >
              Read Whitepaper &amp; Audit
            </button>
          </div>
        </div>

        <div className="card">
          <h3 style={{ marginTop: 0 }}>Live Protocol Status</h3>
          <div className="stat-grid">
            <div className="stat-box">
              <div className="k">Smart Contract Engine</div>
              <div className="v mono">AnyHedge v0.12</div>
            </div>
            <div className="stat-box">
              <div className="k">Counterparty Model</div>
              <div className="v" style={{ color: 'var(--emerald)' }}>
                Pure P2P (0 LP Risk)
              </div>
            </div>
            <div className="stat-box">
              <div className="k">Open P2P Offers</div>
              <div className="v mono">{openOffersCount}</div>
            </div>
            <div className="stat-box">
              <div className="k">Contracts Compiled</div>
              <div className="v mono">{contractsCount}</div>
            </div>
          </div>

          <div className="alert alert-info" style={{ marginTop: 14 }}>
            <strong>OPTN Settlement Service Fee:</strong> Duration-based fee
            schedule computed locally on-chain and paid to{' '}
            {feeConfig?.activeRecipients.map((r) => r.id).join(' & ') ||
              'the OPTN settlement service'}
            .
          </div>
        </div>
      </section>

      <section style={{ marginTop: 10 }}>
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            gap: 12,
            flexWrap: 'wrap',
          }}
        >
          <h2 style={{ marginBottom: 4 }}>Live Bitcoin Cash Price Oracles</h2>
          <span className="tag tag-green mono">Source: {oracleSourceBadge}</span>
        </div>
        <p style={{ color: 'var(--text-muted)', marginTop: 4 }}>
          9 active feeds attested every 60 seconds with automatic Primary →
          Fallback oracle redundancy.
        </p>
        <div className="ticker-grid">
          {oracles.map((oracle) => (
            <div key={oracle.publicKey} className="ticker-card">
              <div className="pair">{oracle.pairLabel}</div>
              <div className="price mono">
                {oracle.latestTick
                  ? oracle.latestTick.humanPrice.toLocaleString(undefined, {
                      maximumFractionDigits:
                        oracle.attestationScaling >= 1000 ? 6 : 2,
                    })
                  : 'Syncing...'}
              </div>
              <div style={{ fontSize: '0.75rem', color: 'var(--text-muted)' }}>
                {oracle.unitName}
              </div>
            </div>
          ))}
        </div>
      </section>

      <section style={{ marginTop: 34 }}>
        <h2>Three Ways to Use AnyHedge v0.12</h2>
        <div className="grid-3">
          <div className="card">
            <Shield size={24} color="#38bdf8" />
            <h3>1x Hedge (Stabilize Value)</h3>
            <p style={{ color: 'var(--text-muted)', fontSize: '0.92rem' }}>
              Lock the fiat or commodity value (USD, EUR, CNY, Gold, Silver, BTC,
              ETH, INR, PHP) of your BCH directly in an on-chain CashScript
              covenant—no wrapped tokens or custodians.
            </p>
          </div>
          <div className="card">
            <Scale size={24} color="#26de81" />
            <h3>Leveraged Long</h3>
            <p style={{ color: 'var(--text-muted)', fontSize: '0.92rem' }}>
              Take the Long side against a Hedger or Short counterparty to gain
              amplified BCH upside up to 6x+ with fixed liquidation boundaries.
            </p>
          </div>
          <div className="card">
            <Lock size={24} color="#f59e0b" />
            <h3>Leveraged Short</h3>
            <p style={{ color: 'var(--text-muted)', fontSize: '0.92rem' }}>
              AnyHedge v0.12 enables independent Short leverage with defined
              high-liquidation caps, matched peer-to-peer without hourly funding
              rates.
            </p>
          </div>
        </div>
      </section>

      <section style={{ marginTop: 34 }}>
        <div className="grid-2">
          <div className="card">
            <FileCheck2 size={24} color="#26de81" />
            <h3>Audited &amp; Open Source Protocol</h3>
            <p style={{ color: 'var(--text-muted)', fontSize: '0.92rem' }}>
              Both the original AnyHedge Whitepaper and the Third-Party Numerical
              Analysis Audit PDF are archived inside this repository for full
              verification.
            </p>
            <div style={{ display: 'flex', gap: 10, flexWrap: 'wrap' }}>
              <a
                className="btn btn-sm"
                href="/docs/archive/AnyHedge_Whitepaper.pdf"
                target="_blank"
                rel="noreferrer"
              >
                Whitepaper PDF
              </a>
              <a
                className="btn btn-sm"
                href="/docs/archive/AnyHedge_Numerical_Analysis_Audit.pdf"
                target="_blank"
                rel="noreferrer"
              >
                Numerical Analysis Audit PDF
              </a>
            </div>
          </div>

          <div className="card">
            <h3>Zero LP Liability Architecture</h3>
            <p style={{ color: 'var(--text-muted)', fontSize: '0.92rem' }}>
              OPTN Hedge matches makers and takers directly via a transparent P2P
              orderbook. Both counterparties fund the P2SH32 covenant address,
              OPTN&apos;s self-hosted watcher monitors oracle triggers, and
              payouts go straight to your wallet.
            </p>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              onClick={() => onNavigate('trade')}
            >
              Create P2P Position
            </button>
          </div>
        </div>
      </section>
    </div>
  );
}
