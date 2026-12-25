import type { OracleRelayStatusDto } from '../types';
import type { OracleWithTick } from '../api';
import { fileOfPage } from '../server';

interface DocsPageProps {
  oracles: OracleWithTick[];
  oracleStatus: OracleRelayStatusDto | null;
}

/** Question, hedge contract, option contract. The long version is docs/contracts.md. */
const CONTRACTS = [
  ['Status', 'Works on chipnet', 'Works on chipnet with a free test dollar. No outside audit yet'],
  ['Oracle', 'Yes. One signed price decides the payout', 'None. The contract never sees a price'],
  [
    'Made for',
    'Keeping the dollar value of BCH, or trading it with leverage',
    'The right to sell or buy BCH at a fixed price, or a premium for giving that right',
  ],
  [
    'Who locks coins',
    'Both sides lock BCH',
    'Only the writer: BCH, or a stablecoin token. The holder pays a premium once',
  ],
  ['Liquidation', 'Yes, when the price crosses a limit', 'None'],
  [
    'At the end',
    'Anybody can send the signed price to the contract, which pays both sides',
    'Anybody can do the swap for the holder within 12 hours, and has to pay them a share that starts at everything. We run a bot for it',
  ],
  [
    'The most you can lose',
    'Everything you locked',
    'Holder: the premium. Writer: what the swap costs compared with the market',
  ],
  [
    'Oracle signs a wrong price',
    'The payout is wrong and nobody can correct it',
    'The contract does not change. Our bot goes by the same price, so use your right yourself before the end',
  ],
  [
    'Oracle goes silent',
    'Coins stay locked until both sides sign an early close',
    'The contract does not change. Our bot waits for a price, so use your right yourself before the end',
  ],
  ['What you rely on', 'The oracle', 'The issuer of the stablecoin token'],
];

export function DocsPage({ oracles, oracleStatus }: DocsPageProps) {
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
            href={fileOfPage('docs/archive/AnyHedge_Whitepaper.pdf')}
            target="_blank"
            rel="noreferrer"
          >
            Download AnyHedge Whitepaper (PDF)
          </a>
          <a
            className="btn"
            href={fileOfPage('docs/archive/AnyHedge_Numerical_Analysis_Audit.pdf')}
            target="_blank"
            rel="noreferrer"
          >
            Download Numerical Analysis Audit (PDF)
          </a>
        </div>
      </div>

      <div className="card">
        <h3 style={{ marginTop: 0 }}>Two contracts: with an oracle, and without one</h3>
        <p style={{ color: 'var(--text-muted)', lineHeight: 1.6 }}>
          A dollar payout needs somebody to say what BCH is worth. The hedge contract trusts an outside oracle
          for that. The option contract avoids the question: the two sides swap the coins themselves. The order
          book only brings traders together. It never decides a payout and never starts a liquidation. The{' '}
          <a href="#market">Market</a> page shows what its offers say BCH costs on a later day, and that is all these
          prices are for.
        </p>
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th />
                <th>1. Hedge contract</th>
                <th>2. Option contract</th>
              </tr>
            </thead>
            <tbody>
              {CONTRACTS.map(([question, hedge, option]) => (
                <tr key={question}>
                  <td>
                    <strong>{question}</strong>
                  </td>
                  <td>{hedge}</td>
                  <td>{option}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      <div className="card">
        <h3 style={{ marginTop: 0 }}>Two ways to open a hedge contract</h3>
        <ul style={{ margin: 0, paddingLeft: 20, lineHeight: 1.6 }}>
          <li>
            <strong>Batch auction:</strong> placing an order costs nothing. After a match both traders
            sign one funding transaction.
          </li>
          <li>
            <strong>On-chain offers:</strong> you lock coins once with the terms you accept, and anyone
            can fill them. No second signature. Cancel at any time; an expired offer is sent back to you.
          </li>
        </ul>
      </div>

      <div className="card">
        <h3 style={{ marginTop: 0 }}>Know the risks</h3>
        <ul style={{ margin: 0, paddingLeft: 20, lineHeight: 1.6 }}>
          <li>Leveraged positions can lose all of their collateral when a liquidation price is reached.</li>
          <li>
            Hedge contracts settle on the price signed by the oracle shown below. OPTN does not run that
            oracle and cannot correct or refund a wrong price.
          </li>
          <li>
            An on-chain offer is a limit order. It can be filled at any oracle price signed inside its time
            window and price range, so keep both narrow.
          </li>
          <li>
            The on-chain offer contract and the option contract are new and have not had an outside audit. Start small.
          </li>
          <li>
            An option that nobody has settled 12 hours after its end goes back to its writer. If a lot is at stake, use
            your right yourself before the end instead of waiting for a bot.
          </li>
          <li>
            Nobody can reverse a transaction. Save the contract file from the Contracts page: with it, the
            open-source settle tool pays out the contract even when this site is gone.
          </li>
        </ul>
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
              Prices read from:{' '}
              {oracleStatus.activeSource === 'primary'
                ? 'first relay'
                : oracleStatus.activeSource === 'fallback'
                  ? 'fallback relay'
                  : 'connecting'}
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
