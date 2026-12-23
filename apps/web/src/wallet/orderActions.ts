import { api } from '../api';
import { loadCore, type Core, type Draft, type OwnedCoin } from '../core/core';
import type {
  ContractSide,
  MatchedContract,
  MutualCloseKind,
  MutualCloseState,
  OraclePriceTick,
  SeriesOrder,
} from '../types';
import { keyOf, nowSeconds, outpointOf, sign, walletCoins } from './sign';
import type { WizardConnectWallet } from './wizardConnect';

/**
 * Orders of the auction, funding the contracts it makes, and closing a contract early. A contract and its funding
 * transaction come from the server, so the core compares them with the order this browser remembers.
 */

/** What this browser remembers about an order it placed: enough to cancel it and to check what comes of it. */
export interface LocalOrderRecord {
  orderId: string;
  seriesId: string;
  side: ContractSide;
  lots: number;
  limitPremiumBps: number;
  publicKey: string;
  /** Outpoints. */
  coins: string[];
  placedAtMs: number;
}

const ORDERS_KEY = 'optn_hedge_auction_orders_v2';

export function loadOrderRecords(): Record<string, LocalOrderRecord> {
  try {
    return JSON.parse(localStorage.getItem(ORDERS_KEY) ?? '{}') as Record<string, LocalOrderRecord>;
  } catch {
    return {};
  }
}

function saveOrderRecord(record: LocalOrderRecord): void {
  localStorage.setItem(ORDERS_KEY, JSON.stringify({ ...loadOrderRecords(), [record.orderId]: record }));
}

/** Has the wallet sign a transaction that nobody can mine. Wallets sign nothing else. */
const signProof = async (wallet: WizardConnectWallet, draft: Draft): Promise<string> =>
  `proof:${await sign(wallet, draft)}`;

function randomId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(8));
  return `ord-${Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')}`;
}

export async function placeOrder(
  wallet: WizardConnectWallet,
  terms: { seriesId: string; side: ContractSide; lots: number; limitPremiumBps: number },
): Promise<SeriesOrder> {
  const [core, held, { satoshis }] = await Promise.all([
    loadCore(),
    walletCoins(wallet),
    api.requiredFunds(terms.seriesId, terms.side, terms.lots, terms.limitPremiumBps),
  ]);
  const coins = core('chooseCoins', { wallet: held, satoshis });
  const publicKey = coins[0].publicKey;
  const outpoints = coins.map(outpointOf);
  const asked = { ...terms, id: randomId(), traderPubkey: publicKey, fundingOutpoints: outpoints };
  const signature = await signProof(wallet, core('proveOrder', { order: asked, coins }));
  const { order } = await api.submitOrder({ ...asked, signature });
  saveOrderRecord({ ...terms, orderId: asked.id, publicKey, coins: outpoints, placedAtMs: Date.now() });
  return order;
}

/** The order's coins that are still there, one of its key first. */
async function orderCoins(wallet: WizardConnectWallet, { coins, publicKey }: LocalOrderRecord): Promise<OwnedCoin[]> {
  const left = (await walletCoins(wallet)).filter((coin) => coins.includes(outpointOf(coin)));
  const own = left.find((coin) => coin.publicKey === publicKey);
  if (!own) {
    throw new Error('The coin on the address of this order has been spent, so the wallet cannot prove whose order it is.');
  }
  return [own, ...left.filter((coin) => coin !== own)];
}

export async function cancelOrder(wallet: WizardConnectWallet, record: LocalOrderRecord): Promise<SeriesOrder> {
  const [core, [own]] = await Promise.all([loadCore(), orderCoins(wallet, record)]);
  const { orderId } = record;
  const signature = await signProof(wallet, core('proveCancel', { orderId, coins: [own] }));
  return (await api.cancelOrder(orderId, signature)).order;
}

/** The order of this browser that a contract came from. */
export function myOrder(
  { shortOrderId, longOrderId }: MatchedContract,
  records: Record<string, LocalOrderRecord>,
): LocalOrderRecord | undefined {
  return records[shortOrderId ?? ''] ?? records[longOrderId ?? ''];
}

