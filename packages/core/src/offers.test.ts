// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

import fs from 'node:fs';
import { decodeTransactionCommon, hexToBin } from '@bitauth/libauth';
import { describe, expect, it } from 'vitest';
import { artifactOf, runInput, verify } from './testing';

const contracts = ['offer', 'fee_box'] as const;

/** One way to spend a coin of a contract. `crates/optn-core/examples/offer_cases.rs` builds them all. */
interface Case {
  contract: (typeof contracts)[number];
  name: string;
  transactionHex: string;
  sources: Array<{
    satoshis: string;
    token: { category: string; amount: string } | null;
    lockingBytecodeHex: string;
  }>;
  /** The input to run, or the whole transaction. */
  input: number | null;
  /** 'ok', the check of the contract that fails, or what the VM itself says. */
  expected: string;
}

const all = JSON.parse(fs.readFileSync(new URL('./offer-cases.json', import.meta.url), 'utf8')) as Case[];

describe.each(contracts)('the contract %s', (contract) => {
  const cases = all.filter((each) => each.contract === contract);
  const artifact = artifactOf(contract);

  it.each(cases)('$name: $expected', ({ transactionHex, sources, input, expected }) => {
    const transaction = decodeTransactionCommon(hexToBin(transactionHex));
    if (typeof transaction === 'string') throw new Error(transaction);
    const sourceOutputs = sources.map(({ satoshis, token, lockingBytecodeHex }) => ({
      valueSatoshis: BigInt(satoshis),
      lockingBytecode: hexToBin(lockingBytecodeHex),
      ...(token && { token: { category: hexToBin(token.category), amount: BigInt(token.amount) } }),
    }));
    const spend = { transaction, sourceOutputs };
    if (input === null) expect(verify(spend)).toBe(true);
    else expect(runInput(spend, artifact, input)).toBe(expected);
  });

  it('has a case for every check', () => {
    const expected = new Set(cases.map((each) => each.expected));
    expect(artifact.debug.requires.filter(({ message }) => !expected.has(message ?? ''))).toEqual([]);
  });
});
