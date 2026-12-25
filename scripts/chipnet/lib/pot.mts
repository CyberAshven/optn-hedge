import fs from 'node:fs';
import {
  binToHex,
  cashAddressToLockingBytecode,
  decodePrivateKeyWif,
  encodeTransaction,
  hexToBin,
} from '@bitauth/libauth';
import { p2pkhAddress } from '../../../apps/web/src/wallet/wizardConnect';
import { KEYS, log, ok } from './common.mts';
import { type Coin, electrum } from './electrum.mts';
import { type Key, keyOf, unlockP2pkh } from './wallet.mts';

/** One coin of so much BCH for an address. */
export interface Payment {
  to: string;
  bch: number;
}

export const totalOf = (coins: Coin[]): number => coins.reduce((sum, { value }) => sum + value, 0);
const lockOf = (address: string): Uint8Array => ok(cashAddressToLockingBytecode(address)).bytecode;

/** The wallet that pays the others, if there is one. */
export function loadPot(): { key: Key; address: string } | undefined {
  const file = `${KEYS}/test-wallet.json`;
  if (!fs.existsSync(file)) return undefined;
  const { wif } = JSON.parse(fs.readFileSync(file, 'utf8')) as { wif: string };
  const key = keyOf(ok(decodePrivateKeyWif(wif)).privateKey);
  return { key, address: p2pkhAddress(key.publicKey, 'bchtest') };
}

/** Pays from the pot, everything in one transaction. */
export async function payFromPot(orders: Payment[]): Promise<void> {
  if (orders.length === 0) return;
  const pot = loadPot();
  if (!pot) throw new Error(`There is no pot in ${KEYS}.`);
  const { ask, close } = electrum();
  const payments = orders.map(({ to, bch }) => ({
    lockingBytecode: lockOf(to),
    valueSatoshis: BigInt(Math.round(bch * 1e8)),
  }));
  const paid = payments.reduce((sum, { valueSatoshis }) => sum + valueSatoshis, 0n);
  const coins = await ask<Coin[]>('blockchain.address.listunspent', pot.address, 'exclude_tokens');
  coins.sort((a, b) => b.value - a.value);
  const picked: Coin[] = [];
  /** One satoshi for each byte, with a little more than an input and an output have. */
  const fee = (): bigint => BigInt(150 * picked.length + 34 * (payments.length + 1) + 20);
  // The change has to be worth an output of its own.
  while (BigInt(totalOf(picked)) < paid + fee() + 1_000n) {
    const coin = coins.shift();
    if (!coin) throw new Error('The pot does not hold that much.');
    picked.push(coin);
  }
  const lockingBytecode = lockOf(pot.address);
  const transaction = {
    version: 2,
    locktime: 0,
    inputs: picked.map(({ tx_hash, tx_pos }) => ({
      outpointTransactionHash: hexToBin(tx_hash),
      outpointIndex: tx_pos,
      sequenceNumber: 0xffffffff,
      unlockingBytecode: new Uint8Array(),
    })),
    outputs: [...payments, { lockingBytecode, valueSatoshis: BigInt(totalOf(picked)) - paid - fee() }],
  };
  const sourceOutputs = picked.map(({ value }) => ({ lockingBytecode, valueSatoshis: BigInt(value) }));
  const inputs = transaction.inputs.map((input, index) => ({
    ...input,
    unlockingBytecode: unlockP2pkh({ transaction, sourceOutputs }, index, pot.key),
  }));
  const signed = binToHex(encodeTransaction({ ...transaction, inputs }));
  log('Paid', Number(paid) / 1e8, 'BCH in', await ask('blockchain.transaction.broadcast', signed));
  close();
}
