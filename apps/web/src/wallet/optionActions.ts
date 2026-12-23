import { api, type OptionRecord } from '../api';
import { loadCore, type DollarToken, type Draft, type Network } from '../core/core';
import { assetsOf, dollarText, sidesText, timeText, type ReadForm } from '../options';
import { holding, sign, walletCoins } from './sign';
import type { WizardConnectWallet } from './wizardConnect';

/**
 * Writing, buying, using and cancelling options, several with one signature. This page builds every transaction itself,
 * from the terms it shows. If a server lies about an option, the network refuses the transaction and nobody loses a coin.
 */

/** Locks the collateral of one or more equal options and lists them. */
export async function writeOptions(
  wallet: WizardConnectWallet,
  { swap, premium, offerEnd, expiry, lots }: Exclude<ReadForm, { problem: string }>,
  token: DollarToken,
): Promise<OptionRecord[]> {
  const [core, coins] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const { collateral, strike } = assetsOf(swap, token);
  const { locked, paid } = sidesText(swap, token);
  const draft = core('offerOption', {
    terms: {
      writerPubkey: wallet.identity().publicKeyHex,
      premiumSatoshis: premium.toString(),
      offerEnd,
      expiry,
      strike,
    },
    collateral,
    lots,
    wallet: coins,
    prompt: `Lock ${locked} in ${lots === 1 ? 'an option' : `each of ${lots} options`}. Until ${timeText(expiry)} a buyer may pay you ${paid} for it.`,
  });
  return (await api.submitOptions({ transactionHex: await sign(wallet, draft) })).options;
}

async function spend(wallet: WizardConnectWallet, draft: Draft): Promise<OptionRecord[]> {
  return (await api.submitOptionSpends(await sign(wallet, draft))).options;
}

export async function buyOptions(
  wallet: WizardConnectWallet,
  offers: OptionRecord[],
  prompt: string,
): Promise<OptionRecord[]> {
  const [core, coins] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const terms = offers.map(({ terms, coin }) => ({ terms, coin }));
  return spend(wallet, core('takeOptions', { offers: terms, wallet: coins, prompt }));
}

/** Options of one holder. */
export async function exerciseOptions(
  wallet: WizardConnectWallet,
  options: OptionRecord[],
  prompt: string,
): Promise<OptionRecord[]> {
  const [core, coins] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const holder = options[0]?.holderPubkey;
  if (!holder) throw new Error('Nobody has bought this option.');
  const held = options.map(({ terms, coin }) => ({ terms, coin }));
  return spend(wallet, core('exerciseOptions', { options: held, holder, wallet: coins, prompt }));
}

/** Offers with the same terms. */
export async function cancelOptions(
  wallet: WizardConnectWallet,
  offers: OptionRecord[],
  prompt: string,
): Promise<OptionRecord[]> {
  const core = await loadCore();
  const [{ terms }] = offers;
  return spend(wallet, core('cancelOptions', { terms, coins: offers.map(({ coin }) => coin), prompt }));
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
