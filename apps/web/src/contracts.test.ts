import { expect, it } from 'vitest';
import { fundingDeadline, fundingStep, sortContracts } from './contracts';
import type { FundingSessionState, MatchedContract } from './types';
import { myPart, type OwnRecords } from './wallet/records';

const contract = (contractAddress: string, createdAt: number) => ({ contractAddress, createdAt }) as MatchedContract;

it('puts the own contracts first and the newest of each part on top, whatever changed last', () => {
  const contracts = [contract('c', 3), contract('a', 1), contract('d', 4), contract('b', 2)];
  const { mine, others } = sortContracts(contracts, ({ contractAddress }) => 'ab'.includes(contractAddress));
  expect([mine, others].map((part) => part.map((one) => one.contractAddress).join(''))).toEqual(['ba', 'dc']);
  expect(contracts[0].contractAddress).toBe('c');
});

it('knows who has to do something to fund a contract, and until when', () => {
  const coins = { inputs: [], changeAddress: '', submittedAtMs: 0 };
  const signed = { ...coins, signed: true };
  const waiting = { status: 'awaiting_funding', createdAt: 1_000 } as MatchedContract;
  const during = (session: Partial<FundingSessionState>): MatchedContract => ({
    ...waiting,
    fundingSession: { status: 'collecting_inputs', inputsDeadlineMs: 5, ...session },
  });
  const signing = { status: 'collecting_signatures', signingDeadlineMs: 9 } as const;
  for (const [contract, short, long, deadline] of [
    [waiting, 'my coins', 'my coins', 601_000],
    [during({ short: coins }), 'their coins', 'my coins', 5],
    [during({ ...signing, short: coins, long: signed }), 'my signature', 'their signature', 9],
    [during({ ...signing, short: signed, long: signed, status: 'broadcast' }), 'nothing', 'nothing', 5],
    [{ ...waiting, status: 'funded' }, 'nothing', 'nothing', 601_000],
    [{ ...during({ short: coins }), status: 'voided' }, 'voided', 'voided', 5],
  ] as Array<[MatchedContract, string, string, number]>) {
    expect([fundingStep(contract, 'short'), fundingStep(contract, 'long')]).toEqual([short, long]);
    expect(fundingDeadline(contract)).toBe(deadline);
  }
});

it('finds what this browser agreed to before a contract was made', () => {
  const order = { seriesId: 'USD-HEDGE-1D', lots: 2, limitPremiumBps: 30 };
  const terms = { unitCode: 'USD', collateralBch: 0.1 } as OwnRecords['offers'][string]['terms'];
  const records: OwnRecords = {
    orders: { 'ord-1': { ...order, orderId: 'ord-1', side: 'long', publicKey: '02aa', coins: ['ab:0'], placedAtMs: 1 } },
    offers: { optn_1: { offerId: 'optn_1', side: 'short', publicKey: '02bb', terms } },
  };
  const of = (contract: Partial<MatchedContract>) => myPart(contract as MatchedContract, records);
  const ordered = { side: 'long', publicKey: '02aa', coins: ['ab:0'], agreed: { order } };
  expect(of({ shortOrderId: 'ord-9', longOrderId: 'ord-1', offerId: 'x' })).toEqual(ordered);
  expect(of({ offerId: 'optn_1' })).toEqual({ side: 'short', publicKey: '02bb', agreed: { offer: terms } });
  expect(of({ shortOrderId: 'ord-9', offerId: 'optn_9' })).toBeUndefined();
});
