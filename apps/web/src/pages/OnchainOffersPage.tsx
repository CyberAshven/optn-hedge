import { useCallback, useEffect, useMemo, useState } from 'react';
import { api, type OracleWithTick } from '../api';
import type { Network, OfferForm } from '../core/core';
import { useCore } from '../core/useCore';
import { TxLink } from '../components/TxLink';
import { bestPremium, hedgePriceText, readHedgeWish, waitingText, wholeNumber } from '../market';
import { LOT_CURRENCY_UNITS, PRODUCTS, TENORS, formatBch, formatPremium } from '../products';
import type { ContractSide, OnchainOffer, PriceGuardStatusDto } from '../types';
import { cancelOnchainOffer, postOnchainOffer, takeOnchainOffer } from '../wallet/offerActions';
import { nowSeconds } from '../wallet/sign';
import type { WalletStatus, WizardConnectWallet } from '../wallet/wizardConnect';

interface OnchainOffersPageProps {
  /** Whether offers can be posted and taken here. Otherwise the page only gives back what is still on offer. */
  isOn: boolean;
  /** What a link wants filled in. */
  wish: URLSearchParams;
  oracles: OracleWithTick[];
  network: Network;
  wallet: WizardConnectWallet | null;
  walletStatus: WalletStatus;
  onOpenWallet: () => void;
}

const HOUR = 3_600;

function timeLeft(seconds: number): string {
  if (seconds <= 0) return 'ended';
  if (seconds < HOUR) return `${Math.ceil(seconds / 60)} min left`;
  if (seconds < 48 * HOUR) return `${Math.floor(seconds / HOUR)} h left`;
  return `${Math.floor(seconds / (24 * HOUR))} days left`;
}

/** The server opens no contract unless the price check says the prices agree. */
function isPaused(guard: PriceGuardStatusDto | null): boolean {
  return guard !== null && guard.enabled && guard.status !== 'agrees';
}

function GuardLine({ guard }: { guard: PriceGuardStatusDto | null }) {
  if (!guard?.enabled) return null;
  const reference = guard.referencePriceUsd === null ? '' : ` (${guard.referencePriceUsd.toFixed(2)} USD)`;
  if (guard.status === 'deviates') {
    return (
      <div className="alert alert-error">
        No new contracts right now: the oracle price is more than {guard.maxDeviationBps / 100}% away from the
        Chainlink BCH/USD feed{reference}. Offers stay open, and open contracts settle as usual.
      </div>
    );
  }
  if (guard.status === 'unverified') {
    return (
      <div className="alert alert-error">
        No new contracts right now: the Chainlink BCH/USD feed that start prices are checked against cannot be
        reached. Offers stay open, and open contracts settle as usual.
      </div>
    );
  }
  return (
    <p style={{ color: 'var(--text-muted)', fontSize: '0.85rem', marginTop: 0 }}>
      Start prices are checked against the Chainlink BCH/USD feed{reference}. They agree.
    </p>
  );
}

