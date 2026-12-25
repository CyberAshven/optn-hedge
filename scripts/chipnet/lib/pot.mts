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
import { type Key, type Wallet, keyOf, unlockP2pkh } from './wallet.mts';

/** One coin of so much BCH for an address. */
export interface Payment {
  to: string;
  bch: number;
}

/** A key with an address that holds coins. */
interface Holder {
  key: Key;
  address: string;
}

type HeldCoin = Coin & Holder;
type Ask = ReturnType<typeof electrum>['ask'];

export const totalOf = (coins: Coin[]): number => coins.reduce((sum, { value }) => sum + value, 0);
const lockOf = (address: string): Uint8Array => ok(cashAddressToLockingBytecode(address)).bytecode;
/** One satoshi for each byte, with a little more than an input and an output have. */
const feeOf = (inputs: number, outputs: number): bigint => BigInt(150 * inputs + 34 * outputs + 20);

/** The wallet that pays the others, if there is one. */
export function loadPot(): Holder | undefined {
  const file = `${KEYS}/test-wallet.json`;
  if (!fs.existsSync(file)) return undefined;
  const { wif } = JSON.parse(fs.readFileSync(file, 'utf8')) as { wif: string };
  const key = keyOf(ok(decodePrivateKeyWif(wif)).privateKey);
  return { key, address: p2pkhAddress(key.publicKey, 'bchtest') };
}

function potOrThrow(): Holder {
  const pot = loadPot();
  if (!pot) throw new Error(`There is no pot in ${KEYS}.`);
  return pot;
}

const coinsOf = async (ask: Ask, holder: Holder): Promise<HeldCoin[]> =>
  (await ask<Coin[]>('blockchain.address.listunspent', holder.address, 'exclude_tokens')).map((coin) => ({
    ...coin,
    ...holder,
  }));

/** Spends all of these coins in one transaction. What the payments leave goes to the pot. */
async function spend(ask: Ask, coins: HeldCoin[], payments: Payment[]): Promise<string> {
  const outputs = payments.map(({ to, bch }) => ({
    lockingBytecode: lockOf(to),
    valueSatoshis: BigInt(Math.round(bch * 1e8)),
  }));
  const paid = outputs.reduce((sum, { valueSatoshis }) => sum + valueSatoshis, 0n);
  const rest = BigInt(totalOf(coins)) - paid - feeOf(coins.length, payments.length + 1);
  const transaction = {
    version: 2,
    locktime: 0,
    inputs: coins.map(({ tx_hash, tx_pos }) => ({
      outpointTransactionHash: hexToBin(tx_hash),
      outpointIndex: tx_pos,
      sequenceNumber: 0xffffffff,
      unlockingBytecode: new Uint8Array(),
    })),
    outputs: [...outputs, { lockingBytecode: lockOf(potOrThrow().address), valueSatoshis: rest }],
  };
  const sourceOutputs = coins.map(({ address, value }) => ({
    lockingBytecode: lockOf(address),
    valueSatoshis: BigInt(value),
  }));
  const inputs = transaction.inputs.map((input, index) => ({
    ...input,
    unlockingBytecode: unlockP2pkh({ transaction, sourceOutputs }, index, coins[index].key),
  }));
  return ask('blockchain.transaction.broadcast', binToHex(encodeTransaction({ ...transaction, inputs })));
}

/** Pays from the pot, everything in one transaction. */
export async function payFromPot(payments: Payment[]): Promise<void> {
  if (payments.length === 0) return;
  const { ask, close } = electrum();
  const coins = await coinsOf(ask, potOrThrow());
  coins.sort((a, b) => b.value - a.value);
  const picked: HeldCoin[] = [];
  const bch = payments.reduce((sum, payment) => sum + payment.bch, 0);
  const needed = (): bigint => BigInt(Math.round(bch * 1e8)) + feeOf(picked.length, payments.length + 1);
  // The change has to be worth an output of its own.
  while (BigInt(totalOf(picked)) < needed() + 1_000n) {
    const coin = coins.shift();
    if (!coin) throw new Error('The pot does not hold that much.');
    picked.push(coin);
  }
  log('Paid', bch.toFixed(4), 'BCH in', await spend(ask, picked, payments));
  close();
}

/** Puts what these wallets have on their first address into the pot. */
export async function backToPot(wallets: Wallet[]): Promise<void> {
  const { ask, close } = electrum();
  const holders = wallets.map((wallet) => ({ key: wallet.key('receive', 0), address: wallet.address('receive', 0) }));
  const coins = (await Promise.all(holders.map((holder) => coinsOf(ask, holder)))).flat();
  if (totalOf(coins) > 100_000) {
    log('Back to the pot:', totalOf(coins) / 1e8, 'BCH in', await spend(ask, coins, []));
  }
  close();
}
