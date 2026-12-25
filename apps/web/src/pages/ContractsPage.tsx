import { useEffect, useRef, useState, type JSX } from 'react';
import QRCode from 'qrcode';
import { api } from '../api';
import { CHAINLINK_FEED, checkShownPrice, priceText, type ClosingPrice } from '../closingPrice';
import { FeeBreakdown } from '../components/FeeBreakdown';
import type { UserIdentity } from '../components/Navbar';
import { TxLink } from '../components/TxLink';
import { fundingDeadline, fundingStep, hasEnded, sortContracts } from '../contracts';
import type { Network } from '../core/core';
import { useCore } from '../core/useCore';
import { agoText } from '../market';
import { timeText } from '../options';
import type { MatchedContract } from '../types';
import {
  acceptClose,
  commitFundingInputs,
  planClose,
  proposeClose,
  readClosingPrice,
  signFunding,
  walletSideForContract,
} from '../wallet/contractActions';
import { loadRecords, myPart } from '../wallet/records';
import type { WalletStatus, WizardConnectWallet } from '../wallet/wizardConnect';

interface ContractsPageProps {
  network: Network;
  /** `null` until the server has sent them. */
  contracts: MatchedContract[] | null;
  selectedAddress: string | null;
  onSelectAddress: (address: string) => void;
  onContractUpdated: (contract: MatchedContract) => void;
  identity: UserIdentity | null;
  wallet: WizardConnectWallet | null;
  walletStatus: WalletStatus;
  onOpenWallet: () => void;
}

