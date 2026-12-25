import { useEffect, useMemo, useState } from 'react';
import { ServerAway, api } from '../api';
import { MarkKey, RangeChart } from '../components/RangeChart';
import { agoText, hedgeRows, optionRows, scaleFor, spreadText, type Cell, type Row } from '../market';
import { bchText } from '../options';
import { SERVER } from '../server';
import type { MarketSummary } from '../types';

/** The two contracts, and what a price means in each. */
const CONTRACTS = {
  hedges: {
    title: 'With an oracle',
    promise: 'Exactly this price at the end, or sooner if BCH falls to half. An outside oracle signs what BCH is worth.',
  },
  options: {
    title: 'Without an oracle',
    promise: 'This price or a better one. You pay a premium once, and you never have to trade.',
  },
} as const;

/** The best prices of the order book for every end date. They are only shown: no contract settles on them. */
export function MarketPage({ hasOptions }: { hasOptions: boolean }) {
  const [market, setMarket] = useState<MarketSummary | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    const refresh = async () => {
      try {
        setMarket(await api.getMarket());
        setProblem(null);
      } catch (error) {
        // The page says at the top when the server is gone.
        setProblem(error instanceof ServerAway ? null : String(error instanceof Error ? error.message : error));
      }
    };
    void refresh();
    const timer = setInterval(() => void refresh(), 10_000);
    return () => clearInterval(timer);
  }, []);

  const groups = useMemo(() => {
    if (!market) return [];
    const hedges = { ...CONTRACTS.hedges, rows: hedgeRows(market) };
    return hasOptions ? [hedges, { ...CONTRACTS.options, rows: optionRows(market) }] : [hedges];
  }, [market, hasOptions]);

  const now = market?.oracle?.price ?? market?.chainlink?.price ?? null;
  const cells = groups.flatMap(({ rows }) => rows.flatMap(({ sell, buy }) => [sell, buy]));
  const prices = [now, ...cells.map((cell) => cell?.price ?? null)].filter((price) => price !== null);
  const paused = market?.hedges.find((hedge) => hedge.paused)?.paused;

  return (
    <div>
      <h2 style={{ marginTop: 0, marginBottom: 6 }}>Market</h2>
      <p className="muted" style={{ marginTop: 0 }}>
        For how much you can sell or buy BCH on a later day, if you agree on it today. These are the best offers in our
        order book, in dollars for one BCH. Click a price to trade it.
      </p>
      {market?.network === 'chipnet' && (
        <div className="alert alert-info">
          These offers are for test coins on chipnet, and most of them come from a bot. They show how the market works,
          not what BCH is worth.
        </div>
      )}
      {problem && <div className="alert alert-error">{problem}</div>}
      {paused && <div className="alert alert-error">No contract with an oracle can start right now: {paused}</div>}

      {market && (
        <>
          <PriceNow market={market} />
          {prices.length > 0 && (
            <div className="card" style={{ marginTop: 20 }}>
              <Legend now={now} />
              <div className="range-charts">
                {groups.map(({ title, rows }) => (
                  <div key={title}>
                    <h3>{title}</h3>
                    {rows.length === 0 ? (
                      <p className="muted">Nothing is on offer.</p>
                    ) : (
                      <RangeChart title={title} rows={rows} scale={scaleFor(prices)} now={now} />
                    )}
                  </div>
                ))}
              </div>
            </div>
          )}
          <div className="card table-wrap" style={{ marginTop: 20 }}>
            <table className="market-table stacked">
              <thead>
                <tr>
                  <th>Ends</th>
                  <th>Sell BCH at</th>
                  <th>Buy BCH at</th>
                  <th>Spread</th>
                  <th>Middle</th>
                  <th>Last trade</th>
                </tr>
              </thead>
              {groups.map(({ title, promise, rows }) => (
                <tbody key={title}>
                  <tr>
                    <th colSpan={6} scope="rowgroup">
                      <strong>{title}</strong> {promise}
                    </th>
                  </tr>
                  {rows.length === 0 && (
                    <tr>
                      <td colSpan={6} className="muted">
                        Nothing is on offer.
                      </td>
                    </tr>
                  )}
                  {rows.map((row) => (
                    <MarketRow key={row.key} row={row} now={market.asOfMs} />
                  ))}
                </tbody>
              ))}
            </table>
          </div>
        </>
      )}

      <div className="grid-2" style={{ marginTop: 20 }}>
        <div className="card">
          <h3 style={{ marginTop: 0 }}>Only to look at</h3>
          <p className="muted">
            No contract settles on these prices, and none is liquidated by them. The contract with an oracle goes by the
            price of the oracle, and the contract without one never sees a price. While the order book is small, one
            person can move these numbers with little money. A side that nobody offers stays empty.
          </p>
          <p className="muted" style={{ marginBottom: 0 }}>
            They have the premium in them, but not the miner fee and not the OPTN fee of the contract with an oracle.
          </p>
        </div>
        <div className="card">
          <h3 style={{ marginTop: 0 }}>For your own page or bot</h3>
          <p className="muted">The same numbers, without a key and for every website:</p>
          <a
            className="mono"
            href={`${SERVER}/api/v1/market`}
            target="_blank"
            rel="noreferrer"
            style={{ wordBreak: 'break-all' }}
          >
            {SERVER ? '' : window.location.origin}/api/v1/market
          </a>
          <p className="muted" style={{ marginBottom: 0 }}>
            Please do not pay anybody by them, because one person can move them.
          </p>
        </div>
      </div>
    </div>
  );
}

