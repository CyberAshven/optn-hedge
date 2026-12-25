// Contract 2 with the bot, without a browser: `a` buys two equal rights to sell, uses one and leaves the other.
// The bot has to pay that one out by itself after its end, if it is worth something then.
import { api, type OptionRecord } from '../../apps/web/src/api';
import { loadCore } from '../../apps/web/src/core/core';
import { buyPrompt, plansFor, swapOf, timeText, usePrompt } from '../../apps/web/src/options';
import { buyOptions, exerciseOptions } from '../../apps/web/src/wallet/optionActions';
import { log, sleep } from './lib/common.mts';
import { connected } from './lib/page.mts';
import { Wallet } from './lib/wallet.mts';

const wallet = connected(Wallet.load('a'));
const [token] = (await loadCore())('dollarTokens', { network: 'chipnet' });
const { options } = await api.getOptions();
// The one with the best price for BCH. The code of the page picks the cheapest offers, which are those that end first.
const [plan] = plansFor(options, { kind: 'put', satoshis: 2_000_000n }, Date.now() / 1000, token);
if (plan?.offers.length !== 2) throw new Error('Nobody offers two rights to sell 0.01 BCH each.');

const say = (what: string, { id, status, terms, boughtTxid, closedTxid }: OptionRecord): void =>
  log(what, id, status, closedTxid ?? boughtTxid, 'ends', timeText(terms.expiry));

const bought = await buyOptions(wallet, plan.offers, buyPrompt(plan, token));
bought.forEach((option) => say('Bought', option));
// Until the server has seen the coins move.
await sleep(2_000);
const [first] = bought;
const [used] = await exerciseOptions(wallet, [first], usePrompt(swapOf(first, token)!, 1, token));
say('Used', used);