function WalletFunding({
  contract,
  wallet,
  walletStatus,
  onOpenWallet,
  onContractUpdated,
}: {
  contract: MatchedContract;
  wallet: WizardConnectWallet | null;
  walletStatus: WalletStatus;
  onOpenWallet: () => void;
  onContractUpdated: (contract: MatchedContract) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const part = myPart(contract, loadRecords());
  if (!part) return null;
  const { side } = part;
  const other = side === 'short' ? 'long' : 'short';
  const session = contract.fundingSession;
  const step = fundingStep(contract, side);
  const until = new Date(fundingDeadline(contract)).toLocaleTimeString();
  const isMyTurn = step === 'my coins' || step === 'my signature';

  const run = async (action: () => Promise<MatchedContract>) => {
    setBusy(true);
    setError(null);
    try {
      onContractUpdated(await action());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  let body: JSX.Element;
  if (step === 'voided') {
    body = <div className="alert alert-error">{session?.error ?? 'This contract was not funded in time.'}</div>;
  } else if (step === 'nothing') {
    body = (
      <div className="alert alert-success">
        The contract is funded. It pays out by itself at the end, so there is nothing more to do.
      </div>
    );
  } else if (walletStatus.state !== 'connected' || !wallet) {
    body = (
      <button type="button" className="btn btn-primary btn-sm" onClick={onOpenWallet}>
        Connect the wallet with which you made this deal
      </button>
    );
  } else if (step === 'my coins') {
    body = (
      <button
        type="button"
        className="btn btn-primary btn-sm"
        disabled={busy}
        onClick={() => void run(() => commitFundingInputs(wallet, contract, part))}
      >
        Step 1: commit my coins
      </button>
    );
  } else if (step === 'my signature') {
    body = (
      <button
        type="button"
        className="btn btn-primary btn-sm"
        disabled={busy}
        onClick={() => void run(() => signFunding(wallet, contract, part))}
      >
        Step 2: sign the funding transaction
      </button>
    );
  } else if (step === 'their coins') {
    body = (
      <div className="alert alert-info">
        Coins committed. Waiting for the {other} side until {until}. Then your wallet signs once more, so stay on this
        page.
      </div>
    );
  } else {
    body = (
      <div className="alert alert-info">
        {session?.[other]?.signed
          ? `Both sides signed, but the network has not taken the transaction yet. It is sent again until ${until}.`
          : `Signed. Waiting for the ${other} side to sign until ${until}.`}
      </div>
    );
  }

  return (
    <div className="card-subtle" style={{ marginTop: 16 }}>
      <h4 style={{ margin: '0 0 6px' }}>Fund with your wallet ({side} side)</h4>
      <p style={{ color: 'var(--text-muted)', fontSize: '0.84rem', marginTop: 0 }}>
        Both traders fund this contract in one transaction. Nothing is sent until both wallets have signed,
        and the deal is cancelled if either side misses its deadline.
        {isMyTurn && ` Yours is ${until}.`}
      </p>
      {body}
      {error && <div className="alert alert-error">{error}</div>}
    </div>
  );
}

const satsToBch = (sats: string): string => `${(Number(sats) / 1e8).toFixed(8)} BCH`;

/** What an early close can go by, read again every 30 seconds. */
function useClosingPrice(contract: MatchedContract, isWanted: boolean) {
  const { oraclePublicKey, unitCode, lowLiquidationPrice, highLiquidationPrice } = contract;
  const [read, setRead] = useState<{ askedAtMs: number; price?: ClosingPrice; problem?: string }>({ askedAtMs: 0 });
  useEffect(() => {
    if (!isWanted) return;
    let isCurrent = true;
    const readAgain = () => {
      const askedAtMs = Date.now();
      void readClosingPrice({ oraclePublicKey, unitCode, lowLiquidationPrice, highLiquidationPrice }).then(
        (price) => isCurrent && setRead({ askedAtMs, price }),
        (err: unknown) =>
          isCurrent && setRead({ askedAtMs, problem: err instanceof Error ? err.message : String(err) }),
      );
    };
    readAgain();
    const timer = setInterval(readAgain, 30_000);
    return () => {
      isCurrent = false;
      clearInterval(timer);
    };
  }, [oraclePublicKey, unitCode, lowLiquidationPrice, highLiquidationPrice, isWanted]);
  return read;
}

export function PriceNow({ price, unitCode }: { price: ClosingPrice; unitCode: string }) {
  const limit = price.by !== 'nobody' && price.text !== price.said && (
    <> Beyond its limit of {price.text} {unitCode} this contract pays the same as at that limit.</>
  );
  if (price.by === 'oracle') return <>The oracle says {price.said} {unitCode} now.{limit}</>;
  const since = price.silentSinceMs === null ? ' right now' : ` since ${timeText(price.silentSinceMs / 1000)}`;
  if (price.by === 'nobody') {
    return <>The oracle has signed no price{since}, and there is no other one to go by. You can agree on a refund.</>;
  }
  return (
    <>
      The oracle has signed no price{since}.{' '}
      <a href={CHAINLINK_FEED} target="_blank" rel="noreferrer">
        Chainlink
      </a>{' '}
      says {price.said} {unitCode}, {agoText(Date.now() - price.atMs)}.{limit}
    </>
  );
}

function MutualClose({
  network,
  contract,
  wallet,
  walletStatus,
  onOpenWallet,
  onContractUpdated,
}: {
  network: Network;
  contract: MatchedContract;
  wallet: WizardConnectWallet | null;
  walletStatus: WalletStatus;
  onOpenWallet: () => void;
  onContractUpdated: (contract: MatchedContract) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { core, problem } = useCore();
  const close = contract.mutualClose;
  const live = contract.status === 'funded' || contract.status === 'settlement_ready';
  const connected = walletStatus.state === 'connected' && wallet !== null;
  const side = connected ? walletSideForContract(wallet!, contract) : null;
  const { askedAtMs, price, problem: noPrice } = useClosingPrice(contract, live && side !== null);
  if (!live && close?.status !== 'broadcast') return null;

  const open = close?.status === 'collecting_signatures' && close.expiresAtMs > Date.now() ? close : undefined;
  const attestationScaling = Math.round(Number(contract.startPrice) / contract.humanStartPrice);
  const humanPrice = (raw?: string) =>
    raw === undefined ? '' : ` at ${priceText(Number(raw), attestationScaling)} ${contract.unitCode}`;

  let plan: ReturnType<typeof planClose> | undefined;
  let refusal = problem;
  if (core && side && open) {
    try {
      plan = planClose(core, contract, side, open);
    } catch (err) {
      refusal = `This proposal does not fit the contract. ${err instanceof Error ? err.message : String(err)}`;
    }
  }

  const run = async (action: () => Promise<MatchedContract>) => {
    setBusy(true);
    setError(null);
    try {
      onContractUpdated(await action());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  let body: JSX.Element;
  if (close?.status === 'broadcast') {
    body = (
      <div className="alert alert-success">
        Closed early{close.txId && <> in transaction <TxLink txid={close.txId} network={network} /></>}.
      </div>
    );
  } else if (!connected) {
    body = (
      <button type="button" className="btn btn-sm" onClick={onOpenWallet}>
        Connect the wallet that holds this contract&apos;s key
      </button>
    );
  } else if (!side) {
    body = <div className="alert alert-info">This wallet is not a party to this contract.</div>;
  } else if (refusal || !core) {
    body = <div className={`alert alert-${refusal ? 'error' : 'info'}`}>{refusal ?? 'Loading.'}</div>;
  } else if (open && plan) {
    const accepted = plan;
    const signedByMe = side === 'short' ? open.shortSigned : open.longSigned;
    body = (
      <>
        <div className="alert alert-info" style={{ marginBottom: 10 }}>
          {open.proposedBy === side ? 'You proposed' : `The ${open.proposedBy} side proposed`}{' '}
          {open.kind === 'refund' ? 'a refund' : `an early close${humanPrice(open.settlementPrice)}`}: short receives{' '}
          {satsToBch(plan.payouts.short)}, long receives {satsToBch(plan.payouts.long)}. Open until{' '}
          {new Date(open.expiresAtMs).toLocaleTimeString()}.{' '}
          {price && <PriceNow price={price} unitCode={contract.unitCode} />}
        </div>
        {signedByMe ? (
          <div className="alert alert-info">
            You signed. Waiting for the other side.
            {network === 'chipnet' &&
              price &&
              (price.by === 'oracle'
                ? ' Our bot answers within seconds, unless the price has moved against it.'
                : ' Our bot signs nothing while the oracle is silent.')}
          </div>
        ) : (
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={busy}
            onClick={() => void run(() => acceptClose(wallet!, contract, side, accepted))}
          >
            Sign and close now
          </button>
        )}
        {open.error && <div className="alert alert-error">{open.error}</div>}
      </>
    );
  } else {
    const propose = (settlementPrice?: string) =>
      void run(async () => {
        if (settlementPrice !== undefined) checkShownPrice(askedAtMs, Date.now());
        const kind = settlementPrice === undefined ? 'refund' : 'early_maturation';
        return proposeClose(wallet!, contract, side, { kind, settlementPrice });
      });
    body = (
      <>
        {price && (price.by !== 'oracle' || price.text !== price.said) && (
          <div className="alert alert-info" style={{ marginBottom: 10 }}>
            <PriceNow price={price} unitCode={contract.unitCode} />
          </div>
        )}
        <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
          {price && price.by !== 'nobody' && (
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={busy}
              onClick={() => propose(String(price.value))}
            >
              Propose early close at {price.by === 'chainlink' && 'Chainlink’s '}
              {price.text} {contract.unitCode}
            </button>
          )}
          <button type="button" className="btn btn-sm" disabled={busy} onClick={() => propose()}>
            Propose refund
          </button>
        </div>
        {noPrice && <div className="alert alert-error">No early close at a price right now. {noPrice}</div>}
      </>
    );
  }

  return (
    <div className="card-subtle" style={{ marginTop: 16 }}>
      <h4 style={{ margin: '0 0 6px' }}>Close early{side ? ` (${side} side)` : ''}</h4>
      <p style={{ color: 'var(--text-muted)', fontSize: '0.84rem', marginTop: 0 }}>
        Both sides can agree to end the contract before maturity. One side proposes and signs, the other signs the
        same transaction, and it pays out immediately to both payout addresses.
      </p>
      {body}
      {error && <div className="alert alert-error">{error}</div>}
    </div>
  );
}

/** Everything the open-source settle tool needs to pay out this contract without this site. */
function saveContractFile(contract: MatchedContract): void {
  const url = URL.createObjectURL(new Blob([JSON.stringify(contract, null, 2)], { type: 'application/json' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = `optn-hedge-contract-${contract.contractAddress.split(':').pop()?.slice(0, 16)}.json`;
  link.click();
  URL.revokeObjectURL(url);
}

/** All of a contract from the list, which is short about the ones that have ended. */
function useWhole(listed: MatchedContract | null): MatchedContract | null {
  const [whole, setWhole] = useState<MatchedContract | null>(null);
  const address = listed && hasEnded(listed) ? listed.contractAddress : null;
  useEffect(() => {
    if (address === null) return;
    let isWanted = true;
    api.getContract(address).then(
      ({ contract }) => isWanted && setWhole(contract),
      // Without an answer the page shows what the list says.
      () => undefined,
    );
    return () => {
      isWanted = false;
    };
  }, [address]);
  return whole?.contractAddress === address ? whole : listed;
}

/** So many contracts are in a list until somebody asks for the rest. */
const NEWEST = 20;

function ContractList({ title, contracts, selected, onSelect }: {
  title: string;
  contracts: MatchedContract[];
  selected: MatchedContract | null;
  onSelect: (address: string) => void;
}) {
  const [showsAll, setShowsAll] = useState(false);
  const shown = showsAll ? contracts : contracts.slice(0, NEWEST);
  return (
    <section className="contract-list">
      <h3>{title}</h3>
      {shown.map(({ contractAddress, unitCode, mode, status }) => (
        <button
          key={contractAddress}
          type="button"
          aria-pressed={contractAddress === selected?.contractAddress}
          onClick={() => onSelect(contractAddress)}
        >
          <span>
            <strong>
              {unitCode}/BCH ({mode.toUpperCase()})
            </strong>
            <span className="tag tag-sky">{status}</span>
          </span>
          <span className="mono">{contractAddress}</span>
        </button>
      ))}
      {shown.length < contracts.length && (
        <button type="button" onClick={() => setShowsAll(true)}>
          Show the other {contracts.length - shown.length}
        </button>
      )}
    </section>
  );
}

export function ContractsPage({
  network,
  contracts: loaded,
  selectedAddress,
  onSelectAddress,
  onContractUpdated,
  identity,
  wallet,
  walletStatus,
  onOpenWallet,
}: ContractsPageProps) {
  const contracts = loaded ?? [];
  const records = loadRecords();
  const isMine = (contract: MatchedContract) =>
    [contract.shortMutualRedeemPublicKey, contract.longMutualRedeemPublicKey].includes(identity?.publicKey ?? '') ||
    myPart(contract, records) !== undefined ||
    // A wallet that is not paired has no keys to compare.
    (wallet?.connected === true && walletSideForContract(wallet, contract) !== null);
  const { mine, others } = sortContracts(contracts, isMine);
  const selected = useWhole(
    contracts.find((c) => c.contractAddress === selectedAddress) ?? mine[0] ?? others[0] ?? null,
  );

  const details = useRef<HTMLDivElement>(null);
  const open = (address: string) => {
    onSelectAddress(address);
    // Once they are drawn. Whoever is far down in the list does not see the details, on any screen.
    requestAnimationFrame(() => {
      const top = details.current?.getBoundingClientRect().top ?? 0;
      if (top < 0 || top > window.innerHeight / 2) details.current?.scrollIntoView({ behavior: 'smooth' });
    });
  };

  const isUnfunded = selected?.status === 'awaiting_funding';
  const isLive = selected?.status === 'funded' || selected?.status === 'settlement_ready';

  const [qrDataUrl, setQrDataUrl] = useState<string>('');
  const [txIdInput, setTxIdInput] = useState('');
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!selected) {
      setQrDataUrl('');
      return;
    }
    QRCode.toDataURL(selected.contractAddress, {
      margin: 1,
      width: 170,
      color: { dark: '#26de81', light: '#0a1017' },
    })
      .then(setQrDataUrl)
      .catch(() => setQrDataUrl(''));
  }, [selected?.contractAddress]);

  const handleRegisterFunding = async () => {
    if (!selected) return;
    setBusy(true);
    setError(null);
    setMsg(null);
    try {
      const res = await api.registerFunding(selected.contractAddress, { fundingTxId: txIdInput.trim() });
      onContractUpdated(res.contract);
      setMsg('The contract is funded. The server watches it from now on.');
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Funding registration failed');
    } finally {
      setBusy(false);
    }
  };

  const handleCheckSettlement = async () => {
    if (!selected) return;
    setBusy(true);
    setError(null);
    setMsg(null);
    try {
      const res = await api.checkSettlement(selected.contractAddress);
      onContractUpdated(res.contract);
      const c = res.contract;
      const ev = c.settlementEvaluation;
      if (c.status === 'settled') {
        setMsg(`Settled (${c.settlementType}) in transaction ${c.settlementTxId}.`);
      } else if (ev?.ready) {
        setMsg(
          `Ready to settle (${ev.reason}): short ${ev.shortPayoutSatoshis} sats, long ${ev.longPayoutSatoshis} sats.`,
        );
      } else if (c.status === 'awaiting_funding') {
        setMsg('The funding transaction is not on the chain yet.');
      } else {
        setMsg('Not yet. The contract has not ended, and the price has not reached a limit.');
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Settlement check failed');
    } finally {
      setBusy(false);
    }
  };

  const handleSettle = async () => {
    if (!selected) return;
    setBusy(true);
    setError(null);
    setMsg(null);
    try {
      const res = await api.settle(selected.contractAddress);
      onContractUpdated(res.contract);
      const { settlementTxId, settlementError } = res.contract;
      if (settlementTxId && !settlementError) setMsg(`Settlement broadcast: ${settlementTxId}`);
      else setError(settlementError ?? 'Settlement was not broadcast.');
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Settlement failed');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div>
      <h2 style={{ marginTop: 0 }}>Matched AnyHedge v0.12 Contracts</h2>

      {contracts.length === 0 ? (
        <div className="card">
          <p style={{ color: 'var(--text-muted)', margin: 0 }}>
            {loaded === null
              ? 'Loading.'
              : 'There are no contracts yet. Take an offer in the auction or in one of the order books to make the first.'}
          </p>
        </div>
      ) : (
        <div className="grid-trade">
          <div className="card">
            {mine.length > 0 && (
              <ContractList title={`Yours (${mine.length})`} contracts={mine} selected={selected} onSelect={open} />
            )}
            {others.length > 0 && (
              <ContractList
                title={mine.length > 0 ? `Everybody else (${others.length})` : `All contracts (${others.length})`}
                contracts={others}
                selected={selected}
                onSelect={open}
              />
            )}
          </div>

          {selected && (
            <div
              className={`card ${selectedAddress !== null || mine.length > 0 ? 'opened-contract' : ''}`}
              ref={details}
              style={{ scrollMarginTop: 100 }}
            >
              <div
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'flex-start',
                  gap: 16,
                  flexWrap: 'wrap',
                }}
              >
                <div style={{ flex: 1, minWidth: 240 }}>
                  <span className="tag tag-green">{selected.status}</span>
                  <h3 style={{ margin: '8px 0 6px' }}>
                    {selected.unitCode}/BCH Contract Details
                  </h3>
                  <div
                    className="mono"
                    style={{
                      fontSize: '0.82rem',
                      wordBreak: 'break-all',
                      color: 'var(--emerald)',
                    }}
                  >
                    {selected.contractAddress}
                  </div>
                </div>
                {qrDataUrl && (
                  <img
                    src={qrDataUrl}
                    alt="Contract P2SH32 QR"
                    style={{
                      borderRadius: 8,
                      border: '1px solid var(--border)',
                    }}
                  />
                )}
              </div>

              <div className="stat-grid" style={{ marginTop: 16 }}>
                <div className="stat-box">
                  <div className="k">Start Price</div>
                  <div className="v mono">
                    {selected.humanStartPrice} {selected.unitCode}
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Nominal Value</div>
                  <div className="v mono">{selected.nominalUnits} units</div>
                </div>
                <div className="stat-box">
                  <div className="k">Contract Locked Sats</div>
                  <div className="v mono">
                    {Number(selected.payoutSats).toLocaleString()} sats
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Short Total Required</div>
                  <div className="v mono">
                    {Number(
                      selected.shortRequiredFundingSatoshis,
                    ).toLocaleString()}{' '}
                    sats
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Long Total Required</div>
                  <div className="v mono">
                    {Number(
                      selected.longRequiredFundingSatoshis,
                    ).toLocaleString()}{' '}
                    sats
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Maturity (UTC)</div>
                  <div className="v mono">
                    {new Date(Number(selected.maturityTimestamp) * 1000).toISOString().slice(0, 16).replace('T', ' ')}
                  </div>
                </div>
              </div>

              <FeeBreakdown
                outputs={selected.devFeeOutputs}
                totalSats={selected.totalDevFeeSatoshis}
              />

              <WalletFunding
                contract={selected}
                wallet={wallet}
                walletStatus={walletStatus}
                onOpenWallet={onOpenWallet}
                onContractUpdated={onContractUpdated}
              />

              <MutualClose
                key={selected.contractAddress}
                network={network}
                contract={selected}
                wallet={wallet}
                walletStatus={walletStatus}
                onOpenWallet={onOpenWallet}
                onContractUpdated={onContractUpdated}
              />

              <div className="card-subtle" style={{ marginTop: 16 }}>
                <h4 style={{ margin: '0 0 8px' }}>On the chain</h4>
                <p className="muted" style={{ fontSize: '0.84rem', marginTop: 0 }}>
                  The server finds the funding transaction, checks its amounts, and pays the contract out by itself: at
                  the end, or as soon as the price reaches a limit.
                </p>

                {isUnfunded && (
                  <div className="field" style={{ marginTop: 0 }}>
                    <label htmlFor="funding-txid">Funding transaction, if the server does not find it</label>
                    <input
                      id="funding-txid"
                      className="input mono"
                      value={txIdInput}
                      onChange={(e) => setTxIdInput(e.target.value)}
                      placeholder="Leave empty to search the contract address"
                    />
                  </div>
                )}

                {selected.fundingIssue && isUnfunded && (
                  <div className="alert alert-error">{selected.fundingIssue}</div>
                )}
                {selected.settlementError && selected.status !== 'settled' && (
                  <div className="alert alert-error">{selected.settlementError}</div>
                )}
                {selected.fundingTxId && (
                  <p style={{ fontSize: '0.84rem' }}>
                    Funded in <TxLink txid={selected.fundingTxId} network={network} />
                  </p>
                )}
                {selected.status === 'settlement_ready' && selected.settlementTxId && (
                  <div className="alert alert-info">
                    Paid out in <TxLink txid={selected.settlementTxId} network={network} />. No chain server took it, so
                    nodes of the network got it directly. The contract counts as settled when a chain server shows it.
                  </div>
                )}
                {selected.status === 'settled' && selected.settlementTxId && (
                  <div className="alert alert-success">
                    Settled ({selected.settlementType}): <TxLink txid={selected.settlementTxId} network={network} />
                  </div>
                )}
                {error && <div className="alert alert-error">{error}</div>}
                {msg && <div className="alert alert-info">{msg}</div>}

                <div style={{ display: 'flex', gap: 10, marginTop: 12, flexWrap: 'wrap' }}>
                  {isUnfunded && (
                    <button type="button" className="btn btn-sm" disabled={busy} onClick={handleRegisterFunding}>
                      Look for the funding
                    </button>
                  )}
                  {isLive && (
                    <button type="button" className="btn btn-sm" disabled={busy} onClick={handleCheckSettlement}>
                      Can it pay out now?
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-sm"
                    title="Keep this file: it settles the contract without this site"
                    onClick={() => saveContractFile(selected)}
                  >
                    Save contract file
                  </button>
                  {selected.status === 'settlement_ready' && (
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      disabled={busy}
                      onClick={handleSettle}
                    >
                      Broadcast Settlement
                    </button>
                  )}
                </div>
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
