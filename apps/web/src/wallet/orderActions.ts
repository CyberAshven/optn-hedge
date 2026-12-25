import { ServerAway, api } from '../api';
import { loadCore } from '../core/core';
import type { ContractSide, SeriesOrder } from '../types';
import { forgetOrderRecord, saveOrderRecord, type LocalOrderRecord } from './records';
import { coinsWith, outpointOf, ownFirst, signProof, walletCoins } from './sign';
import type { WizardConnectWallet } from './wizardConnect';

/** Orders of the auction. */

function randomId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(8));
  return `ord-${Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')}`;
}

export async function placeOrder(
  wallet: WizardConnectWallet,
  terms: { seriesId: string; side: ContractSide; lots: number; limitPremiumBps: number },
): Promise<SeriesOrder> {
  const [core, { satoshis }] = await Promise.all([
    loadCore(),
    api.requiredFunds(terms.seriesId, terms.side, terms.lots, terms.limitPremiumBps),
  ]);
  const coins = await coinsWith(core, wallet, satoshis);
  const publicKey = coins[0].publicKey;
  const outpoints = coins.map(outpointOf);
  const asked = { ...terms, id: randomId(), traderPubkey: publicKey, fundingOutpoints: outpoints };
  const signature = await signProof(wallet, core('proveOrder', { order: asked, coins }));
  // Kept before it goes out: when the answer gets lost, the order may be in the book all the same.
  saveOrderRecord({ ...terms, orderId: asked.id, publicKey, coins: outpoints, placedAtMs: Date.now() });
  try {
    return (await api.submitOrder({ ...asked, signature })).order;
  } catch (error) {
    if (!(error instanceof ServerAway)) forgetOrderRecord(asked.id);
    throw error;
  }
}

export async function cancelOrder(wallet: WizardConnectWallet, record: LocalOrderRecord): Promise<SeriesOrder> {
  const [core, held] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const { orderId, publicKey } = record;
  // Any coin of the key shows whose order it is. That of the order may be in a contract, when a part of it is filled.
  const [own] = ownFirst(held, publicKey);
  const signature = await signProof(wallet, core('proveCancel', { orderId, coins: [own] }));
  return (await api.cancelOrder(orderId, signature)).order;
}
