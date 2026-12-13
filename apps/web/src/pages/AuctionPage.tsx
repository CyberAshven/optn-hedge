import { useCallback, useEffect, useMemo, useState } from 'react';
import type { BatchRecord, ContractSide, SeriesOrder, SeriesSummaryDto } from '@optn-hedge/shared';
import { api } from '../api';
import {
  cancelOrder,
  loadOrderRecords,
  placeOrder,
  type LocalOrderRecord,
} from '../wallet/walletActions';
import type { WalletStatus, WizardConnectWallet } from '../wallet/wizardConnect';

interface AuctionPageProps {
  wallet: WizardConnectWallet | null;
  walletStatus: WalletStatus;
  onOpenWallet: () => void;
}

const PRODUCTS: Array<{ id: string; label: string; short: string; long: string }> = [
  { id: 'HEDGE', label: 'Hedge', short: 'Hedge (lock value)', long: 'Long 2x (takes the risk)' },
  { id: 'LONG_2X', label: 'Long 2x', short: 'Short side', long: 'Long 2x' },
  { id: 'LONG_4X', label: 'Long 4x', short: 'Short side', long: 'Long 4x' },
  { id: 'SHORT_2X', label: 'Short 2x', short: 'Short 2x', long: 'Long side' },
];
const TENORS = ['1D', '7D', '30D', '90D'];

function formatBch(sats: bigint): string {
  return `${(Number(sats) / 1e8).toFixed(6)} BCH`;
}

function formatPremium(bps: number | null): string {
  if (bps === null) return '—';
  return `${bps > 0 ? '+' : ''}${(bps / 100).toFixed(2)}%`;
}

export function AuctionPage({ wallet, walletStatus, onOpenWallet }: AuctionPageProps) {
  const [series, setSeries] = useState<SeriesSummaryDto[]>([]);
  const [unavailable, setUnavailable] = useState<string | null>(null);
  const [product, setProduct] = useState('HEDGE');
  const [tenor, setTenor] = useState('7D');
  const [side, setSide] = useState<ContractSide>('short');
  const [lots, setLots] = useState(10);
  const [limitPremiumBps, setLimitPremiumBps] = useState(0);
  const [required, setRequired] = useState<bigint | null>(null);
  const [batches, setBatches] = useState<BatchRecord[]>([]);
  const [records, setRecords] = useState<Record<string, LocalOrderRecord>>(() => loadOrderRecords());
  const [orders, setOrders] = useState<Record<string, SeriesOrder>>({});
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ kind: 'error' | 'success' | 'info'; text: string } | null>(null);

  const unitCode = series[0]?.unitCode ?? 'USD';
  const seriesId = `${unitCode}-${product}-${tenor}`;
  const current = series.find((s) => s.id === seriesId);
  const productInfo = PRODUCTS.find((p) => p.id === product)!;

  const refresh = useCallback(async () => {
    try {
      const res = await api.getSeries();
      setSeries(res.series);
      setUnavailable(null);
    } catch (err) {
      setUnavailable(err instanceof Error ? err.message : 'The auction is unavailable.');
    }
    const mine = Object.keys(loadOrderRecords());
    const fetched = await Promise.all(mine.map((id) => api.getOrder(id).then((r) => r.order).catch(() => null)));
    setOrders(Object.fromEntries(fetched.filter((o): o is SeriesOrder => o !== null).map((o) => [o.id, o])));
  }, []);

  useEffect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), 10_000);
    return () => clearInterval(timer);
  }, [refresh]);

  useEffect(() => {
    api
      .getBatches(seriesId, 8)
      .then((r) => setBatches(r.batches))
      .catch(() => setBatches([]));
  }, [seriesId, series]);

  useEffect(() => {
    if (!Number.isInteger(lots) || lots < 1) {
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

  const myOrders = useMemo(
    () =>
      Object.values(records)
        .sort((a, b) => b.placedAtMs - a.placedAtMs)
        .map((record) => ({ record, order: orders[record.orderId] })),
    [records, orders],
  );

  const run = async (action: () => Promise<string>) => {
    setBusy(true);
    setMessage({ kind: 'info', text: 'Check your wallet and approve the request there.' });
    try {
      const text = await action();
      setMessage({ kind: 'success', text });
      setRecords(loadOrderRecords());
      await refresh();
    } catch (err) {
      setMessage({ kind: 'error', text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const connected = walletStatus.state === 'connected' && wallet !== null;

  if (unavailable) {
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

      <div className="grid-trade">
        <div className="card">
          <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
            {PRODUCTS.map((p) => (
              <button
                key={p.id}
                type="button"
                className={`btn btn-sm ${product === p.id ? 'btn-primary' : ''}`}
                onClick={() => setProduct(p.id)}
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
                onClick={() => setTenor(t)}
              >
                {t}
              </button>
            ))}
          </div>

          <h3 style={{ marginBottom: 6 }}>{seriesId}</h3>
          <div style={{ color: 'var(--text-muted)', fontSize: '0.85rem' }}>
            Last premium: <strong className="mono">{formatPremium(current?.lastClearingPremiumBps ?? null)}</strong>
            {' · '}1 lot = {current?.lotCurrencyUnits ?? 10} {unitCode}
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

          <h4 style={{ margin: '16px 0 6px' }}>Recent rounds</h4>
          {batches.length === 0 && <div style={{ color: 'var(--text-muted)' }}>No matches yet.</div>}
          {batches.map((batch) => (
            <div key={batch.id} className="mono" style={{ fontSize: '0.8rem', display: 'flex', justifyContent: 'space-between', gap: 8 }}>
              <span>{new Date(batch.clearedAtMs).toLocaleTimeString()}</span>
              <span>{formatPremium(batch.result.clearingPremiumBps)}</span>
              <span>{batch.result.matchedLots} lots</span>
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
                onClick={() => setSide('short')}
              >
                {productInfo.short}
              </button>
              <button
                type="button"
                className={`btn btn-sm ${side === 'long' ? 'btn-primary' : ''}`}
                onClick={() => setSide('long')}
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
                value={limitPremiumBps}
                onChange={(e) => setLimitPremiumBps(Number.parseInt(e.target.value, 10) || 0)}
              />
            </div>
          </div>
          <p style={{ color: 'var(--text-muted)', fontSize: '0.8rem', margin: '4px 0 0' }}>
            Premium is a share of the contract value, paid at funding. Positive: the short side pays the long
            side. Negative: the long side pays. 100 bps = 1%.
          </p>
          <div style={{ marginTop: 10, fontSize: '0.88rem' }}>
            Size: <strong>{lots * (current?.lotCurrencyUnits ?? 10)} {unitCode}</strong>
            {required !== null && (
              <>
                {' · '}coins needed: <strong className="mono">{formatBch(required)}</strong>
              </>
            )}
          </div>

          {message && <div className={`alert alert-${message.kind}`}>{message.text}</div>}

          {connected ? (
            <button
              type="button"
              className="btn btn-primary"
              style={{ marginTop: 12 }}
              disabled={busy || lots < 1}
              onClick={() =>
                void run(async () => {
                  const order = await placeOrder(wallet!, { seriesId, side, lots, limitPremiumBps });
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
                <div style={{ color: 'var(--text-muted)', fontSize: '0.8rem' }}>Reason: {order.rejectReason}</div>
              )}
              {order?.contractAddresses.length ? (
                <div style={{ fontSize: '0.8rem' }}>
                  {order.contractAddresses.length} contract(s); fund them on the Contracts tab.
                </div>
              ) : null}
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