/** The newest price of the oracle that settles a contract. The core checks who signed it. */
async function tickOf({ oraclePublicKey }: MatchedContract): Promise<OraclePriceTick> {
  const { oracles } = await api.getOracles();
  const tick = oracles.find(({ publicKey }) => publicKey === oraclePublicKey)?.latestTick;
  if (!tick) throw new Error('There is no oracle price right now. Try again in a minute.');
  return tick;
}

/** The contract next to the order it came from, for the core to compare. */
async function matchedWith(wallet: WizardConnectWallet, contract: MatchedContract, record: LocalOrderRecord) {
  const [core, coins, tick] = await Promise.all([loadCore(), orderCoins(wallet, record), tickOf(contract)]);
  const { seriesId, side, lots, limitPremiumBps, publicKey } = record;
  const changeAddress = keyOf(wallet, publicKey).address;
  const matched = { contract, seriesId, side, lots, limitPremiumBps, coins, changeAddress, tick, now: nowSeconds() };
  return { core, matched };
}

/** Step 1 of funding: commit the order's coins (and change address) to this contract. */
export async function commitFundingInputs(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  record: LocalOrderRecord,
): Promise<MatchedContract> {
  const { core, matched } = await matchedWith(wallet, contract, record);
  const signature = await signProof(wallet, core('commitCoins', matched));
  const { side, coins, changeAddress } = matched;
  const body = { side, outpoints: coins.map(outpointOf), changeAddress, signature };
  return (await api.submitFundingInputs(contract.contractAddress, body)).contract;
}

/** Step 2 of funding: sign this side's inputs of the transaction the server built from the coins of both sides. */
export async function signFunding(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  record: LocalOrderRecord,
): Promise<MatchedContract> {
  const { core, matched } = await matchedWith(wallet, contract, record);
  const signedTransactionHex = await sign(wallet, core('fundContract', matched));
  const body = { side: record.side, signedTransactionHex };
  return (await api.submitFundingSignature(contract.contractAddress, body)).contract;
}

/** The side of a contract whose key this wallet holds. */
export function walletSideForContract(
  wallet: WizardConnectWallet,
  { shortMutualRedeemPublicKey, longMutualRedeemPublicKey }: MatchedContract,
): ContractSide | null {
  const keys = wallet.addresses().map(({ publicKeyHex }) => publicKeyHex);
  if (keys.includes(shortMutualRedeemPublicKey)) return 'short';
  return keys.includes(longMutualRedeemPublicKey) ? 'long' : null;
}

/** What an early close on the proposed terms pays, computed here. */
export const planClose = (
  core: Core,
  contract: MatchedContract,
  side: ContractSide,
  { kind, settlementPrice }: Pick<MutualCloseState, 'kind' | 'settlementPrice'>,
) => core('closeContract', { contract, kind, settlementPrice, side });

/** Proposes to close a contract early, at the oracle's newest price or by returning what both sides put in. */
export async function proposeClose(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  side: ContractSide,
  kind: MutualCloseKind,
): Promise<MatchedContract> {
  const core = await loadCore();
  const { oraclePublicKey } = contract;
  const settlementPrice =
    kind === 'refund'
      ? undefined
      : String(core('signedPrice', { oraclePublicKey, tick: await tickOf(contract), now: nowSeconds() }));
  const signedTransactionHex = await sign(wallet, planClose(core, contract, side, { kind, settlementPrice }));
  const body = { side, kind, settlementPrice, signedTransactionHex };
  return (await api.submitMutualClose(contract.contractAddress, body)).contract;
}

/** Signs what the other side proposed: the very transaction whose payouts the page shows. */
export async function acceptClose(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  side: ContractSide,
  plan: Draft,
): Promise<MatchedContract> {
  const signedTransactionHex = await sign(wallet, plan);
  return (await api.submitMutualClose(contract.contractAddress, { side, signedTransactionHex })).contract;
}
