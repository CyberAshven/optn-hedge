import { useCallback, useEffect, useMemo, useState } from 'react';
import { api, type OptionRecord, type OracleWithTick } from '../api';
import { loadCore, type DollarToken, type Network, type OwnedCoin } from '../core/core';
import {
  BUYER_DUTY,
  MAX_LOTS,
  bchText,
  carrierText,
  dollarText,
  dollarsAt,
  formatAmount,
  gainAt,
  holderText,
  parseAmount,
  readForm,
  rightText,
  sidesText,
  strikePrice,
  swapOf,
  timeText,
  writerText,
  type OptionForm,
  type Swap,
} from '../options';
import { buyOption, cancelOption, claimTestDollars, exerciseOption, walletCoins, writeOptions } from '../wallet/optionActions';
import type { WalletStatus, WizardConnectWallet } from '../wallet/wizardConnect';

interface OptionsPageProps {
  oracles: OracleWithTick[];
  network: Network;
  wallet: WizardConnectWallet | null;
  walletStatus: WalletStatus;
  onOpenWallet: () => void;
}

const KINDS = [
  { kind: 'put', title: 'Right to sell BCH', hint: 'Protects against a falling price', locks: 'dollars' },
  { kind: 'call', title: 'Right to buy BCH', hint: 'Gains from a rising price', locks: 'BCH' },
] as const;

const FIELDS: Array<{ name: Exclude<keyof OptionForm, 'kind'>; label: string }> = [
  { name: 'size', label: 'BCH in one option' },
  { name: 'strike', label: 'Price of one BCH (USD)' },
  { name: 'premium', label: 'Premium you ask (BCH)' },
  { name: 'lots', label: `Options (1 to ${MAX_LOTS})` },
  { name: 'offerHours', label: 'On offer for (hours)' },
  { name: 'days', label: 'Runs for (days)' },
];

