import { expect, it } from 'vitest';
import { sortContracts } from './contracts';
import type { MatchedContract } from './types';

const contract = (contractAddress: string, createdAt: number) => ({ contractAddress, createdAt }) as MatchedContract;

it('puts the own contracts first and the newest of each part on top, whatever changed last', () => {
  const contracts = [contract('c', 3), contract('a', 1), contract('d', 4), contract('b', 2)];
  const { mine, others } = sortContracts(contracts, ({ contractAddress }) => 'ab'.includes(contractAddress));
  expect([mine, others].map((part) => part.map((one) => one.contractAddress).join(''))).toEqual(['ba', 'dc']);
  expect(contracts[0].contractAddress).toBe('c');
});
