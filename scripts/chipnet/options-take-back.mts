// Takes back all options that a wallet offers and nobody has bought, without a browser.
//   options-take-back.mts [wallet, or `a`]
import { api } from '../../apps/web/src/api';
import { loadCore } from '../../apps/web/src/core/core';
import { MAX_AT_ONCE, groupsOf } from '../../apps/web/src/options';
import { cancelOptions } from '../../apps/web/src/wallet/optionActions';
import { log } from './lib/common.mts';
import { connected } from './lib/page.mts';
import { Wallet } from './lib/wallet.mts';

const wallet = connected(Wallet.load(process.argv[2] ?? 'a'));
const [token] = (await loadCore())('dollarTokens', { network: 'chipnet' });
const keys = wallet.addresses().map(({ publicKeyHex }) => publicKeyHex);
const { options } = await api.getOptions(keys);
const offered = options.filter(({ status }) => status === 'open');
log(offered.length, 'options on offer');
for (const { options: equal } of groupsOf(offered, keys, token)) {
  for (let start = 0; start < equal.length; start += MAX_AT_ONCE) {
    const some = equal.slice(start, start + MAX_AT_ONCE);
    const [{ status, closedTxid }] = await cancelOptions(wallet, some, `Take back ${some.length} option offers`);
    log(status, closedTxid);
  }
}