function PriceNow({ market: { oracle, chainlink, asOfMs } }: { market: MarketSummary }) {
  const sources = [
    { name: 'BCH now, signed by the oracle', at: oracle },
    {
      name: `Chainlink${chainlink?.way === 'bitcoin-cash' ? ' on Bitcoin Cash' : ''}, to check the oracle`,
      at: chainlink,
    },
  ];
  return (
    <div className="stat-grid" style={{ marginTop: 14, maxWidth: 560 }}>
      {sources.map(({ name, at }) => (
        <div key={name} className="stat-box">
          <div className="k">{name}</div>
          <div className="v mono">{at ? at.price.toFixed(2) : 'No price'}</div>
          {at && <div className="k">{agoText(asOfMs - at.atMs)}</div>}
        </div>
      ))}
    </div>
  );
}

function Legend({ now }: { now: number | null }) {
  return (
    <div className="legend">
      <span>
        <MarkKey side="buy" />
        Buy BCH at
      </span>
      <span>
        <MarkKey side="sell" />
        Sell BCH at
      </span>
      {now !== null && (
        <span>
          <svg width={24} height={12} aria-hidden="true">
            <line className="now" x1={0} x2={24} y1={6} y2={6} />
          </svg>
          BCH now, {now.toFixed(2)}
        </span>
      )}
    </div>
  );
}

function MarketRow({ row, now }: { row: Row; now: number }) {
  const { label, sell, buy, middle, last } = row;
  return (
    <tr>
      <td>{label}</td>
      <PriceCell cell={sell} name="Sell BCH at" date={label} />
      <PriceCell cell={buy} name="Buy BCH at" date={label} />
      <td className={`mono ${middle === null ? 'is-empty' : ''}`} data-label="Spread">
        {spreadText(row)}
      </td>
      <td className={`mono ${middle === null ? 'is-empty' : ''}`} data-label="Middle">
        {middle === null ? '—' : middle.toFixed(2)}
      </td>
      <td className={last ? '' : 'is-empty'} data-label="Last trade">
        {last ? (
          <>
            <span className="mono">{last.text}</span>
            <small>{agoText(now - last.atMs)}</small>
          </>
        ) : (
          '—'
        )}
      </td>
    </tr>
  );
}

function PriceCell({ cell, name, date }: { cell: Cell | null; name: string; date: string }) {
  if (!cell) {
    return (
      <td className="muted" data-label={name}>
        No offer
      </td>
    );
  }
  return (
    <td data-label={name}>
      <a href={cell.link} aria-label={`${date}: ${name} ${cell.price.toFixed(2)}`}>
        <span className="mono">{cell.price.toFixed(2)}</span>
        <small>up to {bchText(cell.satoshis - (cell.satoshis % 10_000n))}</small>
      </a>
    </td>
  );
}
