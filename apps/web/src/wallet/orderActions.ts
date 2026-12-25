import { api } from '../api';
import { loadCore } from '../core/core';
import type { ContractSide, SeriesOrder } from '../types';
import { saveOrderRecord, type LocalOrderRecord } from './records';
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
  const { order } = await api.submitOrder({ ...asked, signature });
  saveOrderRecord({ ...terms, orderId: asked.id, publicKey, coins: outpoints, placedAtMs: Date.now() });
  return order;
}

export async function cancelOrder(wallet: WizardConnectWallet, record: LocalOrderRecord): Promise<SeriesOrder> {
  const [core, held] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const { orderId, coins, publicKey } = record;
  const [own] = ownFirst(held.filter((coin) => coins.includes(outpointOf(coin))), publicKey);
  const signature = await signProof(wallet, core('proveCancel', { orderId, coins: [own] }));
  return (await api.cancelOrder(orderId, signature)).order;
}
