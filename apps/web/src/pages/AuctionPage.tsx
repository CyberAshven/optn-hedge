import { useCallback, useEffect, useMemo, useState } from 'react';
import type { BatchRecord, ContractSide, SeriesOrder, SeriesSummaryDto } from '../types';
import { api, type OracleWithTick } from '../api';
import { useCore } from '../core/useCore';
import { bestPremium, hedgePriceText, readHedgeWish, waitingText, wholeNumber } from '../market';
import { LOT_CURRENCY_UNITS, PRODUCTS, TENORS, formatBch, formatPremium } from '../products';
import { cancelOrder, placeOrder } from '../wallet/orderActions';
import { newestOrders, type LocalOrderRecord } from '../wallet/records';
import type { WalletStatus, WizardConnectWallet } from '../wallet/wizardConnect';

interface AuctionPageProps {
  /** What a link wants filled in. */
  wish: URLSearchParams;
  oracles: OracleWithTick[];
  wallet: WizardConnectWallet | null;
  walletStatus: WalletStatus;
  onOpenWallet: () => void;
  onOpenContract: (address: string) => void;
}

/** Why the server took an order out of the book. */
const REASONS: Record<string, string> = {
  fundingDefault: 'You did not send your coins in time.',
  selfTrade: 'It would have traded with another order of yours.',
};

