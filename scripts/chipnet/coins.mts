// What the test wallets and the pot hold, without tokens. Pays from the pot, everything in one transaction.
//   coins.mts                          shows them, and makes those that are not there yet
//   coins.mts a=0.5 bchtest:q...=1     pays 0.5 BCH to the wallet `a` and 1 BCH to that address
import fs from 'node:fs';
import {
  binToHex,
  cashAddressToLockingBytecode,
  decodePrivateKeyWif,
  encodeTransaction,
  hexToBin,
} from '@bitauth/libauth';
import { ADDRESS_SCAN, type HdPathName, p2pkhAddress } from '../../apps/web/src/wallet/wizardConnect';
import { KEYS, log, ok } from './lib/common.mts';
import { type Coin, electrum } from './lib/electrum.mts';
import { type Key, Wallet, keyOf, unlockP2pkh } from './lib/wallet.mts';

const { ask, close } = electrum();
const coinsOn = async (addresses: string[]): Promise<Coin[]> => {
  const lists = addresses.map((address) => ask<Coin[]>('blockchain.address.listunspent', address, 'exclude_tokens'));
  return (await Promise.all(lists)).flat();
};
const total = (coins: Coin[]): number => coins.reduce((sum, { value }) => sum + value, 0);
const lockOf = (address: string): Uint8Array => ok(cashAddressToLockingBytecode(address)).bytecode;

async function show(name: string, addresses: string[]): Promise<void> {
  const coins = await coinsOn(addresses);
  log(name, addresses[0], total(coins) / 1e8, 'BCH in', coins.length, 'coins');
}

/** The wallet that pays the others, if there is one. */
function loadPot(): { key: Key; address: string } | undefined {
  const file = `${KEYS}/test-wallet.json`;
  if (!fs.existsSync(file)) return undefined;
  const { wif } = JSON.parse(fs.readFileSync(file, 'utf8')) as { wif: string };
  const key = keyOf(ok(decodePrivateKeyWif(wif)).privateKey);
  return { key, address: p2pkhAddress(key.publicKey, 'bchtest') };
}

async function pay({ key, address }: { key: Key; address: string }, orders: string[]): Promise<void> {
  const payments = orders.map((order) => {
    const [to, amount] = order.split('=');
    const lockingBytecode = lockOf(to.includes(':') ? to : Wallet.load(to).address('receive', 0));
    return { lockingBytecode, valueSatoshis: BigInt(Math.round(Number(amount) * 1e8)) };
  });
  const paid = payments.reduce((sum, { valueSatoshis }) => sum + valueSatoshis, 0n);
  const coins = (await coinsOn([address])).sort((a, b) => b.value - a.value);
  const picked: Coin[] = [];
  /** One satoshi for each byte, with a little more than an input and an output have. */
  const fee = (): bigint => BigInt(150 * picked.length + 34 * (payments.length + 1) + 20);
  // The change has to be worth an output of its own.
  while (BigInt(total(picked)) < paid + fee() + 1_000n) {
    const coin = coins.shift();
    if (!coin) throw new Error('The pot does not hold that much.');
    picked.push(coin);
  }
  const lockingBytecode = lockOf(address);
  const transaction = {
    version: 2,
    locktime: 0,
    inputs: picked.map(({ tx_hash, tx_pos }) => ({
      outpointTransactionHash: hexToBin(tx_hash),
      outpointIndex: tx_pos,
      sequenceNumber: 0xffffffff,
      unlockingBytecode: new Uint8Array(),
    })),
    outputs: [...payments, { lockingBytecode, valueSatoshis: BigInt(total(picked)) - paid - fee() }],
  };
  const sourceOutputs = picked.map(({ value }) => ({ lockingBytecode, valueSatoshis: BigInt(value) }));
  const inputs = transaction.inputs.map((input, index) => ({
    ...input,
    unlockingBytecode: unlockP2pkh({ transaction, sourceOutputs }, index, key),
  }));
  const signed = binToHex(encodeTransaction({ ...transaction, inputs }));
  log('Paid', Number(paid) / 1e8, 'BCH in', await ask('blockchain.transaction.broadcast', signed));
}

const pot = loadPot();
const orders = process.argv.slice(2);
if (orders.length > 0) {
  if (!pot) throw new Error(`There is no pot in ${KEYS}.`);
  await pay(pot, orders);
} else {
  if (pot) await show('pot', [pot.address]);
  for (const name of ['a', 'b', 'c']) {
    const wallet = Wallet.load(name);
    const chain = (path: HdPathName): string[] =>
      Array.from({ length: ADDRESS_SCAN[path] }, (_, index) => wallet.address(path, index));
    await show(name, [...chain('receive'), ...chain('change')]);
  }
}
close();
