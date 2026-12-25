import { api } from '../api';
import { loadCore, type Core, type Draft, type OwnedCoin } from '../core/core';
import { closingPrice, type ClosingPrice } from '../closingPrice';
import type { ContractSide, MatchedContract, MutualCloseState, OraclePriceTick } from '../types';
import type { OwnPart } from './records';
import { coinsWith, keyOf, nowSeconds, outpointOf, ownFirst, sign, signProof, walletCoins } from './sign';
import type { WizardConnectWallet } from './wizardConnect';

/**
 * Funding a contract and closing one early. A contract and its funding transaction come from the server, so the core
 * compares them with what this browser remembers.
 */

/** The newest price of the oracle that settles a contract. The core checks who signed it. */
async function tickOf({ oraclePublicKey }: MatchedContract): Promise<OraclePriceTick> {
  const { oracles } = await api.getOracles();
  const tick = oracles.find(({ publicKey }) => publicKey === oraclePublicKey)?.latestTick;
  if (!tick) throw new Error('There is no oracle price right now. Try again in a minute.');
  return tick;
}

/** The coins of this wallet for a contract, one of the trader's key first. */
async function coinsFor(
  core: Core,
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  { side, publicKey, agreed, coins = [] }: OwnPart,
  price: number,
): Promise<OwnedCoin[]> {
  const named = contract.fundingSession?.[side]?.inputs.map(outpointOf);
  if (!named && 'offer' in agreed) {
    return coinsWith(core, wallet, core('directFunds', { terms: agreed.offer, side, price }), publicKey);
  }
  const held = (await walletCoins(wallet)).filter((coin) => (named ?? coins).includes(outpointOf(coin)));
  if (named || held.length === coins.length) return ownFirst(held, publicKey);
  // An order that several others fill makes several contracts. The first one spends its coins, and pays the change to the
  // same key. The core compares the contract with the order before the wallet signs, so what is due may come from here.
  const due = side === 'short' ? contract.shortRequiredFundingSatoshis : contract.longRequiredFundingSatoshis;
  return coinsWith(core, wallet, due, publicKey);
}

/** The contract next to what this browser agreed to, for the core to compare. */
async function matchedWith(wallet: WizardConnectWallet, contract: MatchedContract, part: OwnPart) {
  const [core, tick] = await Promise.all([loadCore(), tickOf(contract)]);
  const coins = await coinsFor(core, wallet, contract, part, tick.priceValue);
  const { side, agreed, publicKey } = part;
  const changeAddress = keyOf(wallet, publicKey).address;
  return { core, matched: { contract, side, agreed, coins, changeAddress, tick, now: nowSeconds() } };
}

/** Step 1 of funding: names the coins for this contract, and where the change goes. */
export async function commitFundingInputs(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  part: OwnPart,
): Promise<MatchedContract> {
  const { core, matched } = await matchedWith(wallet, contract, part);
  const signature = await signProof(wallet, core('commitCoins', matched));
  const { side, coins, changeAddress } = matched;
  const body = { side, outpoints: coins.map(outpointOf), changeAddress, signature };
  return (await api.submitFundingInputs(contract.contractAddress, body)).contract;
}

/** Step 2 of funding: sign this side's inputs of the transaction the server built from the coins of both sides. */
export async function signFunding(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  part: OwnPart,
): Promise<MatchedContract> {
  const { core, matched } = await matchedWith(wallet, contract, part);
  const signedTransactionHex = await sign(wallet, core('fundContract', matched));
  const body = { side: part.side, signedTransactionHex };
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

type CloseTerms = Pick<MutualCloseState, 'kind' | 'settlementPrice'>;

/** What an early close on the proposed terms pays, computed here. */
export const planClose = (
  core: Core,
  contract: MatchedContract,
  side: ContractSide,
  { kind, settlementPrice }: CloseTerms,
) => core('closeContract', { contract, kind, settlementPrice, side });

/** What an early close of the contract can go by now. */
export async function readClosingPrice(
  contract: Pick<MatchedContract, 'oraclePublicKey' | 'unitCode'>,
): Promise<ClosingPrice> {
  const [core, { oracles }, { priceGuard }] = await Promise.all([loadCore(), api.getOracles(), api.health()]);
  return closingPrice(core, contract, oracles, priceGuard, nowSeconds());
}

/** Proposes to close a contract early, at a price or by returning what both sides put in. */
export async function proposeClose(
  wallet: WizardConnectWallet,
  contract: MatchedContract,
  side: ContractSide,
  terms: CloseTerms,
): Promise<MatchedContract> {
  const signedTransactionHex = await sign(wallet, planClose(await loadCore(), contract, side, terms));
  const body = { side, ...terms, signedTransactionHex };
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
