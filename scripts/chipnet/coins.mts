// What the test wallets and the pot hold, without tokens. Pays from the pot, everything in one transaction.
//   coins.mts                          shows them, and makes those that are not there yet
//   coins.mts a=0.5 bchtest:q...=1     pays 0.5 BCH to the wallet `a` and 1 BCH to that address
import { ADDRESS_SCAN, type HdPathName } from '../../apps/web/src/wallet/wizardConnect';
import { log } from './lib/common.mts';
import { type Coin, electrum } from './lib/electrum.mts';
import { loadPot, payFromPot, totalOf } from './lib/pot.mts';
import { Wallet } from './lib/wallet.mts';

const orders = process.argv.slice(2);
if (orders.length > 0) {
  await payFromPot(
    orders.map((order) => {
      const [to, amount] = order.split('=');
      return { to: to.includes(':') ? to : Wallet.load(to).address('receive', 0), bch: Number(amount) };
    }),
  );
} else {
  const { ask, close } = electrum();
  const show = async (name: string, addresses: string[]): Promise<void> => {
    const lists = addresses.map((address) => ask<Coin[]>('blockchain.address.listunspent', address, 'exclude_tokens'));
    const coins = (await Promise.all(lists)).flat();
    log(name, addresses[0], totalOf(coins) / 1e8, 'BCH in', coins.length, 'coins');
  };
  const pot = loadPot();
  if (pot) await show('pot', [pot.address]);
  for (const name of ['a', 'b', 'c']) {
    const wallet = Wallet.load(name);
    const chain = (path: HdPathName): string[] =>
      Array.from({ length: ADDRESS_SCAN[path] }, (_, index) => wallet.address(path, index));
    await show(name, [...chain('receive'), ...chain('change')]);
  }
  close();
}
