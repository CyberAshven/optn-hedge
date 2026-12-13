import {
  binToHex,
  cashAddressToLockingBytecode,
  encodeTransaction,
} from '@bitauth/libauth';
import {
  PROOF_SIGNATURE_PREFIX,
  buildProofTransaction,
  cancelSigningDigest,
  fundingInputsSigningDigest,
  orderSigningDigest,
  type ContractSide,
  type MatchedContract,
  type MutualCloseKind,
  type SeriesOrder,
} from '@optn-hedge/shared';
import { api } from '../api';
import type { HdPathName, WalletAddress, WizardConnectWallet } from './wizardConnect';

export interface WalletCoin {
  txid: string;
  vout: number;
  satoshis: bigint;
  owner: WalletAddress;
}

/** What this browser remembers about an order it placed (needed to cancel and fund). */
export interface LocalOrderRecord {
  orderId: string;
  seriesId: string;
  side: ContractSide;
  identity: { path: HdPathName; index: number; publicKeyHex: string; address: string };
  coins: Array<{ outpoint: string; path: HdPathName; index: number; satoshis: string }>;
  placedAtMs: number;
}

const ORDERS_KEY = 'optn_hedge_auction_orders_v1';

export function loadOrderRecords(): Record<string, LocalOrderRecord> {
  try {
    return JSON.parse(localStorage.getItem(ORDERS_KEY) ?? '{}') as Record<string, LocalOrderRecord>;
  } catch {
    return {};
  }
}

function saveOrderRecord(record: LocalOrderRecord): void {
  const all = loadOrderRecords();
  all[record.orderId] = record;
  localStorage.setItem(ORDERS_KEY, JSON.stringify(all));
}

const outpointOf = (coin: { txid: string; vout: number }) => `${coin.txid}:${coin.vout}`;

function lockingBytecode(address: string): Uint8Array {
  const decoded = cashAddressToLockingBytecode(address);
  if (typeof decoded === 'string') throw new Error(decoded);
  return decoded.bytecode;
}

/** Unspent plain-BCH coins on the wallet's scanned receive and change addresses. */
export async function loadWalletCoins(wallet: WizardConnectWallet): Promise<WalletCoin[]> {
  const addresses = wallet.addresses();
  const byAddress = new Map(addresses.map((a) => [a.address, a]));
  const { utxos } = await api.chainUtxos(addresses.map((a) => a.address));
  return utxos
    .filter((u) => byAddress.has(u.address))
    .map((u) => ({
      txid: u.txid,
      vout: u.vout,
      satoshis: BigInt(u.satoshis),
      owner: byAddress.get(u.address)!,
    }));
}

/** Largest coins first until `required` is covered. The first coin's key becomes the identity. */
export function selectCoins(coins: ReadonlyArray<WalletCoin>, required: bigint): WalletCoin[] {
  const sorted = [...coins].sort((a, b) => (b.satoshis > a.satoshis ? 1 : b.satoshis < a.satoshis ? -1 : 0));
  const picked: WalletCoin[] = [];
  let total = 0n;
  for (const coin of sorted) {
    if (total >= required || picked.length >= 20) break;
    picked.push(coin);
    total += coin.satoshis;
  }
  if (total < required) {
    throw new Error(
      `The wallet holds ${total} sats in usable coins; ${required} sats are needed. Add funds or lower the size.`,
    );
  }
  return picked;
}

/**
 * Has the wallet sign a never-mined proof tx spending `coins` (identity coin
 * first) to an OP_RETURN committing to `digest`; returns `proof:<tx hex>`.
 */
async function signProof(
  wallet: WizardConnectWallet,
  coins: ReadonlyArray<WalletCoin>,
  digest: Uint8Array,
  userPrompt: string,
): Promise<string> {
  const template = buildProofTransaction({
    coins: coins.map((coin) => ({
      txid: coin.txid,
      vout: coin.vout,
      satoshis: coin.satoshis,
      lockingBytecode: lockingBytecode(coin.owner.address),
    })),
    digest,
    changeLockingBytecode: lockingBytecode(coins[0].owner.address),
  });
  const signed = await wallet.signTransaction({
    transactionHex: binToHex(encodeTransaction(template.transaction)),
    sourceOutputs: template.sourceOutputs as unknown as Array<Record<string, unknown>>,
    inputPaths: coins.map((coin, index) => [index, coin.owner.path, coin.owner.index]),
    userPrompt,
  });
  return `${PROOF_SIGNATURE_PREFIX}${signed}`;
}