export function OnchainOffersPage({
  isOn,
  wish,
  oracles,
  network,
  wallet,
  walletStatus,
  onOpenWallet,
}: OnchainOffersPageProps) {
  const wished = readHedgeWish(wish);
  const [offers, setOffers] = useState<OnchainOffer[] | null>(null);
  const [closed, setClosed] = useState<OnchainOffer[]>([]);
  const [guard, setGuard] = useState<PriceGuardStatusDto | null>(null);
  const [unavailable, setUnavailable] = useState<string | null>(null);
  const [product, setProduct] = useState('HEDGE');
  const [tenor, setTenor] = useState(wished.tenor);
  const [side, setSide] = useState<ContractSide>(wished.side);
  const [lots, setLots] = useState(wished.lots);
  const [minFillLots, setMinFillLots] = useState(1);
  // As somebody typed it. Nothing until the page knows the best price of the other side.
  const [premium, setPremium] = useState(wished.premiumBps === null ? null : `${wished.premiumBps}`);
  const [priceRange, setPriceRange] = useState(3);
  const [hours, setHours] = useState(24);
  const [takeLots, setTakeLots] = useState<Record<string, number>>({});
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ kind: 'error' | 'success' | 'info'; text: string } | null>(null);

  const usd = oracles.find((oracle) => oracle.unitCode === 'USD');
  const tick = usd?.latestTick ?? null;
  const price = tick?.priceValue ?? null;
  const seriesId = `USD-${product}-${tenor}`;
  const productInfo = PRODUCTS.find((p) => p.id === product)!;
  const { core, problem } = useCore();
  const limits = useMemo(() => core?.('offerLimits', { seriesId }), [core, seriesId]);
  const maxHours = limits && Math.floor(limits.maxWindowSeconds[side] / HOUR);
  const connected = walletStatus.state === 'connected' && wallet !== null;

  const refresh = useCallback(async () => {
    try {
      const [open, health, ...rest] = await Promise.all([
        api.getOnchainOffers(),
        api.health(),
        ...(['filled', 'cancelled', 'refunded'] as const).map((status) => api.getOnchainOffers(status)),
      ]);
      setOffers(open.offers);
      setGuard(health.priceGuard ?? null);
      setClosed(rest.flatMap((result) => result.offers));
      setUnavailable(null);
    } catch (err) {
      setUnavailable(err instanceof Error ? err.message : 'On-chain offers are unavailable.');
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), 10_000);
    return () => clearInterval(timer);
  }, [refresh]);

  useEffect(() => {
    if (maxHours !== undefined) setHours((current) => Math.min(current, maxHours));
  }, [maxHours]);

  const now = nowSeconds();
  const book = (offers ?? []).filter((offer) => offer.seriesId === seriesId);
  const sideOf = (wanted: ContractSide): OnchainOffer[] =>
    book
      .filter((offer) => offer.terms.side === wanted)
      .sort((a, b) =>
        wanted === 'short'
          ? b.terms.limitPremiumBps - a.terms.limitPremiumBps || a.seq - b.seq
          : a.terms.limitPremiumBps - b.terms.limitPremiumBps || a.seq - b.seq,
      );
  const keys = useMemo(
    () => (connected ? wallet.addresses().map(({ publicKeyHex }) => publicKeyHex) : []),
    [connected, wallet],
  );
  const isOwn = ({ terms }: OnchainOffer) => keys.includes(terms.ownerPubkey);
  const mine = [...(offers ?? []), ...closed].filter(isOwn).sort((a, b) => b.createdAtMs - a.createdAtMs);

  /** What somebody else offers on the other side, at the price of now. */
  const theirs =
    offers &&
    price !== null &&
    sideOf(side === 'short' ? 'long' : 'short')
      .filter((offer) => !isOwn(offer))
      .map(({ terms }) => terms)
      .filter((terms) => terms.minStartPrice <= price && price <= terms.maxStartPrice && terms.validUntil > now)
      .map((terms) => ({ premiumBps: terms.limitPremiumBps, lots: terms.lots }));
  const limitPremiumBps = wholeNumber(premium ?? '');
  const waiting = theirs && limitPremiumBps !== null && waitingText(side, lots, limitPremiumBps, theirs);

  // Once. After that the price in the form changes only when somebody changes it.
  useEffect(() => {
    if (premium === null && theirs) setPremium(`${bestPremium(side, theirs) ?? 0}`);
  }, [premium, side, theirs]);

  /** Another book has another best price. */
  const choose = (change: () => void) => {
    change();
    setPremium(null);
  };

  const form: OfferForm = {
    seriesId,
    side,
    lots,
    minFillLots,
    limitPremiumBps: limitPremiumBps ?? 0,
    priceRangeBps: Math.round(priceRange * 100),
    validForSeconds: hours * HOUR,
  };
  let locked: bigint | null = null;
  let formError = problem;
  if (core && price !== null && limitPremiumBps !== null) {
    try {
      locked = BigInt(core('offerFunds', { form, price, now }));
    } catch (err) {
      formError = err instanceof Error ? err.message : String(err);
    }
  }

  const run = async (action: () => Promise<string>) => {
    setBusy(true);
    setMessage({ kind: 'info', text: 'Check your wallet and approve the request there.' });
    try {
      setMessage({ kind: 'success', text: await action() });
      await refresh();
    } catch (err) {
      setMessage({ kind: 'error', text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  if (unavailable && guard === null) {
    return (
      <div className="card">
        <h2 style={{ marginTop: 0 }}>On-chain offers</h2>
        <div className="alert alert-error">{unavailable}</div>
      </div>
    );
  }

  const row = (offer: OnchainOffer) => {
    const { terms } = offer;
    const wanted = Math.min(takeLots[offer.id] ?? terms.lots, terms.lots);
    const sizeOk = wanted === terms.lots || wanted >= terms.minFillLots;
    const own = isOwn(offer);
    const deal = terms.side === 'short' ? 'buy' : 'sell';
    const takerPrice = core && tick && hedgePriceText(core, tick, deal, terms.limitPremiumBps);
    // The one whose price somebody clicked.
    const isWished = terms.side !== wished.side && terms.limitPremiumBps === wished.premiumBps;
    return (
      <div key={offer.id} className={`card-subtle ${isWished ? 'is-wished' : ''}`} style={{ marginTop: 8 }}>
        <div className="mono" style={{ display: 'flex', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
          <strong>{formatPremium(terms.limitPremiumBps)}</strong>
          <span>{terms.lots} lots</span>
          <span style={{ color: 'var(--text-muted)' }}>{timeLeft(terms.validUntil - now)}</span>
        </div>
        <div style={{ color: 'var(--text-muted)', fontSize: '0.8rem' }}>
          Start price {(terms.minStartPrice / 100).toFixed(2)} to {(terms.maxStartPrice / 100).toFixed(2)} USD
          {terms.minFillLots > 1 ? `, at least ${terms.minFillLots} lots` : ''}
          {takerPrice && (
            <div>
              Whoever takes it now {deal}s BCH at <span className="mono">{takerPrice}</span>
            </div>
          )}
        </div>
        {core && connected && !own && tick !== null && price !== null && (
          <div style={{ display: 'flex', gap: 6, alignItems: 'center', marginTop: 6, flexWrap: 'wrap' }}>
            <input
              aria-label="Lots to take"
              className="input mono"
              style={{ width: 90 }}
              type="number"
              min={1}
              max={terms.lots}
              value={wanted}
              onChange={(e) =>
                setTakeLots((prev) => ({ ...prev, [offer.id]: Math.max(1, Number.parseInt(e.target.value, 10) || 1) }))
              }
            />
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={busy || !sizeOk || isPaused(guard)}
              onClick={() =>
                void run(async () => {
                  const taken = await takeOnchainOffer(wallet, offer, wanted, tick);
                  return `Contract ${taken.contractAddress} is open. It settles by itself; see the Contracts tab.`;
                })
              }
            >
              Take the {terms.side === 'short' ? 'long' : 'short'} side
            </button>
            <span className="mono" style={{ fontSize: '0.8rem' }}>
              up to {formatBch(BigInt(core('takeFunds', { terms, price, lots: wanted })))}
            </span>
          </div>
        )}
        {own && <div style={{ fontSize: '0.8rem' }}>Your offer</div>}
      </div>
    );
  };

  const notices = (
    <>
      {unavailable && <div className="alert alert-error">{unavailable}</div>}
      {message && (
        <div className={`alert alert-${message.kind}`} style={{ marginBottom: 14 }}>
          {message.text}
        </div>
      )}
    </>
  );
  const own = (
    <>
      <h3 style={{ marginBottom: 6 }}>My offers</h3>
      {mine.length === 0 && (
        <div style={{ color: 'var(--text-muted)' }}>
          {connected ? 'No offers from this wallet.' : 'Connect the wallet that posted them.'}
        </div>
      )}
      {mine.map((offer) => (
        <div key={offer.id} className="card-subtle" style={{ marginTop: 8 }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
            <span className="mono">
              {offer.seriesId} · {offer.terms.side} · {offer.originalLots - offer.terms.lots}/{offer.originalLots}{' '}
              lots filled · {formatPremium(offer.terms.limitPremiumBps)}
            </span>
            <span className="tag tag-sky">{offer.status}</span>
          </div>
          <div style={{ fontSize: '0.8rem' }}>
            {offer.fills.length > 0 && `${offer.fills.length} contract(s); see the Contracts tab. `}
            <TxLink txid={offer.closedTxid ?? offer.txid} network={network}>
              See it on the chain
            </TxLink>
          </div>
          {offer.status === 'open' && (
            <button
              type="button"
              className="btn btn-sm btn-danger"
              style={{ marginTop: 6 }}
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await cancelOnchainOffer(wallet!, offer);
                  return 'The offer is cancelled and the coins are on their way back.';
                })
              }
            >
              Cancel
            </button>
          )}
        </div>
      ))}
    </>
  );

  if (!isOn) {
    return (
      <div>
        <h2 style={{ marginTop: 0 }}>On-chain offers</h2>
        <p style={{ color: 'var(--text-muted)', marginTop: 0 }}>
          Nobody can post or take on-chain offers on this site now. If you still have an open one, you can take the coins
          back here. Otherwise they go back to your address when its time limit ends.
        </p>
        {notices}
        <div className="card">
          {!connected && (
            <button type="button" className="btn btn-primary" onClick={onOpenWallet}>
              Connect the wallet
            </button>
          )}
          {own}
        </div>
      </div>
    );
  }

  return (
    <div>
      <h2 style={{ marginTop: 0 }}>On-chain offers</h2>
      <p style={{ color: 'var(--text-muted)', marginTop: 0 }}>
        Lock coins once and go offline. The Bitcoin Cash script lets anyone turn your offer into a contract, but only on
        your terms and only at an oracle price signed after you posted it. You can cancel at any time. When the time
        limit ends, the coins go back to your address.
      </p>
      <GuardLine guard={guard} />
      {notices}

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
          <div className="grid-2">
            {(['short', 'long'] as const).map((bookSide) => (
              <div key={bookSide}>
                <h4 style={{ margin: '0 0 6px' }}>{productInfo[bookSide]}</h4>
                {sideOf(bookSide).length === 0 && (
                  <div style={{ color: 'var(--text-muted)' }}>{offers ? 'No offers' : 'Loading.'}</div>
                )}
                {sideOf(bookSide).map(row)}
              </div>
            ))}
          </div>
        </div>

        <div className="card">
          <h3 style={{ marginTop: 0 }}>Post an offer</h3>
          <div className="field">
            <label>Side</label>
            <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
              {(['short', 'long'] as const).map((option) => (
                <button
                  key={option}
                  type="button"
                  className={`btn btn-sm ${side === option ? 'btn-primary' : ''}`}
                  onClick={() => choose(() => setSide(option))}
                >
                  {productInfo[option]}
                </button>
              ))}
            </div>
          </div>
          <div className="grid-2">
            <div className="field">
              <label htmlFor="offer-lots">Lots ({LOT_CURRENCY_UNITS} USD each)</label>
              <input
                id="offer-lots"
                className="input mono"
                type="number"
                min={1}
                value={lots}
                onChange={(e) => setLots(Number.parseInt(e.target.value, 10) || 0)}
              />
            </div>
            <div className="field">
              <label htmlFor="offer-min-fill">Smallest fill (lots)</label>
              <input
                id="offer-min-fill"
                className="input mono"
                type="number"
                min={1}
                max={lots}
                value={minFillLots}
                onChange={(e) => setMinFillLots(Number.parseInt(e.target.value, 10) || 0)}
              />
            </div>
            <div className="field">
              <label htmlFor="offer-premium">
                {side === 'short' ? 'Most premium you pay (bps)' : 'Least premium you accept (bps)'}
              </label>
              <input
                id="offer-premium"
                className="input mono"
                type="number"
                value={premium ?? ''}
                onChange={(e) => setPremium(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="offer-range">Accepted price move (± %)</label>
              <input
                id="offer-range"
                className="input mono"
                type="number"
                min={0.1}
                max={50}
                step={0.1}
                value={priceRange}
                onChange={(e) => setPriceRange(Number.parseFloat(e.target.value) || 0)}
              />
            </div>
            <div className="field">
              <label htmlFor="offer-hours">Open for (hours, up to {maxHours})</label>
              <input
                id="offer-hours"
                className="input mono"
                type="number"
                min={1}
                max={maxHours}
                value={hours}
                onChange={(e) => setHours(Number.parseInt(e.target.value, 10) || 0)}
              />
            </div>
          </div>
          <p style={{ color: 'var(--text-muted)', fontSize: '0.8rem', margin: '4px 0 0' }}>
            Your offer can be filled at any price in the range that the oracle signs while the offer is open, also after
            the market moved on. So a narrow range and a short time protect you.
            {side === 'long' || (limits && limits.highLiquidationBps <= 20_000)
              ? ' If the price passes through your range and then reaches the liquidation price, a fill can cost you the whole collateral at once.'
              : ''}{' '}
            Coins a fill does not need come back to your address.
          </p>
          <div style={{ marginTop: 10, fontSize: '0.88rem' }}>
            Size: <strong>{lots * LOT_CURRENCY_UNITS} USD</strong>
            {locked !== null && (
              <>
                {' · '}coins locked: <strong className="mono">{formatBch(locked)}</strong>
              </>
            )}
          </div>
          {waiting && <div className="alert alert-info">{waiting}</div>}
          {formError && <div className="alert alert-error">{formError}</div>}
          {connected ? (
            <button
              type="button"
              className="btn btn-primary"
              style={{ marginTop: 12 }}
              disabled={busy || locked === null || tick === null}
              onClick={() =>
                void run(async () => {
                  const offer = await postOnchainOffer(wallet, form, tick!);
                  return `The offer is on the chain with ${formatBch(BigInt(offer.satoshis))} locked.`;
                })
              }
            >
              Sign and post
            </button>
          ) : (
            <button type="button" className="btn btn-primary" style={{ marginTop: 12 }} onClick={onOpenWallet}>
              Connect a wallet to post or take
            </button>
          )}

          {own}
        </div>
      </div>
    </div>
  );
}
