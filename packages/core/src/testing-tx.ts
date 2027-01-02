// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

/** Coins, keys and signatures for the tests of contracts, and ways to break a transaction in one place. */

import {
  binToHex,
  decodeTransactionCommon,
  encodeTransaction,
  generateSigningSerializationBCH,
  hash160,
  hash256,
  hexToBin,
  secp256k1,
  type Input,
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';
import { parseExtendedJson } from '@wizardconnect/core';
import type { Assets, Draft, Holding, OwnedCoin } from './core';

export interface Prepared {
  transaction: TransactionCommon;
  sourceOutputs: Array<Input & Output & { contract?: { redeemScript: Uint8Array } }>;
}
export interface Unsigned extends Prepared {
  signers: Draft['signers'];
}

const key = (seed: number) => {
  const priv = new Uint8Array(32).fill(seed);
  const pub = secp256k1.derivePublicKeyCompressed(priv) as Uint8Array;
  const lockingBytecode = Uint8Array.of(0x76, 0xa9, 0x14, ...hash160(pub), 0x88, 0xac);
  return { priv, pub, publicKey: binToHex(pub), lockingBytecode };
};
export const writer = key(11);
export const buyer = key(13);
export const stranger = key(15);
const keys = [writer, buyer, stranger];

export const DOLLAR = `01${'cd'.repeat(31)}`;
export const OTHER_TOKEN = `02${'cd'.repeat(31)}`;
export const dollars = (amount: number, satoshis = 1_000): Assets => ({
  satoshis: String(satoshis),
  token: { category: DOLLAR, amount: String(amount) },
});
export const sats = (satoshis: number): Assets => ({ satoshis: String(satoshis) });

let coinCount = 0;
/** A coin nobody has seen before. */
export function coin(assets: Assets): Holding {
  coinCount += 1;
  return { ...assets, txid: coinCount.toString(16).padStart(64, '0'), vout: 1 };
}
export const owned = (owner: { publicKey: string }, assets: Assets): OwnedCoin => ({
  ...coin(assets),
  publicKey: owner.publicKey,
});
/** Enough of everything. */
export const wallet = (owner: { publicKey: string }) => [
  owned(owner, sats(250_000_000)),
  owned(owner, dollars(50_000)),
  owned(owner, dollars(30_000)),
];

export function prepare(draft: Draft): Unsigned {
  const request = parseExtendedJson(draft.request) as { transaction: string; sourceOutputs: Prepared['sourceOutputs'] };
  const transaction = decodeTransactionCommon(hexToBin(request.transaction));
  if (typeof transaction === 'string') throw new Error(transaction);
  return { transaction, sourceOutputs: request.sourceOutputs, signers: draft.signers };
}

/** Signs what the draft asks for the way wallets do, after an optional change that may name more inputs to sign. */
export function sign(
  draft: Draft | Unsigned,
  change?: (prepared: Prepared) => Draft['signers'] | void,
  signer?: typeof writer,
): Prepared {
  const prepared = 'request' in draft ? prepare(draft) : draft;
  const outpoint = (index: number) => {
    const { outpointTransactionHash, outpointIndex } = prepared.sourceOutputs[index];
    return `${binToHex(outpointTransactionHash)}:${outpointIndex}`;
  };
  const named = ([index, publicKey]: [number, string]) => ({ coin: outpoint(index), publicKey });
  const signers = prepared.signers.map(named);
  signers.push(...(change?.(prepared) ?? []).map(named));
  const { transaction, sourceOutputs } = prepared;
  const inputs = [...transaction.inputs];
  for (const { coin: signed, publicKey } of signers) {
    const inputIndex = sourceOutputs.findIndex((_, index) => outpoint(index) === signed);
    const owner = signer ?? keys.find((entry) => entry.publicKey === publicKey)!;
    const source = sourceOutputs[inputIndex];
    const digest = hash256(
      generateSigningSerializationBCH(
        { inputIndex, sourceOutputs, transaction },
        {
          coveredBytecode: source.contract?.redeemScript ?? source.lockingBytecode,
          signingSerializationType: Uint8Array.of(0x41),
        },
      ),
    );
    const signature = [...(secp256k1.signMessageHashSchnorr(owner.priv, digest) as Uint8Array), 0x41];
    const placeholder = `41${'00'.repeat(65)}`;
    const unlockingBytecode = source.contract
      ? hexToBin(binToHex(source.unlockingBytecode).replace(placeholder, `41${binToHex(Uint8Array.from(signature))}`))
      : Uint8Array.of(65, ...signature, 33, ...owner.pub);
    inputs[inputIndex] = { ...inputs[inputIndex], unlockingBytecode };
  }
  return { transaction: { ...transaction, inputs }, sourceOutputs };
}

export function holding({ transaction }: Prepared, vout: number): Holding {
  const { valueSatoshis, token } = transaction.outputs[vout];
  return {
    txid: binToHex(hash256(encodeTransaction(transaction)).reverse()),
    vout,
    satoshis: String(valueSatoshis),
    ...(token && { token: { category: binToHex(token.category), amount: String(token.amount) } }),
  };
}

/** What the transaction pays to a key. */
export const paidTo = ({ transaction }: Prepared, { lockingBytecode }: typeof writer) => {
  const outputs = transaction.outputs.filter((output) => binToHex(output.lockingBytecode) === binToHex(lockingBytecode));
  const sum = (amounts: bigint[]) => amounts.reduce((total, amount) => total + amount, 0n);
  return {
    satoshis: sum(outputs.map((output) => output.valueSatoshis)),
    tokens: sum(outputs.map((output) => output.token?.amount ?? 0n)),
  };
};

export const output = (index: number, edit: (output: Output) => void) => (prepared: Prepared) => {
  const changed = { ...prepared.transaction.outputs[index] };
  edit(changed);
  prepared.transaction = {
    ...prepared.transaction,
    outputs: prepared.transaction.outputs.map((other, at) => (at === index ? changed : other)),
  };
};
export const value = (index: number, by: bigint) =>
  output(index, (changed) => {
    changed.valueSatoshis += by;
  });
export const address = (index: number, to = stranger) =>
  output(index, (changed) => {
    changed.lockingBytecode = to.lockingBytecode;
  });
export const tokens = (index: number, by: bigint) =>
  output(index, (changed) => {
    changed.token = { ...changed.token!, amount: changed.token!.amount + by };
  });
export const category = (index: number, amount?: bigint) =>
  output(index, (changed) => {
    changed.token = { category: hexToBin(OTHER_TOKEN), amount: amount ?? changed.token!.amount };
  });
export const noTokens = (index: number) =>
  output(index, (changed) => {
    delete changed.token;
  });
export const locktime = (time: number) => (prepared: Prepared) => {
  prepared.transaction = { ...prepared.transaction, locktime: time };
};
export const finalSequence = (prepared: Prepared) => {
  const [first, ...rest] = prepared.transaction.inputs;
  prepared.transaction = { ...prepared.transaction, inputs: [{ ...first, sequenceNumber: 0xffff_ffff }, ...rest] };
};
/** Changes the head of the contract's input, up to its redeem script. */
export const argument = (from: string, to: string) => (prepared: Prepared) => {
  const input = prepared.transaction.inputs[0];
  const unlocking = binToHex(input.unlockingBytecode);
  if (!unlocking.startsWith(from)) throw new Error('unexpected argument');
  prepared.transaction.inputs[0] = { ...input, unlockingBytecode: hexToBin(to + unlocking.slice(from.length)) };
};

/** Somebody else's coin in front, and with `outputs` two of theirs as well. The option's coin is then the second input. */
export const behind = (outputs: boolean) => (prepared: Prepared) => {
  const { transaction, sourceOutputs } = prepared;
  const theirs: Output = { lockingBytecode: stranger.lockingBytecode, valueSatoshis: 1_000n };
  const input: Input = {
    outpointTransactionHash: new Uint8Array(32).fill(0xdd),
    outpointIndex: 0,
    sequenceNumber: 0,
    unlockingBytecode: new Uint8Array(),
  };
  prepared.transaction = {
    ...transaction,
    inputs: [input, ...transaction.inputs],
    outputs: outputs ? [theirs, theirs, ...transaction.outputs] : transaction.outputs,
  };
  prepared.sourceOutputs = [{ ...input, ...theirs, valueSatoshis: 5_000n }, ...sourceOutputs];
};
/** A second coin of the same option next to the first, and nothing that would pay for it. */
export const twin = (prepared: Prepared) => {
  const outpointTransactionHash = new Uint8Array(32).fill(0xee);
  const double = <T>([first, ...rest]: T[]) => [first, { ...first, outpointTransactionHash }, ...rest];
  prepared.transaction = { ...prepared.transaction, inputs: double(prepared.transaction.inputs) };
  prepared.sourceOutputs = double(prepared.sourceOutputs);
};