function randomId(): string {
  const bytes = new Uint8Array(8);
  crypto.getRandomValues(bytes);
  return `ord-${binToHex(bytes)}`;
}

export async function placeOrder(
  wallet: WizardConnectWallet,
  args: { seriesId: string; side: ContractSide; lots: number; limitPremiumBps: number },
): Promise<SeriesOrder> {
  const { satoshis } = await api.requiredFunds(args.seriesId, args.side, args.lots, args.limitPremiumBps);
  const coins = selectCoins(await loadWalletCoins(wallet), BigInt(satoshis));
  const identity = coins[0].owner;
  const terms = {
    id: randomId(),
    seriesId: args.seriesId,
    side: args.side,
    lots: args.lots,
    limitPremiumBps: args.limitPremiumBps,
    traderPubkey: identity.publicKeyHex,
    fundingOutpoints: coins.map(outpointOf),
  };
  const signature = await signProof(
    wallet,
    coins,
    orderSigningDigest(terms),
    `Sign OPTN Hedge order: ${args.side} ${args.lots} lots of ${args.seriesId}. This proof is never broadcast.`,
  );
  const { order } = await api.submitOrder({ ...terms, signature });
  saveOrderRecord({
    orderId: order.id,
    seriesId: order.seriesId,
    side: order.side,
    identity: { ...identity },
    coins: coins.map((coin) => ({
      outpoint: outpointOf(coin),
      path: coin.owner.path,
      index: coin.owner.index,
      satoshis: coin.satoshis.toString(),
    })),
    placedAtMs: Date.now(),
  });
  return order;
}

/** The order's coins that are still unspent, identity coin first. */
async function orderCoins(wallet: WizardConnectWallet, record: LocalOrderRecord): Promise<WalletCoin[]> {
  const wanted = new Set(record.coins.map((c) => c.outpoint));
  const live = (await loadWalletCoins(wallet)).filter((coin) => wanted.has(outpointOf(coin)));
  const identityCoin = live.find((coin) => coin.owner.publicKeyHex === record.identity.publicKeyHex);
  if (!identityCoin) {
    throw new Error('The coin on this order\'s identity address has been spent; the wallet cannot prove the order key.');
  }
  return [identityCoin, ...live.filter((coin) => coin !== identityCoin)];
}

export async function cancelOrder(wallet: WizardConnectWallet, record: LocalOrderRecord): Promise<SeriesOrder> {
  const coins = await orderCoins(wallet, record);
  const signature = await signProof(
    wallet,
    coins.slice(0, 1),
    cancelSigningDigest(record.orderId),
    `Cancel OPTN Hedge order ${record.orderId}. This proof is never broadcast.`,
  );
  return (await api.cancelOrder(record.orderId, signature)).order;
}

/** The side and local order record of a batch contract this browser is part of. */
export function mySide(
  contract: MatchedContract,
  records: Record<string, LocalOrderRecord>,
): { side: ContractSide; record: LocalOrderRecord } | null {
  if (contract.shortOrderId && records[contract.shortOrderId]) {
    return { side: 'short', record: records[contract.shortOrderId] };
  }
  if (contract.longOrderId && records[contract.longOrderId]) {
    return { side: 'long', record: records[contract.longOrderId] };
  }
  return null;
}

