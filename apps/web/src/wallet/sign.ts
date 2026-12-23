import { api } from '../api';
import type { Draft, Holding, OwnedCoin } from '../core/core';
import type { HdPathName, WizardConnectWallet } from './wizardConnect';

export const holding = ({ txid, vout, satoshis, token }: Holding): Holding => ({
  txid,
  vout,
  satoshis,
  ...(token && { token }),
});

export const outpointOf = ({ txid, vout }: Holding): string => `${txid}:${vout}`;

export const nowSeconds = (): number => Math.floor(Date.now() / 1000);

/** Every BCH and token coin on the wallet's addresses. */
export async function walletCoins(wallet: WizardConnectWallet): Promise<OwnedCoin[]> {
  const keys = new Map(wallet.addresses().map(({ address, publicKeyHex }) => [address, publicKeyHex]));
  const { utxos } = await api.chainUtxos([...keys.keys()], true);
  return utxos.flatMap((coin) => {
    const publicKey = keys.get(coin.address);
    return publicKey === undefined ? [] : [{ ...holding(coin), publicKey }];
  });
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