export function AuctionPage({ wish, oracles, wallet, walletStatus, onOpenWallet, onOpenContract }: AuctionPageProps) {
  const wished = readHedgeWish(wish);
  const [series, setSeries] = useState<SeriesSummaryDto[]>([]);
  const [unavailable, setUnavailable] = useState<string | null>(null);
  const [product, setProduct] = useState('HEDGE');
  const [tenor, setTenor] = useState(wished.tenor);
  const [side, setSide] = useState<ContractSide>(wished.side);
  const [lots, setLots] = useState(wished.lots);
  // As somebody typed it. Nothing until the page knows the best price of the other side.
  const [premium, setPremium] = useState(wished.premiumBps === null ? null : `${wished.premiumBps}`);
  const [required, setRequired] = useState<bigint | null>(null);
  const [batches, setBatches] = useState<BatchRecord[]>([]);
  const [records, setRecords] = useState<LocalOrderRecord[]>(newestOrders);
  const [orders, setOrders] = useState<Record<string, SeriesOrder>>({});
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ kind: 'error' | 'success' | 'info'; text: string } | null>(null);

  const unitCode = series[0]?.unitCode ?? 'USD';
  const seriesId = `${unitCode}-${product}-${tenor}`;
  const current = series.find((s) => s.id === seriesId);
  const productInfo = PRODUCTS.find((p) => p.id === product)!;
  const { core } = useCore();
  const deal = side === 'short' ? 'sell' : 'buy';
  const tick = oracles.find((oracle) => oracle.unitCode === unitCode)?.latestTick;
  const limitPremiumBps = wholeNumber(premium ?? '');
  const price = core && tick && limitPremiumBps !== null && hedgePriceText(core, tick, deal, limitPremiumBps);
  const theirs = side === 'short' ? current?.longLevels : current?.shortLevels;
  const waiting = theirs && limitPremiumBps !== null && waitingText(side, lots, limitPremiumBps, theirs);

  const refresh = useCallback(async () => {
    try {
      const res = await api.getSeries();
      setSeries(res.series);
      setUnavailable(null);
    } catch (err) {
      setUnavailable(err instanceof Error ? err.message : 'The auction is unavailable.');
    }
    const mine = newestOrders();
    const fetched = await Promise.all(
      mine.map(({ orderId }) => api.getOrder(orderId).then((r) => r.order, () => null)),
    );
    setOrders(Object.fromEntries(fetched.filter((o): o is SeriesOrder => o !== null).map((o) => [o.id, o])));
  }, []);

  useEffect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), 10_000);
    return () => clearInterval(timer);
  }, [refresh]);

  // Once. After that the price in the form changes only when somebody changes it.
  useEffect(() => {
    if (premium === null && theirs) setPremium(`${bestPremium(side, theirs) ?? 0}`);
  }, [premium, side, theirs]);

  useEffect(() => {
    api
      .getTrades(seriesId, 8)
      .then((r) => setBatches(r.batches))
      .catch(() => setBatches([]));
  }, [seriesId, series]);

  useEffect(() => {
    if (!Number.isInteger(lots) || lots < 1 || limitPremiumBps === null) {
      setRequired(null);
      return;
    }
    const handle = setTimeout(() => {
      api
        .requiredFunds(seriesId, side, lots, limitPremiumBps)
        .then((r) => setRequired(BigInt(r.satoshis)))
        .catch(() => setRequired(null));
    }, 300);
    return () => clearTimeout(handle);
  }, [seriesId, side, lots, limitPremiumBps]);

  const myOrders = useMemo(() => records.map((record) => ({ record, order: orders[record.orderId] })), [records, orders]);

  const run = async (action: () => Promise<string>) => {
    setBusy(true);
    setMessage({ kind: 'info', text: 'Check your wallet and approve the request there.' });
    try {
      const text = await action();
      setMessage({ kind: 'success', text });
    } catch (err) {
      setMessage({ kind: 'error', text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
      setRecords(newestOrders());
      void refresh();
    }
  };

  /** Another book has another best price. */
  const choose = (change: () => void) => {
    change();
    setPremium(null);
  };

  const connected = walletStatus.state === 'connected' && wallet !== null;

  if (unavailable && series.length === 0) {
    return (
      <div className="card">
        <h2 style={{ marginTop: 0 }}>Auction</h2>
        <div className="alert alert-error">{unavailable}</div>
      </div>
    );
  }

  return (
    <div>
      <h2 style={{ marginTop: 0 }}>Auction</h2>
      <p style={{ color: 'var(--text-muted)', marginTop: 0 }}>
        Orders are matched once per oracle price update. Everyone matched in a round gets the same premium,
        and every match becomes its own contract started at the next oracle price.
      </p>
      {unavailable && <div className="alert alert-error">{unavailable}</div>}

      <div className="grid-trade">
        <div className="card">
          <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
            {PRODUCTS.map((p) => (
              <button
                key={p.id}
                type="button"
                className={`btn btn-sm ${product === p.id ? 'btn-primary' : ''}`}
                onClick={() => choose(() => setProduct(p.id))}
              >
                {p.label}
              </button>
            ))}
          </div>
          <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', marginTop: 8 }}>
            {TENORS.map((t) => (
              <button
                key={t}
                type="button"
                className={`btn btn-sm ${tenor === t ? 'btn-primary' : ''}`}
                onClick={() => choose(() => setTenor(t))}
              >
                {t}
              </button>
            ))}
          </div>

          <h3 style={{ marginBottom: 6 }}>{seriesId}</h3>
          <div style={{ color: 'var(--text-muted)', fontSize: '0.85rem' }}>
            Last premium: <strong className="mono">{formatPremium(current?.lastClearingPremiumBps ?? null)}</strong>
            {' · '}1 lot = {current?.lotCurrencyUnits ?? LOT_CURRENCY_UNITS} {unitCode}
          </div>

          <div className="grid-2" style={{ marginTop: 12 }}>
            <div>
              <h4 style={{ margin: '0 0 6px' }}>{productInfo.short} bids</h4>
              {(current?.shortLevels ?? []).length === 0 && <div style={{ color: 'var(--text-muted)' }}>None</div>}
              {(current?.shortLevels ?? []).map((level) => (
                <div key={level.premiumBps} className="mono" style={{ display: 'flex', justifyContent: 'space-between' }}>
                  <span>{formatPremium(level.premiumBps)}</span>
                  <span>{level.lots} lots</span>
                </div>
              ))}
            </div>
            <div>
              <h4 style={{ margin: '0 0 6px' }}>{productInfo.long} asks</h4>
              {(current?.longLevels ?? []).length === 0 && <div style={{ color: 'var(--text-muted)' }}>None</div>}
              {(current?.longLevels ?? []).map((level) => (
                <div key={level.premiumBps} className="mono" style={{ display: 'flex', justifyContent: 'space-between' }}>
                  <span>{formatPremium(level.premiumBps)}</span>
                  <span>{level.lots} lots</span>
                </div>
              ))}
            </div>
          </div>

          <h4 style={{ margin: '16px 0 6px' }}>Last trades</h4>
          {batches.length === 0 && <div style={{ color: 'var(--text-muted)' }}>None yet.</div>}
          {batches.map((batch) => (
            <div key={batch.id} className="mono" style={{ fontSize: '0.8rem', display: 'flex', justifyContent: 'space-between', gap: 8 }}>
              <span>{new Date(batch.clearedAtMs).toLocaleString([], { dateStyle: 'short', timeStyle: 'short' })}</span>
              <span>{formatPremium(batch.result.clearingPremiumBps)}</span>
              <span>
                {batch.result.matchedLots} {batch.result.matchedLots === 1 ? 'lot' : 'lots'}
              </span>
              <span title={batch.result.inputHash}>{batch.result.inputHash.slice(0, 10)}…</span>
            </div>
          ))}
        </div>

        <div className="card">
          <h3 style={{ marginTop: 0 }}>Place an order</h3>
          <div className="field">
            <label>Side</label>
            <div style={{ display: 'flex', gap: 6 }}>
              <button
                type="button"
                className={`btn btn-sm ${side === 'short' ? 'btn-primary' : ''}`}
                onClick={() => choose(() => setSide('short'))}
              >
                {productInfo.short}
              </button>
              <button
                type="button"
                className={`btn btn-sm ${side === 'long' ? 'btn-primary' : ''}`}
                onClick={() => choose(() => setSide('long'))}
              >
                {productInfo.long}
              </button>
            </div>
          </div>
          <div className="grid-2">
            <div className="field">
              <label htmlFor="auction-lots">Lots</label>
              <input
                id="auction-lots"
                className="input mono"
                type="number"
                min={1}
                value={lots}
                onChange={(e) => setLots(Number.parseInt(e.target.value, 10) || 0)}
              />
            </div>
            <div className="field">
              <label htmlFor="auction-premium">
                {side === 'short' ? 'Most premium you pay (bps)' : 'Least premium you accept (bps)'}
              </label>
              <input
                id="auction-premium"
                className="input mono"
                type="number"
                value={premium ?? ''}
                onChange={(e) => setPremium(e.target.value)}
              />
            </div>
          </div>
          <p style={{ color: 'var(--text-muted)', fontSize: '0.8rem', margin: '4px 0 0' }}>
            Premium is a share of the contract value, paid at funding. Positive: the short side pays the long
            side. Negative: the long side pays. 100 bps = 1%.
          </p>
          <div style={{ marginTop: 10, fontSize: '0.88rem' }}>
            Size: <strong>{lots * (current?.lotCurrencyUnits ?? LOT_CURRENCY_UNITS)} {unitCode}</strong>
            {required !== null && (
              <>
                {' · '}coins needed: <strong className="mono">{formatBch(required)}</strong>
              </>
            )}
            {tick && price && (
              <div className="muted">
                At the price of now, {tick.humanPrice.toFixed(2)}, you {deal} BCH at{' '}
                <span className="mono">{price}</span> or better.
              </div>
            )}
          </div>

          {waiting && <div className="alert alert-info">{waiting}</div>}
          {message && <div className={`alert alert-${message.kind}`}>{message.text}</div>}

          {connected ? (
            <button
              type="button"
              className="btn btn-primary"
              style={{ marginTop: 12 }}
              disabled={busy || lots < 1 || limitPremiumBps === null}
              onClick={() =>
                void run(async () => {
                  const order = await placeOrder(wallet!, { seriesId, side, lots, limitPremiumBps: limitPremiumBps! });
                  return `Order ${order.id} is in the book. It is matched at the next oracle price.`;
                })
              }
            >
              Sign and place order
            </button>
          ) : (
            <button type="button" className="btn btn-primary" style={{ marginTop: 12 }} onClick={onOpenWallet}>
              Connect a wallet to trade
            </button>
          )}

          <h3 style={{ marginBottom: 6 }}>My orders</h3>
          {myOrders.length === 0 && <div style={{ color: 'var(--text-muted)' }}>No orders from this browser.</div>}
          {myOrders.map(({ record, order }) => (
            <div key={record.orderId} className="card-subtle" style={{ marginTop: 8 }}>
              <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
                <span className="mono">
                  {record.seriesId} · {record.side} · {order ? `${order.filledLots}/${order.lots}` : '?'} lots
                </span>
                <span className="tag tag-sky">{order?.status ?? 'unknown'}</span>
              </div>
              {order?.rejectReason && (
                <div style={{ color: 'var(--text-muted)', fontSize: '0.8rem' }}>
                  {REASONS[order.rejectReason] ?? `Reason: ${order.rejectReason}`}
                </div>
              )}
              {order?.contractAddresses.map((address) => (
                <div key={address} style={{ marginTop: 6, fontSize: '0.8rem' }}>
                  Matched. Both sides have to fund a new contract soon, or it is cancelled.{' '}
                  <button type="button" className="btn btn-sm btn-primary" onClick={() => onOpenContract(address)}>
                    Open the contract
                  </button>
                </div>
              ))}
              {order?.status === 'open' && connected && (
                <button
                  type="button"
                  className="btn btn-sm btn-danger"
                  style={{ marginTop: 6 }}
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      await cancelOrder(wallet!, record);
                      return `Order ${record.orderId} cancelled.`;
                    })
                  }
                >
                  Cancel
                </button>
              )}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
