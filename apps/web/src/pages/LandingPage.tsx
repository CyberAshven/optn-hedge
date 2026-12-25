import { ArrowRight, FileCheck2, Lock, Scale, Shield } from 'lucide-react';
import { useEffect, useState } from 'react';
import { api, type OracleWithTick } from '../api';
import { TestGuide } from '../components/TestGuide';
import type { Network } from '../core/core';
import { fileOfPage } from '../server';
import type { PageTab } from '../tabs';
import type { MatchedContract } from '../types';

interface LandingPageProps {
  oracles: OracleWithTick[];
  /** `null` until the server has sent them. */
  contracts: MatchedContract[] | null;
  /** The option contract can be tried on this server. */
  hasOptions: boolean;
  hasOnchainOffers: boolean;
  network: Network;
  /** Where a connected wallet gets its test coins. */
  testAddress: string | null;
  onNavigate: (tab: PageTab) => void;
  onOpenWallet: () => void;
}

type OnOffer = Awaited<ReturnType<typeof api.health>>['onOffer'];

const BOOKS: Array<{ book: keyof OnOffer; name: string }> = [
  { book: 'auction', name: 'auction' },
  { book: 'onchain', name: 'on the chain' },
  { book: 'direct', name: 'order book' },
  { book: 'options', name: 'options' },
];

/** What happens on this server right now. Nothing is shown as zero before the server has said so. */
function LiveNumbers({
  contracts,
  price,
  books,
}: {
  contracts: MatchedContract[] | null;
  price: number | null;
  books: typeof BOOKS;
}) {
  const [onOffer, setOnOffer] = useState<OnOffer | null>(null);
  useEffect(() => {
    const refresh = () => api.health().then((health) => setOnOffer(health.onOffer), () => setOnOffer(null));
    void refresh();
    const timer = setInterval(() => void refresh(), 15_000);
    return () => clearInterval(timer);
  }, []);
  const has = (...statuses: Array<MatchedContract['status']>) =>
    contracts?.filter(({ status }) => statuses.includes(status)).length ?? null;
  const offers = onOffer && Object.values(onOffer).reduce((sum, count) => sum + count, 0);
  const numbers = [
    { name: 'Offers you can take', value: offers },
    { name: 'BCH now, in dollars', value: price?.toFixed(2) ?? null },
    { name: 'Hedge contracts opened', value: has('funded', 'settlement_ready', 'settled') },
    { name: 'Hedge contracts paid out', value: has('settled') },
  ];
  return (
    <div className="card">
      <h3 style={{ marginTop: 0 }}>Right now</h3>
      <div className="stat-grid">
        {numbers.map(({ name, value }) => (
          <div key={name} className="stat-box">
            <div className="k">{name}</div>
            <div className="v mono">{value ?? '—'}</div>
          </div>
        ))}
      </div>
      {onOffer && (
        <p className="muted" style={{ margin: '12px 0 0', fontSize: '0.84rem' }}>
          On offer: {books.map(({ book, name }) => `${onOffer[book]} ${name}`).join(' · ')}
        </p>
      )}
    </div>
  );
}

export function LandingPage({
  oracles,
  contracts,
  hasOptions,
  hasOnchainOffers,
  network,
  testAddress,
  onNavigate,
  onOpenWallet,
}: LandingPageProps) {
  const isHere: Record<keyof OnOffer, boolean> = {
    auction: true,
    onchain: hasOnchainOffers,
    direct: true,
    options: hasOptions,
  };
  const openFeeds = oracles.filter((oracle) => oracle.openForNewContracts);
  const price = oracles.find((oracle) => oracle.unitCode === 'USD')?.latestTick?.humanPrice ?? null;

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
            liquidity-provider counterparty liability, and automatic
            settlement on the price of an outside oracle.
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
              onClick={() => onNavigate('market')}
            >
              See all prices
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

        <LiveNumbers contracts={contracts} price={price} books={BOOKS.filter(({ book }) => isHere[book])} />
      </section>

      {network === 'chipnet' && (
        <TestGuide
          hasOptions={hasOptions}
          hasOnchainOffers={hasOnchainOffers}
          testAddress={testAddress}
          onOpenWallet={onOpenWallet}
        />
      )}

      <section style={{ marginTop: 10 }}>
        <h2 style={{ marginBottom: 4 }}>Two contracts: with an oracle, and without one</h2>
        <p className="muted" style={{ marginTop: 4 }}>
          The <a href="#market">Market</a> page shows for how much you can sell or buy BCH on a later day with each of
          them, from the offers in our order book.
        </p>
        <div className="grid-2">
          <div className="card">
            <span className="tag tag-green">{network === 'mainnet' ? 'With real coins' : 'Works on chipnet'}</span>
            <h3>1. Hedge contract, settled by an oracle</h3>
            <p style={{ color: 'var(--text-muted)', fontSize: '0.92rem' }}>
              Both sides lock BCH. The price that an outside oracle signs
              decides the payout, and a price beyond a limit closes the
              contract early. OPTN does not run that oracle.
            </p>
            <button type="button" className="btn btn-sm btn-primary" onClick={() => onNavigate('auction')}>
              Try it
            </button>
          </div>
          <div className="card">
            <span className={`tag ${hasOptions ? 'tag-green' : 'tag-amber'}`}>
              {hasOptions ? 'Works on chipnet, not audited yet' : 'On chipnet only, until an audit'}
            </span>
            <h3>2. Option contract, no oracle</h3>
            <p style={{ color: 'var(--text-muted)', fontSize: '0.92rem' }}>
              The holder pays a premium for the right to swap BCH and
              stablecoins at a price fixed on the first day. No price enters
              the contract, so nothing can be liquidated. Whoever does nothing
              is normally paid out by our bot after the end.
            </p>
            <div style={{ display: 'flex', gap: 10, flexWrap: 'wrap' }}>
              {hasOptions && (
                <button type="button" className="btn btn-sm btn-primary" onClick={() => onNavigate('options')}>
                  Try it
                </button>
              )}
              <button type="button" className="btn btn-sm" onClick={() => onNavigate('docs')}>
                Compare the two
              </button>
            </div>
          </div>
        </div>
      </section>

      <section style={{ marginTop: 34 }}>
        <h2 style={{ marginBottom: 4 }}>Oracle prices</h2>
        <p style={{ color: 'var(--text-muted)', marginTop: 4 }}>
          A hedge contract settles on the price one of these outside oracles
          signs about once a minute. OPTN does not run them and cannot correct
          a price. {openFeeds.length} of {oracles.length} accept new contracts.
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
                href={fileOfPage('docs/archive/AnyHedge_Whitepaper.pdf')}
                target="_blank"
                rel="noreferrer"
              >
                Whitepaper PDF
              </a>
              <a
                className="btn btn-sm"
                href={fileOfPage('docs/archive/AnyHedge_Numerical_Analysis_Audit.pdf')}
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