const muted = { color: 'var(--text-muted)', fontSize: '0.85rem' } as const;
const spread = { display: 'flex', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' } as const;

/** Why something failed. The network turns a coin that is already spent down in words nobody understands. */
function reason(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  const isSpent = /mempool-conflict|missing-?inputs|missingorspent/i.test(text);
  return isSpent ? 'Somebody else was faster, so nothing happened. Look again and retry.' : text;
}

const outpointsOf = (coins: OwnedCoin[]): string =>
  coins
    .map(({ txid, vout }) => `${txid}:${vout}`)
    .sort()
    .join();

/** Total satoshis and dollars in the wallet. */
function balanceOf(coins: OwnedCoin[], token: DollarToken): { satoshis: bigint; dollars: bigint } {
  const total = { satoshis: 0n, dollars: 0n };
  for (const coin of coins) {
    if (!coin.token) total.satoshis += BigInt(coin.satoshis);
    else if (coin.token.category === token.category) total.dollars += BigInt(coin.token.amount);
  }
  return total;
}

function Balance({ coins, token }: { coins: OwnedCoin[]; token: DollarToken }) {
  const { satoshis, dollars } = balanceOf(coins, token);
  return (
    <span>
      You have <strong className="mono">{dollarText(dollars, token)}</strong> and{' '}
      <strong className="mono">{bchText(satoshis)}</strong>.
      {satoshis === 0n && ' Get some chipnet BCH from a faucet such as tbch.googol.cash first.'}
    </span>
  );
}

/** Whether using an option pays at the current price. The contract itself never looks at one. */
function GainNow({ swap, token, price }: { swap: Swap; token: DollarToken; price: number }) {
  const gain = gainAt(swap, token, price);
  return (
    <div style={{ ...muted, color: gain > 0 ? 'var(--emerald)' : 'var(--text-muted)' }}>
      {gain > 0
        ? `Using it now is about ${gain.toFixed(2)} USD better than the market.`
        : `Not worth using now: the market is about ${(-gain).toFixed(2)} USD better.`}
    </div>
  );
}

export function OptionsPage({ oracles, network, wallet, walletStatus, onOpenWallet }: OptionsPageProps) {
  const [token, setToken] = useState<DollarToken | null>(null);
  const [market, setMarket] = useState<OptionRecord[]>([]);
  const [mine, setMine] = useState<OptionRecord[]>([]);
  const [coins, setCoins] = useState<OwnedCoin[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [kind, setKind] = useState<Swap['kind']>('put');
  const [typed, setTyped] = useState<Partial<OptionForm>>({});
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ kind: 'error' | 'success' | 'info'; text: string } | null>(null);

  const price = oracles.find((oracle) => oracle.unitCode === 'USD')?.latestTick?.humanPrice ?? null;
  const connected = walletStatus.state === 'connected' && wallet !== null;
  const keys = useMemo(
    () => (connected ? wallet.addresses().map(({ publicKeyHex }) => publicKeyHex) : []),
    [connected, wallet],
  );

  useEffect(() => {
    loadCore()
      .then((core) => setToken(core('dollarTokens', { network })[0] ?? null))
      .catch((error: unknown) => setProblem(reason(error)));
  }, [network]);

  const refresh = useCallback(async () => {
    try {
      const [open, own] = await Promise.all([api.getOptions(), keys.length > 0 ? api.getOptions(keys) : null]);
      setMarket(open.options);
      setMine(own?.options ?? []);
      setProblem(null);
    } catch (error) {
      setProblem(reason(error));
    }
  }, [keys]);

  const refreshCoins = useCallback(async () => {
    setCoins(connected ? await walletCoins(wallet).catch(() => null) : null);
  }, [connected, wallet]);

  useEffect(() => {
    void refresh();
    void refreshCoins();
    const timers = [setInterval(() => void refresh(), 10_000), setInterval(() => void refreshCoins(), 30_000)];
    return () => timers.forEach(clearInterval);
  }, [refresh, refreshCoins]);

  /** Waits until the wallet's coins are no longer the ones an action started from. */
  const coinsMoved = async (from: WizardConnectWallet, before: string) => {
    for (let look = 0; look < 10; look += 1) {
      const after = await walletCoins(from);
      setCoins(after);
      if (outpointsOf(after) !== before) break;
      await new Promise((resolve) => setTimeout(resolve, 1_000));
    }
  };

  /** Every action moves coins of the wallet, and the next one has to start from what it left. */
  const run = async (action: (wallet: WizardConnectWallet) => Promise<string>) => {
    if (!connected) return onOpenWallet();
    setBusy(true);
    setMessage({ kind: 'info', text: 'Check your wallet and approve the request there.' });
    try {
      const before = outpointsOf(await walletCoins(wallet));
      setMessage({ kind: 'success', text: await action(wallet) });
      void refresh();
      // The action has worked by now, whatever becomes of this. The balance is looked up again anyway.
      await coinsMoved(wallet, before).catch(() => undefined);
    } catch (error) {
      setMessage({ kind: 'error', text: reason(error) });
      void refresh();
    } finally {
      setBusy(false);
    }
  };

  if (!token) {
    return (
      <div className="card">
        <h2 style={{ marginTop: 0 }}>Options without an oracle</h2>
        <div className={`alert alert-${problem ? 'error' : 'info'}`}>{problem ?? 'Loading.'}</div>
      </div>
    );
  }

  // A price a little away from the current one, and a premium of 1%, until the writer types their own.
  const size = typed.size ?? '0.01';
  const suggested = price === null ? '' : Math.round(price * (kind === 'put' ? 0.95 : 1.05)).toString();
  const form: OptionForm = {
    kind,
    size,
    strike: typed.strike ?? suggested,
    premium: typed.premium ?? formatAmount((parseAmount(size, 8) ?? 0n) / 100n, 8),
    offerHours: typed.offerHours ?? '24',
    days: typed.days ?? '7',
    lots: typed.lots ?? '1',
  };
  const read = readForm(form, token);
  const now = Math.floor(Date.now() / 1000);
  const dollarsNow = (satoshis: bigint): string =>
    price === null ? '' : ` (${formatAmount(dollarsAt(satoshis, BigInt(Math.round(price * 100))), 2, 2)} USD)`;

  const offers = market
    .flatMap((option) => {
      const swap = swapOf(option, token);
      return swap && option.terms.offerEnd > now ? [{ option, swap }] : [];
    })
    .sort((a, b) => a.option.terms.expiry - b.option.terms.expiry || strikePrice(a.swap, token) - strikePrice(b.swap, token));

  const offerRow = ({ option, swap }: { option: OptionRecord; swap: Swap }) => {
    const strike = strikePrice(swap, token);
    const premium = BigInt(option.terms.premiumSatoshis);
    const distance = price === null ? null : (strike / price - 1) * 100;
    return (
      <div key={option.id} className="card-subtle" style={{ marginTop: 8 }}>
        <div style={spread}>
          <strong>
            {swap.kind === 'put' ? 'Sell' : 'Buy'} {bchText(swap.satoshis)} for {dollarText(swap.dollars, token)}
          </strong>
          <span className="mono">{strike.toFixed(2)} per BCH</span>
        </div>
        <div style={muted}>
          Any time until {timeText(option.terms.expiry)}
          {distance !== null && ` · ${Math.abs(distance).toFixed(1)}% ${distance < 0 ? 'below' : 'above'} the market now`}
        </div>
        <div style={{ ...spread, alignItems: 'center', marginTop: 6 }}>
          <span>
            Premium <strong className="mono">{bchText(premium)}</strong>
            <span style={muted}>{dollarsNow(premium)}</span>
          </span>
          {keys.includes(option.terms.writerPubkey) ? (
            <span className="tag tag-sky">Your offer</span>
          ) : (
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={busy}
              onClick={() =>
                void run(async (buyer) => {
                  await buyOption(buyer, option, swap, token);
                  return `Bought. You may ${rightText(swap, token)} until ${timeText(option.terms.expiry)}. See My options.`;
                })
              }
            >
              Buy this right
            </button>
          )}
        </div>
      </div>
    );
  };

  const myRow = (option: OptionRecord) => {
    const swap = swapOf(option, token);
    if (!swap) return null;
    const isHolder = option.holderPubkey !== undefined && keys.includes(option.holderPubkey);
    const isRunning = option.status === 'bought';
    return (
      <div key={option.id} className="card-subtle" style={{ marginTop: 8 }}>
        <div style={spread}>
          <strong>
            {isHolder ? 'You bought' : 'You wrote'}: {rightText(swap, token)}
          </strong>
          <span className="tag tag-sky">{option.status}</span>
        </div>
        <div style={{ fontSize: '0.88rem', marginTop: 4 }}>
          {(isHolder ? holderText : writerText)(option, swap, token, now)}
        </div>
        {isHolder && isRunning && price !== null && <GainNow swap={swap} token={token} price={price} />}
        {isHolder && isRunning && (
          <button
            type="button"
            className="btn btn-sm btn-primary"
            style={{ marginTop: 6 }}
            disabled={busy}
            onClick={() =>
              void run(async (holder) => {
                await exerciseOption(holder, option, swap, token);
                return `Done: you used the right to ${rightText(swap, token)}.`;
              })
            }
          >
            Use it: {rightText(swap, token)}
          </button>
        )}
        {!isHolder && option.status === 'open' && (
          <button
            type="button"
            className="btn btn-sm btn-danger"
            style={{ marginTop: 6 }}
            disabled={busy}
            onClick={() =>
              void run(async (writer) => {
                await cancelOption(writer, option, swap, token);
                return `The offer is gone and your ${sidesText(swap, token).locked} are on their way back.`;
              })
            }
          >
            Take it back
          </button>
        )}
      </div>
    );
  };

  return (
    <div>
      <h2 style={{ marginTop: 0, marginBottom: 6 }}>Options without an oracle</h2>
      <p style={{ color: 'var(--text-muted)', marginTop: 0 }}>
        A buyer pays a premium once for the right to swap BCH and dollars at a price fixed today. The writer has locked
        everything they may have to hand over. The contract never reads a price: nobody can be liquidated, and only the
        buyer decides whether to swap. After the end, what is locked goes back to the writer by itself.
      </p>
      {network === 'chipnet' && (
        <div className="alert alert-info" style={{ ...spread, flexWrap: 'nowrap', alignItems: 'center', marginBottom: 14 }}>
          <span>
            For testing on chipnet. {token.symbol} is a free token that is worth nothing, and the contract has had no
            outside audit. {coins && <Balance coins={coins} token={token} />}
          </span>
          <button
            type="button"
            className="btn btn-sm"
            style={{ flexShrink: 0 }}
            disabled={busy}
            onClick={() => void run(async (claimer) => `You got ${await claimTestDollars(claimer, network, token)}.`)}
          >
            {connected ? 'Get test dollars' : 'Connect a wallet'}
          </button>
        </div>
      )}
      {problem && <div className="alert alert-error">{problem}</div>}
      {message && (
        <div className={`alert alert-${message.kind}`} role="status" style={{ marginBottom: 14 }}>
          {message.text}
        </div>
      )}

      <p style={{ ...muted, margin: '0 0 10px' }}>
        <strong>Before you buy:</strong> a right only works while its time runs. {BUYER_DUTY}
      </p>
      <div className="grid-2">
        {KINDS.map(({ kind: side, title, hint }) => {
          const rows = offers.filter(({ swap }) => swap.kind === side);
          return (
            <div key={side} className="card">
              <h3 style={{ margin: 0 }}>{title}</h3>
              <div style={muted}>{hint}</div>
              {rows.length === 0 && <p style={{ color: 'var(--text-muted)' }}>Nothing on offer. Write one below.</p>}
              {rows.map(offerRow)}
            </div>
          );
        })}
      </div>

      <div className="grid-2" style={{ marginTop: 22 }}>
        <div className="card">
          <h3 style={{ marginTop: 0 }}>Write an option</h3>
          <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
            {KINDS.map(({ kind: side, title, locks }) => (
              <button
                key={side}
                type="button"
                className={`btn btn-sm ${kind === side ? 'btn-primary' : ''}`}
                onClick={() => {
                  setKind(side);
                  setTyped(({ strike: _, ...rest }) => rest);
                }}
              >
                {title}: you lock {locks}
              </button>
            ))}
          </div>
          <div
            style={{
              display: 'grid',
              gridTemplateColumns: 'repeat(auto-fit, minmax(170px, 1fr))',
              columnGap: 14,
              alignItems: 'end',
            }}
          >
            {FIELDS.map(({ name, label }) => (
              <div key={name} className="field">
                <label htmlFor={`option-${name}`}>{label}</label>
                <input
                  id={`option-${name}`}
                  className="input mono"
                  inputMode="decimal"
                  value={form[name]}
                  onChange={(e) => {
                    const { value } = e.target;
                    setTyped((before) => ({ ...before, [name]: value }));
                  }}
                />
              </div>
            ))}
          </div>
          {read.problem !== undefined ? (
            <div className="alert alert-error">{read.problem}</div>
          ) : (
            <WriterSummary read={read} token={token} />
          )}
          <button
            type="button"
            className="btn btn-primary"
            style={{ marginTop: 12 }}
            disabled={busy || (connected && read.problem !== undefined)}
            onClick={() =>
              void run(async (writer) => {
                if (read.problem !== undefined) throw new Error(read.problem);
                const written = await writeOptions(writer, read, token);
                return `${written.length === 1 ? 'The option is' : `${written.length} options are`} on offer.`;
              })
            }
          >
            {connected ? 'Sign and offer' : 'Connect a wallet to write or buy'}
          </button>
        </div>

        <div className="card">
          <h3 style={{ marginTop: 0 }}>My options</h3>
          {mine.length === 0 && (
            <div style={{ color: 'var(--text-muted)' }}>
              {connected ? 'This wallet has written and bought none.' : 'Connect the wallet you trade with.'}
            </div>
          )}
          {mine.map(myRow)}
        </div>
      </div>
    </div>
  );
}

/** What a writer gives and may get, before they sign. */
function WriterSummary({
  read: { swap, premium, lots, offerSeconds, holdSeconds },
  token,
}: {
  read: Exclude<ReturnType<typeof readForm>, { problem: string }>;
  token: DollarToken;
}) {
  const { locked, paid } = sidesText(swap, token);
  const now = Math.floor(Date.now() / 1000);
  const total = { ...swap, satoshis: swap.satoshis * BigInt(lots), dollars: swap.dollars * BigInt(lots) };
  return (
    <ul style={{ ...muted, margin: '14px 0 0', paddingLeft: 18, lineHeight: 1.55 }}>
      <li>
        You lock <strong>{locked}</strong>
        {lots > 1 && ` in each of ${lots} options, ${sidesText(total, token).locked} in all`}.
        {swap.kind === 'put' && ` ${carrierText(swap)}`}
      </li>
      <li>
        If somebody buys {lots > 1 ? 'one' : 'it'} before {timeText(now + offerSeconds)}, you get{' '}
        <strong>{bchText(premium)}</strong> at once, whatever happens later.
      </li>
      <li>
        Until {timeText(now + holdSeconds)} the buyer may take the {locked} and pay you <strong>{paid}</strong>. They will
        do so when BCH is {swap.kind === 'put' ? 'worth less' : 'worth more'} than {strikePrice(swap, token).toFixed(2)}.
      </li>
      <li>
        The network notices both times an hour or more late. Until your coins are back with you, somebody can still buy
        or use the option.
      </li>
      <li>
        If nobody does, everything comes back to you, less the miner fee. An unsold offer can be taken back at any time.
      </li>
    </ul>
  );
}
