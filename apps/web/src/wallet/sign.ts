import { api } from '../api';
import type { Core, Draft, Holding, OwnedCoin } from '../core/core';
import type { HdPathName, WizardConnectWallet } from './wizardConnect';

export const holding = ({ txid, vout, satoshis, token }: Holding): Holding => ({
  txid,
  vout,
  satoshis,
  ...(token && { token }),
});

export const outpointOf = ({ txid, vout }: Pick<Holding, 'txid' | 'vout'>): string => `${txid}:${vout}`;

export const nowSeconds = (): number => Math.floor(Date.now() / 1000);

async function listCoins(wallet: WizardConnectWallet): Promise<Array<{ coin: OwnedCoin; inUse?: boolean }>> {
  const keys = new Map(wallet.addresses().map(({ address, publicKeyHex }) => [address, publicKeyHex]));
  const { utxos } = await api.chainUtxos([...keys.keys()], true);
  return utxos.flatMap(({ address, inUse, ...coin }) => {
    const publicKey = keys.get(address);
    return publicKey === undefined ? [] : [{ coin: { ...holding(coin), publicKey }, inUse }];
  });
}

/** Every BCH and token coin on the wallet's addresses. */
export const walletCoins = async (wallet: WizardConnectWallet): Promise<OwnedCoin[]> =>
  (await listCoins(wallet)).map(({ coin }) => coin);

/** Those that no open order and no contract waits for. */
export const freeCoins = async (wallet: WizardConnectWallet): Promise<OwnedCoin[]> =>
  (await listCoins(wallet)).flatMap(({ coin, inUse }) => (inUse ? [] : [coin]));

/** Free coins that hold `satoshis` together. With a `publicKey` one of that key comes first. */
export async function coinsWith(
  core: Core,
  wallet: WizardConnectWallet,
  satoshis: string,
  publicKey?: string,
): Promise<OwnedCoin[]> {
  const listed = await listCoins(wallet);
  const free = listed.flatMap(({ coin, inUse }) => (inUse ? [] : [coin]));
  try {
    return core('chooseCoins', { wallet: free, satoshis, publicKey });
  } catch (error) {
    const inUse = listed.length - free.length;
    const more = inUse > 0 ? ` Coins that wait for your orders and contracts do not count: ${inUse}.` : '';
    throw new Error(`${error instanceof Error ? error.message : String(error)}${more}`);
  }
}

/** These coins with one of this key first, which stands for the trader. */
export function ownFirst(coins: OwnedCoin[], publicKey: string): OwnedCoin[] {
  const own = coins.find((coin) => coin.publicKey === publicKey);
  if (!own) {
    throw new Error('The coin on the address of this order has been spent, so the wallet cannot prove whose order it is.');
  }
  return [own, ...coins.filter((coin) => coin !== own)];
}

/** Where a key of this wallet is. */
export function keyOf(wallet: WizardConnectWallet, publicKey: string) {
  const owner = wallet.addresses().find(({ publicKeyHex }) => publicKeyHex === publicKey);
  if (!owner) throw new Error('This wallet does not hold the key that has to sign this.');
  return owner;
}

/** Has the wallet sign what the core built or checked. Returns the signed transaction. */
export async function sign(wallet: WizardConnectWallet, draft: Draft): Promise<string> {
  const { parseExtendedJson } = await import('@wizardconnect/core');
  const request = parseExtendedJson(draft.request) as {
    transaction: string;
    sourceOutputs: Array<Record<string, unknown>>;
    userPrompt: string;
  };
  const inputPaths = draft.signers.map(([index, publicKey]): [number, HdPathName, number] => {
    const { path, index: addressIndex } = keyOf(wallet, publicKey);
    return [index, path, addressIndex];
  });
  return wallet.signTransaction({
    transactionHex: request.transaction,
    sourceOutputs: request.sourceOutputs,
    inputPaths,
    userPrompt: request.userPrompt,
  });
}

/** Has the wallet sign a transaction that nobody can mine. Wallets sign nothing else. */
export const signProof = async (wallet: WizardConnectWallet, draft: Draft): Promise<string> =>
  `proof:${await sign(wallet, draft)}`;
