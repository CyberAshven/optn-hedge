import { api, type OptionRecord } from '../api';
import { loadCore, type DollarToken, type Draft, type Holding, type Network, type OwnedCoin } from '../core/core';
import { assetsOf, bchText, dollarText, rightText, sidesText, timeText, type ReadForm, type Swap } from '../options';
import type { HdPathName, WizardConnectWallet } from './wizardConnect';

/**
 * Writing, buying, using and cancelling options. This page builds every transaction itself, from the terms it shows.
 * If a server lies about an option, the network refuses the transaction and nobody loses a coin.
 */

const holding = ({ txid, vout, satoshis, token }: Holding): Holding => ({ txid, vout, satoshis, ...(token && { token }) });

/** Every BCH and token coin on the wallet's addresses. */
export async function walletCoins(wallet: WizardConnectWallet): Promise<OwnedCoin[]> {
  const keys = new Map(wallet.addresses().map(({ address, publicKeyHex }) => [address, publicKeyHex]));
  const { utxos } = await api.chainUtxos([...keys.keys()], true);
  return utxos.flatMap((coin) => {
    const publicKey = keys.get(coin.address);
    return publicKey === undefined ? [] : [{ ...holding(coin), publicKey }];
  });
}

async function sign(wallet: WizardConnectWallet, draft: Draft): Promise<string> {
  const { parseExtendedJson } = await import('@wizardconnect/core');
  const request = parseExtendedJson(draft.request) as {
    transaction: string;
    sourceOutputs: Array<Record<string, unknown>>;
    userPrompt: string;
  };
  const addresses = wallet.addresses();
  const inputPaths = draft.signers.map(([index, publicKey]): [number, HdPathName, number] => {
    const owner = addresses.find(({ publicKeyHex }) => publicKeyHex === publicKey);
    if (!owner) throw new Error('This wallet does not hold the key of this option.');
    return [index, owner.path, owner.index];
  });
  return wallet.signTransaction({
    transactionHex: request.transaction,
    sourceOutputs: request.sourceOutputs,
    inputPaths,
    userPrompt: request.userPrompt,
  });
}

/** Locks the collateral of one or more equal options and lists them. */
export async function writeOptions(
  wallet: WizardConnectWallet,
  { swap, premium, offerSeconds, holdSeconds, lots }: Exclude<ReadForm, { problem: string }>,
  token: DollarToken,
): Promise<OptionRecord[]> {
  const [core, coins] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const { collateral, strike } = assetsOf(swap, token);
  const now = Math.floor(Date.now() / 1000);
  const { locked, paid } = sidesText(swap, token);
  const draft = core('offerOption', {
    terms: {
      writerPubkey: wallet.identity().publicKeyHex,
      premiumSatoshis: premium.toString(),
      offerEnd: now + offerSeconds,
      expiry: now + holdSeconds,
      strike,
    },
    collateral,
    lots,
    wallet: coins,
    prompt: `Lock ${locked} in ${lots === 1 ? 'an option' : `each of ${lots} options`}. Until ${timeText(now + holdSeconds)} a buyer may pay you ${paid} for it.`,
  });
  return (await api.submitOptions({ transactionHex: await sign(wallet, draft) })).options;
}

async function spend(wallet: WizardConnectWallet, option: OptionRecord, draft: Draft): Promise<OptionRecord> {
  return (await api.submitOptionSpend(option.id, await sign(wallet, draft))).option;
}

export async function buyOption(
  wallet: WizardConnectWallet,
  option: OptionRecord,
  swap: Swap,
  token: DollarToken,
): Promise<OptionRecord> {
  const [core, coins] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const { terms, coin } = option;
  const prompt = `Pay ${bchText(BigInt(terms.premiumSatoshis))} for the right to ${rightText(swap, token)} until ${timeText(terms.expiry)}`;
  return spend(wallet, option, core('takeOption', { terms, coin, wallet: coins, prompt }));
}

export async function exerciseOption(
  wallet: WizardConnectWallet,
  option: OptionRecord,
  swap: Swap,
  token: DollarToken,
): Promise<OptionRecord> {
  const [core, coins] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const { terms, coin, holderPubkey: holder } = option;
  if (!holder) throw new Error('Nobody has bought this option.');
  const prompt = `Use your option: ${rightText(swap, token)}`;
  return spend(wallet, option, core('exerciseOption', { terms, holder, coin, wallet: coins, prompt }));
}

export async function cancelOption(
  wallet: WizardConnectWallet,
  option: OptionRecord,
  swap: Swap,
  token: DollarToken,
): Promise<OptionRecord> {
  const core = await loadCore();
  const { terms, coin } = option;
  const prompt = `Take back your option offer with ${sidesText(swap, token).locked}`;
  return spend(wallet, option, core('cancelOption', { terms, coin, prompt }));
}

/** Takes one share out of the faucet for test dollars. Returns how many that were. */
export async function claimTestDollars(
  wallet: WizardConnectWallet,
  network: Network,
  token: DollarToken,
): Promise<string> {
  const core = await loadCore();
  const { address, perClaim } = core('faucet', { network });
  const [coins, { utxos }] = await Promise.all([walletCoins(wallet), api.chainUtxos([address], true)]);
  const filled = utxos.filter(
    (coin) => coin.token?.category === token.category && BigInt(coin.token.amount) > BigInt(perClaim),
  );
  if (filled.length === 0) throw new Error('There are no test dollars left.');
  // A random one, so that two people who ask at the same time rarely spend the same coin.
  const coin = holding(filled[Math.floor(Math.random() * filled.length)]);
  const share = dollarText(BigInt(perClaim), token);
  const draft = core('claimTestDollars', { coin, wallet: coins, prompt: `Get ${share}. They are worth nothing.` });
  await api.claimTestDollars(await sign(wallet, draft));
  return share;
}
