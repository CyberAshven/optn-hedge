import { useCallback, useEffect, useMemo, useState } from 'react';
import { api, type OptionRecord, type OracleWithTick } from '../api';
import type { Core, DollarToken, Network, OwnedCoin } from '../core/core';
import { useCore } from '../core/useCore';
import { optionPriceText, readBuyWish } from '../market';
import {
  BCH_DECIMALS,
  MAX_AT_ONCE,
  MAX_LOTS,
  STATUS,
  USUAL_OFFER_HOURS,
  bchText,
  buyPrompt,
  carrierText,
  dollarText,
  gainAt,
  groupText,
  groupsOf,
  isLive,
  noPlanText,
  parseAmount,
  plansFor,
  readForm,
  readWish,
  rightText,
  sidesText,
  strikePrice,
  timeField,
  timeText,
  timesOf,
  usePrompt,
  usualEnd,
  usualPremium,
  type Group,
  type OptionForm,
  type Plan,
  type ReadForm,
  type Swap,
} from '../options';
import {
  buyOptions,
  cancelOptions,
  claimTestDollars,
  exerciseOptions,
  writeOptions,
} from '../wallet/optionActions';
import { walletCoins } from '../wallet/sign';
import type { WalletStatus, WizardConnectWallet } from '../wallet/wizardConnect';

interface OptionsPageProps {
  /** What a link wants filled in for a buyer. */
  wish: URLSearchParams;
  oracles: OracleWithTick[];
  network: Network;
  wallet: WizardConnectWallet | null;
  walletStatus: WalletStatus;
  onOpenWallet: () => void;
}

/** What every part of the page works with. */
interface Shared {
  core: Core;
  token: DollarToken;
  /** Dollars for one BCH on the market. It only informs: the contract never sees it. */
  price: number | null;
  /** Unix seconds. */
  now: number;
  busy: boolean;
  /** Does something with the wallet, and shows what came of it. */
  run: (action: (wallet: WizardConnectWallet) => Promise<string>) => Promise<void>;
}

const KINDS = [
  { kind: 'put', goal: 'Protect against a fall', right: 'Right to sell BCH', locks: 'dollars' },
  { kind: 'call', goal: 'Gain from a rise', right: 'Right to buy BCH', locks: 'BCH' },
] as const;

const FIELDS: Array<{ name: Exclude<keyof OptionForm, 'kind'>; label: string; type?: string }> = [
  { name: 'size', label: 'BCH in one option' },
  { name: 'strike', label: 'Price of one BCH (USD)' },
  { name: 'premium', label: 'Premium for one option (BCH)' },
  { name: 'lots', label: `Options (1 to ${MAX_LOTS})` },
  { name: 'offerHours', label: 'On offer for (hours)' },
  { name: 'end', label: 'Ends', type: 'datetime-local' },
];

/** So many finished ones stay in sight. */
const RECENT = 4;