/** Step 1 of funding: commit the order's coins (and change address) to this contract. */
export async function commitFundingInputs(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  side: ContractSide,
  record: LocalOrderRecord,
): Promise<MatchedContract> {
  const coins = await orderCoins(wallet, record);
  const outpoints = coins.map(outpointOf);
  const changeAddress = record.identity.address;
  const signature = await signProof(
    wallet,
    coins,
    fundingInputsSigningDigest({ contractAddress: contract.contractAddress, side, outpoints, changeAddress }),
    `Commit coins to fund OPTN Hedge contract (${side}). This proof is never broadcast.`,
  );
  return (
    await api.submitFundingInputs(contract.contractAddress, {
      side,
      outpoints,
      changeAddress,
      signature,
    })
  ).contract;
}

/** Step 2 of funding: sign this side's inputs of the server-built funding tx. */
export async function signFunding(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  side: ContractSide,
  record: LocalOrderRecord,
): Promise<MatchedContract> {
  const json = contract.fundingSession?.walletConnectRequests?.[side];
  if (!json) throw new Error('The funding transaction is not ready yet.');
  const { parseExtendedJson } = await import('@wizardconnect/core');
  const request = parseExtendedJson(json) as {
    transaction: string;
    sourceOutputs: Array<{ outpointTransactionHash: Uint8Array; outpointIndex: number } & Record<string, unknown>>;
    userPrompt?: string;
  };
  const mine = new Map(record.coins.map((c) => [c.outpoint, c]));
  const inputPaths: Array<[number, HdPathName, number]> = [];
  request.sourceOutputs.forEach((so, index) => {
    const coin = mine.get(`${binToHex(so.outpointTransactionHash)}:${so.outpointIndex}`);
    if (coin) inputPaths.push([index, coin.path, coin.index]);
  });
  if (inputPaths.length === 0) throw new Error('None of the funding inputs belong to this wallet.');
  const signedTransactionHex = await wallet.signTransaction({
    transactionHex: request.transaction,
    sourceOutputs: request.sourceOutputs,
    inputPaths,
    userPrompt: request.userPrompt ?? `Fund OPTN Hedge contract (${side})`,
  });
  return (await api.submitFundingSignature(contract.contractAddress, { side, signedTransactionHex })).contract;
}


/** The side whose mutual-redeem key this wallet holds, and where that key lives. */
export function walletSideForContract(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
): { side: ContractSide; key: WalletAddress } | null {
  for (const key of wallet.addresses()) {
    if (key.publicKeyHex === contract.shortMutualRedeemPublicKey) return { side: 'short', key };
    if (key.publicKeyHex === contract.longMutualRedeemPublicKey) return { side: 'long', key };
  }
  return null;
}

/**
 * Signs a mutual early close with the wallet and submits it. With `terms`,
 * this proposes new terms; without, it signs the open proposal.
 */
export async function signMutualClose(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  terms?: { kind: MutualCloseKind; settlementPrice?: string },
): Promise<MatchedContract> {
  const mine = walletSideForContract(wallet, contract);
  if (!mine) throw new Error("This wallet does not hold either side's key for this contract.");
  let json: string;
  let settlementPrice = terms?.settlementPrice;
  if (terms) {
    const { preview } = await api.mutualClosePreview(contract.contractAddress, terms.kind, terms.settlementPrice);
    json = preview.walletConnectRequests[mine.side];
    settlementPrice = preview.settlementPrice;
  } else {
    const open = contract.mutualClose;
    if (!open || open.status !== 'collecting_signatures') throw new Error('There is no open close proposal.');
    json = open.walletConnectRequests[mine.side];
  }
  const { parseExtendedJson } = await import('@wizardconnect/core');
  const request = parseExtendedJson(json) as {
    transaction: string;
    sourceOutputs: Array<Record<string, unknown>>;
    userPrompt?: string;
  };
  const signedTransactionHex = await wallet.signTransaction({
    transactionHex: request.transaction,
    sourceOutputs: request.sourceOutputs,
    inputPaths: [[0, mine.key.path, mine.key.index]],
    userPrompt: request.userPrompt ?? 'Close OPTN Hedge contract early',
  });
  return (
    await api.submitMutualClose(contract.contractAddress, {
      side: mine.side,
      ...(terms ? { kind: terms.kind, settlementPrice } : {}),
      signedTransactionHex,
    })
  ).contract;
}
