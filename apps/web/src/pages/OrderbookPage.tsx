import { useState } from 'react';
import type { EnrichedP2POffer, MatchedContract } from '../types';
import { api, type OracleWithTick } from '../api';
import { takeOffer, type Trader } from '../wallet/directActions';

const lasts = (seconds: number): string =>
  seconds < 2 * 86_400 ? `${+(seconds / 3_600).toFixed(1)} hours` : `${+(seconds / 86_400).toFixed(1)} days`;

interface OrderbookPageProps {
  hasOnchainOffers: boolean;
  oracles: OracleWithTick[];
  offers: EnrichedP2POffer[];
  cancelTokens: Record<string, string>;
  /** Whoever trades here, once there is a wallet or an address. */
  trader: Trader | null;
  onOpenWallet: () => void;
  onRefresh: () => void;
  onOfferCancelled: (offerId: string) => void;
  onContractMatched: (contract: MatchedContract) => void;
}

export function OrderbookPage({
  hasOnchainOffers,
  oracles,
  offers,
  cancelTokens,
  trader,
  onOpenWallet,
  onRefresh,
  onOfferCancelled,
  onContractMatched,
}: OrderbookPageProps) {
  const [filterOracle, setFilterOracle] = useState('');
  const [filterTakerSide, setFilterTakerSide] = useState('');
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const visibleOffers = offers.filter((o) => {
    if (
      filterOracle &&
      o.oraclePublicKey.toLowerCase() !== filterOracle.toLowerCase()
    ) {
      return false;
    }
    if (filterTakerSide && o.takerSide !== filterTakerSide) return false;
    return true;
  });

  const handleTake = async (offer: EnrichedP2POffer) => {
    if (!trader) {
      onOpenWallet();
      return;
    }
    const oracle = oracles.find(({ publicKey }) => publicKey === offer.oraclePublicKey);
    if (!oracle) return;
    setBusyId(offer.id);
    setError(null);
    try {
      onContractMatched(await takeOffer(trader, offer, oracle));
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Take offer failed');
    } finally {
      setBusyId(null);
    }
  };

  const handleCancel = async (offerId: string) => {
    const token = cancelTokens[offerId];
    if (!token) return;
    setBusyId(offerId);
    setError(null);
    try {
      await api.cancelOffer(offerId, token);
      onOfferCancelled(offerId);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Cancel failed');
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          gap: 12,
          flexWrap: 'wrap',
          marginBottom: 16,
        }}
      >
        <div>
          <h2 style={{ margin: 0 }}>Orderbook</h2>
          <p style={{ color: 'var(--text-muted)', margin: '4px 0 0' }}>
            Offers with free terms. More are in the <a href="#auction">auction</a>
            {hasOnchainOffers && (
              <>
                {' '}
                and <a href="#offers">on the chain</a>
              </>
            )}
            .
          </p>
        </div>

        <div style={{ display: 'flex', gap: 10, flexWrap: 'wrap' }}>
          <select
            className="select"
            style={{ width: 'auto' }}
            value={filterOracle}
            onChange={(e) => setFilterOracle(e.target.value)}
          >
            <option value="">All assets</option>
            {oracles.map((o) => (
              <option key={o.publicKey} value={o.publicKey}>
                {o.pairLabel}
              </option>
            ))}
          </select>

          <select
            className="select"
            style={{ width: 'auto' }}
            value={filterTakerSide}
            onChange={(e) => setFilterTakerSide(e.target.value)}
          >
            <option value="">Any Taker Side</option>
            <option value="long">Take LONG</option>
            <option value="short">Take SHORT</option>
          </select>

          <button type="button" className="btn btn-sm" onClick={onRefresh}>
            Refresh
          </button>
        </div>
      </div>

      {error && <div className="alert alert-error">{error}</div>}

      <div className="card">
        {visibleOffers.length === 0 ? (
          <p style={{ color: 'var(--text-muted)', margin: 0 }}>
            {offers.length > 0 ? 'No offer fits this selection.' : 'There are no offers right now.'} You can make one on
            the <a href="#trade">Trade</a> page.
          </p>
        ) : (
          <div className="table-wrap">
            <table className="stacked">
              <thead>
                <tr>
                  <th>Offer</th>
                  <th>Pair</th>
                  <th>Mode</th>
                  <th>Taker Side</th>
                  <th>Est. Taker Collateral</th>
                  <th>Liq Bounds</th>
                  <th>Duration</th>
                  <th>Premium</th>
                  <th>Settlement Fee</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody>
                {visibleOffers.map((o) => (
                  <tr key={o.id}>
                    <td className="mono">{o.id}</td>
                    <td data-label="Pair">
                      <strong>{o.unitCode} / BCH</strong>
                    </td>
                    <td data-label="Mode">{o.mode.toUpperCase()}</td>
                    <td data-label="Taker side">
                      <span
                        className={`tag ${o.takerSide === 'long' ? 'tag-green' : 'tag-red'}`}
                      >
                        {o.takerSide.toUpperCase()}
                      </span>
                    </td>
                    <td className="mono" data-label="Est. taker collateral">
                      {o.estimatedTakerInputSatoshis === null
                        ? '—'
                        : `${(Number(o.estimatedTakerInputSatoshis) / 1e8).toFixed(5)} BCH`}
                    </td>
                    <td className="mono" data-label="Liq bounds">
                      {o.lowLiquidationPriceMultiplier}x –{' '}
                      {o.highLiquidationPriceMultiplier}x
                    </td>
                    <td className="mono" data-label="Duration">
                      {lasts(o.durationInSeconds)}
                    </td>
                    <td className="mono" data-label="Premium">
                      {o.makerPremiumBps >= 0
                        ? `+${o.makerPremiumBps}`
                        : o.makerPremiumBps}{' '}
                      bps
                    </td>
                    <td className="mono" data-label="Settlement fee">
                      {o.estimatedTotalDevFeeSatoshis === null
                        ? '—'
                        : `${Number(o.estimatedTotalDevFeeSatoshis).toLocaleString()} sats`}
                    </td>
                    <td style={{ display: 'flex', gap: 6 }}>
                      {cancelTokens[o.id] ? (
                        <button
                          type="button"
                          className="btn btn-sm btn-danger"
                          disabled={busyId === o.id}
                          onClick={() => void handleCancel(o.id)}
                        >
                          Cancel mine
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          disabled={busyId === o.id}
                          onClick={() => void handleTake(o)}
                        >
                          {busyId === o.id ? 'Matching...' : 'Take Offer'}
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}