const muted = { color: 'var(--text-muted)', fontSize: '0.85rem' } as const;
const spread = { display: 'flex', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' } as const;
const fields = {
  display: 'grid',
  gridTemplateColumns: 'repeat(auto-fit, minmax(210px, 1fr))',
  columnGap: 14,
  alignItems: 'end',
} as const;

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

function Field({ id, label, type, value, onChange }: {
  id: string;
  label: string;
  type?: string;
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        className="input mono"
        type={type ?? 'text'}
        inputMode={type ? undefined : 'decimal'}
        value={value}
        onChange={(e) => onChange(e.target.value)}
      />
    </div>
  );
}

function KindButtons({ kind, onPick, textOf }: {
  kind: Swap['kind'];
  onPick: (kind: Swap['kind']) => void;
  textOf: (side: (typeof KINDS)[number]) => string;
}) {
  return (
    <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
      {KINDS.map((side) => (
        <button
          key={side.kind}
          type="button"
          className={`btn btn-sm ${kind === side.kind ? 'btn-primary' : ''}`}
          aria-pressed={kind === side.kind}
          onClick={() => onPick(side.kind)}
        >
          {textOf(side)}
        </button>
      ))}
    </div>
  );
}

/** How much BCH, for how long, and what that costs at each price. */
function BuyCard({ market, wish, ...shared }: Shared & { market: OptionRecord[]; wish: URLSearchParams }) {
  const { token, now } = shared;
  const wished = readBuyWish(wish);
  const [kind, setKind] = useState<Swap['kind']>(wished.kind);
  const [amount, setAmount] = useState(wished.amount);
  const [days, setDays] = useState(wished.days);
  const { satoshis, seconds, problem } = readWish(amount, days);
  const plans = plansFor(market, { kind, satoshis }, now + seconds, token);
  return (
    <div className="card">
      <h3 style={{ marginTop: 0 }}>Buy</h3>
      <KindButtons kind={kind} onPick={setKind} textOf={({ goal }) => goal} />
      <div style={fields}>
        <Field id="buy-amount" label={kind === 'put' ? 'BCH to protect' : 'For this much BCH'} value={amount} onChange={setAmount} />
        <Field id="buy-days" label="For at least (days)" value={days} onChange={setDays} />
      </div>
      {plans.length === 0 && <p style={{ color: 'var(--text-muted)' }}>{problem ?? noPlanText(market, kind, token)}</p>}
      {plans.map((plan) => (
        <PlanRow
          key={plan.price}
          plan={plan}
          wanted={satoshis}
          isWished={kind === wished.kind && plan.price === wished.strike}
          {...shared}
        />
      ))}
    </div>
  );
}

function PlanRow({ plan, wanted, isWished, core, token, price, busy, run }: Shared & {
  plan: Plan;
  wanted: bigint;
  /** The one whose price somebody clicked. */
  isWished: boolean;
}) {
  const { swap, premium, expiry } = plan;
  const right = `${rightText(swap, token)} any time until ${timeText(expiry)}`;
  const distance = price === null ? null : (plan.price / price - 1) * 100;
  const withPremium = optionPriceText(core, plan.offers, token);
  return (
    <div className={`card-subtle ${isWished ? 'is-wished' : ''}`} style={{ marginTop: 10 }}>
      <div style={spread}>
        <strong>
          {swap.kind === 'put' ? 'At least' : 'At most'} {plan.price.toFixed(2)} for one BCH
        </strong>
        {distance !== null && (
          <span style={muted}>
            {Math.abs(distance).toFixed(1)}% {distance < 0 ? 'below' : 'above'} the market now
          </span>
        )}
      </div>
      <div style={{ fontSize: '0.88rem', marginTop: 4 }}>
        You may {right}.
        {swap.satoshis < wanted && ` That covers ${bchText(swap.satoshis)} of your ${bchText(wanted)}.`}
      </div>
      <div style={{ ...spread, alignItems: 'center', marginTop: 6 }}>
        <span>
          Costs <strong className="mono">{bchText(premium)}</strong>
          {price !== null && <span style={muted}> ({((Number(premium) / 1e8) * price).toFixed(2)} USD)</span>}, once
          {withPremium !== null && (
            <div style={muted}>
              With that, one BCH {swap.kind === 'put' ? 'brings at least' : 'costs at most'}{' '}
              <span className="mono">{withPremium}</span>
            </div>
          )}
        </span>
        <button
          type="button"
          className="btn btn-sm btn-primary"
          disabled={busy}
          onClick={() =>
            void run(async (buyer) => {
              await buyOptions(buyer, plan.offers, buyPrompt(plan, token));
              return `Bought. You may ${right}. It is under My options.`;
            })
          }
        >
          Buy
        </button>
      </div>
    </div>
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

function GroupRow({ group, token, price, now, busy, run }: Shared & { group: Group }) {
  const { options, isHolder, swap } = group;
  const [{ status }] = options;
  const most = Math.min(options.length, MAX_AT_ONCE);
  const [picked, setPicked] = useState(MAX_AT_ONCE);
  const count = Math.min(picked, most);
  const chosen = options.slice(0, count);
  const canUse = isHolder && status === 'bought';
  const canTakeBack = !isHolder && status === 'open';
  const pays = price === null || gainAt(swap, token, price) > 0;
  const look = canTakeBack ? 'btn-danger' : pays ? 'btn-primary' : '';

  const use = async (holder: WizardConnectWallet) => {
    await exerciseOptions(holder, chosen, usePrompt(swap, count, token));
    return `Done: you used the right to ${rightText(timesOf(swap, count), token)}.`;
  };
  const takeBack = async (writer: WizardConnectWallet) => {
    const { locked } = sidesText(timesOf(swap, count), token);
    await cancelOptions(writer, chosen, `Take back ${count === 1 ? 'your option offer' : `${count} option offers`} with ${locked}`);
    return `Taken back. Your ${locked} are on their way to you.`;
  };

  return (
    <div className="card-subtle" style={{ marginTop: 8 }}>
      <div style={spread}>
        <strong>
          {isHolder ? 'Your right' : 'You wrote the right'} to {rightText(timesOf(swap, options.length), token)}
        </strong>
        <span className="tag tag-sky">{STATUS[status]}</span>
      </div>
      <div style={{ fontSize: '0.88rem', marginTop: 4 }}>
        {options.length > 1 && `${options.length} options. `}
        {groupText(group, token, now)}
      </div>
      {canUse && price !== null && <GainNow swap={timesOf(swap, options.length)} token={token} price={price} />}
      {(canUse || canTakeBack) && (
        <div style={{ display: 'flex', gap: 8, marginTop: 6, flexWrap: 'wrap' }}>
          {most > 1 && (
            <select
              className="select"
              style={{ width: 'auto', padding: '4px 8px' }}
              aria-label="How many"
              value={count}
              onChange={(e) => setPicked(Number(e.target.value))}
            >
              {Array.from({ length: most }, (_, index) => (
                <option key={index} value={index + 1}>
                  {index + 1} of {options.length}
                </option>
              ))}
            </select>
          )}
          <button
            type="button"
            className={`btn btn-sm ${look}`}
            disabled={busy}
            onClick={() => void run(canUse ? use : takeBack)}
          >
            {canUse ? `Use now: ${rightText(timesOf(swap, count), token)}` : 'Take back'}
          </button>
        </div>
      )}
    </div>
  );
}

function WriteCard({ connected, ...shared }: Shared & { connected: boolean }) {
  const { token, price, now, busy, run } = shared;
  const [kind, setKind] = useState<Swap['kind']>('put');
  const [typed, setTyped] = useState<Partial<OptionForm>>({});
  // A price a little away from the market, and what that is about worth, until the writer types their own.
  const suggested = price === null ? '' : Math.round(price * (kind === 'put' ? 0.95 : 1.05)).toString();
  const { size = '0.01', strike = suggested, end = timeField(usualEnd(now)) } = typed;
  const { premium = usualPremium({ kind, size, strike, end }, price, now) } = typed;
  const { offerHours = `${USUAL_OFFER_HOURS}`, lots = '5' } = typed;
  const form: OptionForm = { kind, size, strike, premium, offerHours, end, lots };
  const read = readForm(form, token, now);
  return (
    <div className="card">
      <h3 style={{ marginTop: 0 }}>Write options and earn the premium</h3>
      <KindButtons
        kind={kind}
        onPick={(picked) => {
          setKind(picked);
          setTyped(({ strike: _strike, premium: _premium, ...rest }) => rest);
        }}
        textOf={({ right, locks }) => `${right}: you lock ${locks}`}
      />
      <div style={fields}>
        {FIELDS.map(({ name, label, type }) => (
          <Field
            key={name}
            id={`option-${name}`}
            label={label}
            type={type}
            value={form[name]}
            onChange={(value) => setTyped((before) => ({ ...before, [name]: value }))}
          />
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
  );
}

/** What a writer gives and may get, before they sign. */
function WriterSummary({
  read: { swap, premium, lots, offerEnd, expiry },
  token,
}: {
  read: Exclude<ReadForm, { problem: string }>;
  token: DollarToken;
}) {
  const { locked, paid } = sidesText(swap, token);
  return (
    <ul style={{ ...muted, margin: '14px 0 0', paddingLeft: 18, lineHeight: 1.55 }}>
      <li>
        You lock <strong>{locked}</strong>
        {lots > 1 && ` in each of ${lots} options, ${sidesText(timesOf(swap, lots), token).locked} in all`}.
        {swap.kind === 'put' && ` ${carrierText}`}
      </li>
      <li>
        For each one that somebody buys before {timeText(offerEnd)}, you get <strong>{bchText(premium)}</strong> at once,
        whatever happens later.
      </li>
      <li>
        Until {timeText(expiry)} the buyer may take the {locked} and pay you <strong>{paid}</strong>. For about half a day
        after that, anybody may do it for them. They will when BCH is {swap.kind === 'put' ? 'worth less' : 'worth more'}{' '}
        than {strikePrice(swap, token).toFixed(2)}.
      </li>
      <li>
        Everything else comes back to you by itself, less the miner fee. An offer that nobody has bought can be taken
        back at any time.
      </li>
    </ul>
  );
}

function HowItWorks() {
  return (
    <div className="card">
      <h3 style={{ marginTop: 0 }}>How it works</h3>
      <ul style={{ margin: 0, paddingLeft: 18, lineHeight: 1.6, fontSize: '0.9rem' }}>
        <li>
          Everything a buyer can get is locked before they pay. No price enters the contract, so there is no oracle and
          no liquidation.
        </li>
        <li>You can use a right whenever you like. Then you get the whole swap.</li>
        <li>
          If you do nothing, anybody may do the swap for you after the end, and has to pay you a share of the locked
          coins. The share starts at everything and falls to nothing within 12 hours, so whoever wants to earn from it
          has to be quick and pay you well. What nobody has settled by then goes back to the writer.
        </li>
        <li>
          On chipnet our bot does it, and anybody can run another. A bot goes by a market price, and it has only so much
          to pay with. If its price is missing or wrong, or its coins are used up, you may get less or nothing. So if a
          lot is at stake, use your right yourself before the end. That needs no bot and no price.
        </li>
        <li>The contract goes by the clock of the blocks, which is up to an hour or so behind.</li>
      </ul>
    </div>
  );
}

export function OptionsPage({ wish, oracles, network, wallet, walletStatus, onOpenWallet }: OptionsPageProps) {
  const { core, problem: broken } = useCore();
  const token = useMemo(() => core?.('dollarTokens', { network })[0], [core, network]);
  const [market, setMarket] = useState<OptionRecord[]>([]);
  const [mine, setMine] = useState<OptionRecord[]>([]);
  const [coins, setCoins] = useState<OwnedCoin[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ kind: 'error' | 'success' | 'info'; text: string } | null>(null);

  const price = oracles.find((oracle) => oracle.unitCode === 'USD')?.latestTick?.humanPrice ?? null;
  const connected = walletStatus.state === 'connected' && wallet !== null;
  const keys = useMemo(
    () => (connected ? wallet.addresses().map(({ publicKeyHex }) => publicKeyHex) : []),
    [connected, wallet],
  );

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
  const run: Shared['run'] = async (action) => {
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

  if (!core || !token) {
    return (
      <div className="card">
        <h2 style={{ marginTop: 0 }}>Options without an oracle</h2>
        <div className={`alert alert-${broken ? 'error' : 'info'}`}>{broken ?? 'Loading.'}</div>
      </div>
    );
  }

  const now = Math.floor(Date.now() / 1000);
  const shared: Shared = { core, token, price, now, busy, run };
  const isForSale = ({ terms }: OptionRecord) => terms.offerEnd > now && !keys.includes(terms.writerPubkey);
  const groups = groupsOf(mine, keys, token);
  const [live, over] = [true, false].map((wanted) => groups.filter(({ options }) => isLive(options[0]) === wanted));
  const rowOf = (group: Group) => <GroupRow key={group.options[0].id} group={group} {...shared} />;

  return (
    <div>
      <h2 style={{ marginTop: 0, marginBottom: 6 }}>Options without an oracle</h2>
      <p style={{ color: 'var(--text-muted)', marginTop: 0 }}>
        Protect your BCH against a falling price, or gain from a rising one. You pay a premium once, with one signature.
        That is the most you can lose. If your right is worth something at the end, our bot normally pays that out to
        you, so you do not have to come back for it.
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

      <div className="grid-2">
        <BuyCard market={market.filter(isForSale)} wish={wish} {...shared} />
        <div className="card">
          <h3 style={{ marginTop: 0 }}>My options</h3>
          {groups.length === 0 && (
            <div style={{ color: 'var(--text-muted)' }}>
              {connected ? 'This wallet has bought and written none.' : 'Connect the wallet you trade with.'}
            </div>
          )}
          {live.map(rowOf)}
          {over.slice(0, RECENT).map(rowOf)}
          {over.length > RECENT && (
            <details style={{ marginTop: 14 }}>
              <summary style={{ ...muted, cursor: 'pointer' }}>{over.length - RECENT} older</summary>
              {over.slice(RECENT).map(rowOf)}
            </details>
          )}
        </div>
      </div>

      <div className="grid-2" style={{ marginTop: 22 }}>
        <WriteCard connected={connected} {...shared} />
        <HowItWorks />
      </div>
    </div>
  );
}
