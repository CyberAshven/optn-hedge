import { api } from '../../../apps/web/src/api';
import { fundingStep } from '../../../apps/web/src/contracts';
import type { ContractSide, MatchedContract, MutualCloseKind, SeriesOrder } from '../../../apps/web/src/types';
import {
  acceptClose,
  commitFundingInputs,
  planClose,
  proposeClose,
  readClosingPrice,
  signFunding,
  walletSideForContract,
} from '../../../apps/web/src/wallet/contractActions';
import { loadCore } from '../../../apps/web/src/core/core';
import { cancelOrder, placeOrder } from '../../../apps/web/src/wallet/orderActions';
import { type OwnRecords, loadRecords, myPart } from '../../../apps/web/src/wallet/records';
import type { WizardConnectWallet } from '../../../apps/web/src/wallet/wizardConnect';
import { SITE, sleep } from './common.mts';
import { connected } from './page.mts';
import { Wallet } from './wallet.mts';

/** Asks every three seconds until there is an answer. */
export async function until<T>(
  what: string,
  seconds: number,
  ask: () => Promise<T | null | undefined | false>,
): Promise<T> {
  for (const end = Date.now() + seconds * 1000; ; await sleep(3_000)) {
    const found = await ask();
    if (found) return found;
    if (Date.now() > end) throw new Error(`Waited ${seconds} seconds for ${what}.`);
  }
}

export async function contractAt(address: string): Promise<MatchedContract> {
  const answer = await fetch(`${SITE}/api/v1/contracts/${address}`);
  if (!answer.ok) throw new Error(await answer.text());
  return ((await answer.json()) as { contract: MatchedContract }).contract;
}

/** Somebody with a test wallet, who does what the page does when its buttons are pressed. */
export class Trader {
  readonly wallet: Wallet;
  readonly page: WizardConnectWallet;
  readonly address: string;

  constructor(readonly name: string) {
    this.wallet = Wallet.load(name);
    this.page = connected(this.wallet);
    this.address = this.wallet.address('receive', 0);
  }

  /** The price to pay for being served at once: that of the best offer on the other side. */
  static async bestPrice(seriesId: string, side: ContractSide): Promise<number> {
    const { series } = await api.getSeries();
    const book = series.find(({ id }) => id === seriesId);
    const [best] = (side === 'short' ? book?.longLevels : book?.shortLevels) ?? [];
    if (!best) throw new Error(`Nobody offers the other side of ${seriesId}.`);
    return best.premiumBps;
  }

  order = (seriesId: string, side: ContractSide, lots: number, limitPremiumBps: number): Promise<SeriesOrder> =>
    placeOrder(this.page, { seriesId, side, lots, limitPremiumBps });

  /** The contracts of an order, as soon as there are `count` of them. */
  matched = ({ id }: SeriesOrder, count = 1): Promise<string[]> =>
    until(`contract ${count} of the order`, 240, async () => {
      const { contractAddresses, status, rejectReason } = (await api.getOrder(id)).order;
      if (contractAddresses.length >= count) return contractAddresses;
      if (rejectReason) throw new Error(`The order is ${status}: ${rejectReason}.`);
      return undefined;
    });

  /** Takes the orders out of the book that are still in it. */
  async leave(): Promise<void> {
    for (const record of Object.values(this.records().orders)) {
      const { status } = (await api.getOrder(record.orderId)).order;
      if (status === 'open') await cancelOrder(this.page, record);
    }
  }

  /** What this trader remembers. All of them run in one process and share its storage, which people do not. */
  records(): OwnRecords {
    const keys = new Set(this.page.addresses().map(({ publicKeyHex }) => publicKeyHex));
    const own = <T extends { publicKey: string }>(records: Record<string, T>): Record<string, T> =>
      Object.fromEntries(Object.entries(records).filter(([, { publicKey }]) => keys.has(publicKey)));
    const { orders, offers } = loadRecords();
    return { orders: own(orders), offers: own(offers) };
  }

  /** Both steps of the funding. */
  async fund(address: string): Promise<MatchedContract> {
    const made = await contractAt(address);
    const part = myPart(made, this.records());
    if (!part) throw new Error('This is not a contract of this trader.');
    const step = (wanted: string) => async (): Promise<MatchedContract | false> => {
      const contract = await contractAt(address);
      if (contract.status === 'voided') throw new Error(`Called off: ${contract.fundingSession?.error}`);
      return fundingStep(contract, part.side) === wanted && contract;
    };
    await commitFundingInputs(this.page, made, part);
    await signFunding(this.page, await until('the coins of the other side', 180, step('my signature')), part);
    return until('the funding', 180, async () => {
      const contract = await step('nothing')();
      return contract && contract.status === 'funded' && contract;
    });
  }

  sideOf(contract: MatchedContract): ContractSide {
    const side = walletSideForContract(this.page, contract);
    if (!side) throw new Error('This is not a contract of this trader.');
    return side;
  }

  /** Asks the other side to end the contract now. */
  async propose(address: string, kind: MutualCloseKind = 'early_maturation'): Promise<void> {
    const contract = await contractAt(address);
    const price = kind === 'refund' ? null : await readClosingPrice(contract);
    if (price?.by === 'nobody') throw new Error('There is no price to end the contract at.');
    const settlementPrice = price ? String(price.value) : undefined;
    await proposeClose(this.page, contract, this.sideOf(contract), { kind, settlementPrice });
  }

  /** Agrees to end it on the terms of the other side. */
  async accept(address: string): Promise<void> {
    const contract = await contractAt(address);
    const side = this.sideOf(contract);
    if (!contract.mutualClose) throw new Error('Nobody proposed to end this contract.');
    await acceptClose(this.page, contract, side, planClose(await loadCore(), contract, side, contract.mutualClose));
  }

  /** Waits until the contract has paid out. */
  settled = (address: string, seconds = 240): Promise<MatchedContract> =>
    until('the payout', seconds, async () => {
      const contract = await contractAt(address);
      return contract.status === 'settled' && contract;
    });

  async endEarly(address: string, kind?: MutualCloseKind): Promise<MatchedContract> {
    await this.propose(address, kind);
    return this.settled(address);
  }
}
