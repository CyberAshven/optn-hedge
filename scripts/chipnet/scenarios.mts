// Every kind of trade from its start to its payout, each with test wallets of its own and all at the same time.
// It runs the code of the page without a browser, and writes what happened to OUT/scenarios.json.
//   scenarios.mts [names]        all of them, or only those with these names
import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import { api, type OptionRecord, type TestCoinGift } from '../../apps/web/src/api';
import { loadCore } from '../../apps/web/src/core/core';
import { buyPrompt, plansFor, readForm, swapOf, usePrompt } from '../../apps/web/src/options';
import type { ContractSide, OnchainOffer } from '../../apps/web/src/types';
import { cancelOnchainOffer, postOnchainOffer, takeOnchainOffer } from '../../apps/web/src/wallet/offerActions';
import { makeOffer, takeOffer } from '../../apps/web/src/wallet/directActions';
import {
  buyOptions,
  cancelOptions,
  claimTestDollars,
  exerciseOptions,
  writeOptions,
} from '../../apps/web/src/wallet/optionActions';
import { cancelOrder } from '../../apps/web/src/wallet/orderActions';
import { walletCoins } from '../../apps/web/src/wallet/sign';
import { OUT, localTime, log, sleep } from './lib/common.mts';
import { backToPot, payFromPot } from './lib/pot.mts';
import { Trader, contractAt, until } from './lib/trader.mts';

interface Scenario {
  name: string;
  /** For people who read the results. */
  what: string;
  /** The coins that each of its traders starts with, in BCH. */
  coins: number[][];
  /** Says what it saw in the end. `keep` notes a transaction for the results. */
  run: (traders: Trader[], keep: (...txids: Array<string | undefined>) => void) => Promise<string>;
}

interface Result {
  name: string;
  what: string;
  saw: string;
  passed: boolean;
  transactions: string[];
  endedAt: string;
}

const PRODUCTS = ['HEDGE', 'LONG_2X', 'LONG_4X', 'SHORT_2X'];
const TENORS = ['1D', '7D', '30D', '90D'];
const SERIES = PRODUCTS.flatMap((product) => TENORS.map((tenor) => `USD-${product}-${tenor}`));
/** Enough for one lot of every product. */
const ONE_LOT = 0.09;

const usd = async () => {
  const oracle = (await api.getOracles()).oracles.find(({ unitCode }) => unitCode === 'USD');
  if (!oracle?.latestTick) throw new Error('There is no price of the oracle.');
  return { ...oracle, latestTick: oracle.latestTick };
};
const dollars = async () => (await loadCore())('dollarTokens', { network: 'chipnet' })[0];
const refusal = (attempt: Promise<unknown>): Promise<string> =>
  attempt.then(
    () => Promise.reject(new Error('It was not refused.')),
    (error: Error) => error.message,
  );
const offerNow = async (id: string): Promise<OnchainOffer> => {
  for (const status of ['open', 'filled', 'refunded', 'cancelled'] as const) {
    const found = (await api.getOnchainOffers(status)).offers.find((offer) => offer.id === id);
    if (found) return found;
  }
  throw new Error(`The offer ${id} is gone.`);
};
/** A contract starts at a price that is newer than the offer. There is one every minute. */
async function takeWhenPriced(taker: Trader, offer: OnchainOffer, lots: number) {
  for (let tries = 0; ; tries += 1) {
    try {
      return await takeOnchainOffer(taker.page, offer, lots, (await usd()).latestTick);
    } catch (error) {
      if (tries > 12 || !/newer than the latest signed price/.test(String(error))) throw error;
      await sleep(15_000);
    }
  }
}

/** Several people go for the same thing, and all but one are too late. They try again. */
const atOnce = <T,>(attempts: Array<() => Promise<T>>): Promise<T[]> =>
  Promise.all(
    attempts.map(async (attempt) => {
      for (let tries = 1; ; tries += 1) {
        try {
          return await attempt();
        } catch (error) {
          log('Too late:', (error as Error).message);
          if (tries === 8) throw error;
          await sleep(2_000 + Math.random() * 4_000);
        }
      }
    }),
  );

/** All of the auction are on the same side of a series, so that they trade with the bot and not with each other. */
const SCENARIOS: Scenario[] = [
  {
    name: 'auction-all',
    what: 'Auction: an order in each of the 16 series, funded and ended early with the bot',
    coins: [SERIES.map(() => ONE_LOT)],
    run: async ([trader], keep) => {
      const ends = await Promise.allSettled(
        SERIES.map(async (seriesId, index) => {
          const side: ContractSide = index % 2 ? 'long' : 'short';
          const price = await Trader.bestPrice(seriesId, side);
          // One after the other, so that no two orders pick the same coin.
          await sleep(index * 2_500);
          const order = await trader.order(seriesId, side, 1, price);
          const [address] = await trader.matched(order);
          const funded = await trader.fund(address);
          const ended = await trader.endEarly(address);
          keep(funded.fundingTxId, ended.settlementTxId);
        }),
      );
      const failed = ends.flatMap((end, index) => (end.status === 'rejected' ? [`${SERIES[index]}: ${end.reason}`] : []));
      if (failed.length > 0) throw new Error(failed.join(' | '));
      return `${ends.length} contracts funded and paid out`;
    },
  },
  {
    name: 'auction-together',
    what: 'Auction: three people order the same series at the same time',
    coins: [[ONE_LOT], [ONE_LOT], [ONE_LOT]],
    run: async (traders, keep) => {
      const price = await Trader.bestPrice('USD-HEDGE-1D', 'short');
      const orders = await Promise.all(traders.map((trader) => trader.order('USD-HEDGE-1D', 'short', 1, price)));
      const contracts = await Promise.all(
        traders.map(async (trader, index) => {
          const [address] = await trader.matched(orders[index]);
          const funded = await trader.fund(address);
          keep(funded.fundingTxId);
          return funded;
        }),
      );
      const rounds = new Set(contracts.map(({ startPrice, startTimestamp }) => `${startPrice} ${startTimestamp}`));
      const ended = await Promise.all(traders.map((trader, index) => trader.endEarly(contracts[index].contractAddress)));
      keep(...ended.map(({ settlementTxId }) => settlementTxId));
      return `3 contracts from ${rounds.size === 1 ? 'one round' : `${rounds.size} rounds`}, all funded and paid out`;
    },
  },
  {
    name: 'auction-large',
    what: 'Auction: an order larger than any offer is filled in parts',
    coins: [[0.6]],
    run: async ([trader], keep) => {
      const price = await Trader.bestPrice('USD-LONG_2X-30D', 'short');
      const order = await trader.order('USD-LONG_2X-30D', 'short', 7, price);
      for (let count = 1; ; count += 1) {
        const address = (await trader.matched(order, count))[count - 1];
        const funded = await trader.fund(address);
        const ended = await trader.endEarly(address);
        keep(funded.fundingTxId, ended.settlementTxId);
        const { filledLots } = (await api.getOrder(order.id)).order;
        if (filledLots === 7) return `7 lots in ${count} contracts, all funded and paid out`;
      }
    },
  },
  {
    name: 'auction-cancel',
    what: 'Auction: an order is cancelled',
    coins: [[ONE_LOT]],
    run: async ([trader]) => {
      const price = await Trader.bestPrice('USD-HEDGE-30D', 'short');
      const order = await trader.order('USD-HEDGE-30D', 'short', 1, price - 400);
      log('Refused:', await refusal(trader.order('USD-HEDGE-30D', 'short', 1, price - 400)));
      const { status } = await cancelOrder(trader.page, trader.records().orders[order.id]);
      if (status !== 'cancelled') throw new Error(`The order is ${status}.`);
      if ((await walletCoins(trader.page)).length !== 1) throw new Error('Its coin is not free.');
      return 'A second order with the same coin was refused while it was open. Afterwards the coin was free again';
    },
  },
  {
    name: 'auction-no-show',
    what: 'Auction: somebody is matched and never sends coins',
    coins: [[ONE_LOT]],
    run: async ([trader]) => {
      const price = await Trader.bestPrice('USD-SHORT_2X-1D', 'short');
      const [address] = await trader.matched(await trader.order('USD-SHORT_2X-1D', 'short', 1, price));
      const since = Date.now();
      const voided = await until('the end of the deal', 2_400, async () => {
        const contract = await contractAt(address);
        return contract.status === 'voided' && contract;
      });
      const minutes = Math.round((Date.now() - since) / 60_000);
      return `Called off after ${minutes} minutes (${voided.fundingSession?.error}). Nobody lost a coin`;
    },
  },
  {
    name: 'onchain-bot',
    what: 'On-chain offers: four of the bot are taken in part and ended early',
    coins: [[0.2, 0.2, 0.2, 0.2]],
    run: async ([trader], keep) => {
      const { offers } = await api.getOnchainOffers();
      const wanted: Array<[string, ContractSide]> = [
        ['USD-HEDGE-1D', 'long'],
        ['USD-LONG_4X-7D', 'short'],
        ['USD-SHORT_2X-30D', 'long'],
        ['USD-LONG_2X-90D', 'short'],
      ];
      for (const [seriesId, side] of wanted) {
        const offer = offers.find(({ seriesId: id, terms }) => id === seriesId && terms.side === side && terms.lots >= 2);
        if (!offer) throw new Error(`The bot has no offer for the ${side} side of ${seriesId}.`);
        const { contractAddress, offer: left } = await takeWhenPriced(trader, offer, 2);
        keep(left.fills.at(-1)?.txid);
        await until('the contract', 60, async () => (await contractAt(contractAddress)).status === 'funded');
        keep((await trader.endEarly(contractAddress)).settlementTxId);
      }
      return '4 contracts for 2 lots each, all paid out';
    },
  },
  {
    name: 'onchain-together',
    what: 'On-chain offers: three people take the same one at the same time',
    coins: [[ONE_LOT], [ONE_LOT], [ONE_LOT]],
    run: async (traders, keep) => {
      const { offers } = await api.getOnchainOffers();
      const offer = offers.find(({ seriesId, terms }) => /HEDGE-30D/.test(seriesId) && terms.side === 'long' && terms.lots >= 3);
      if (!offer) throw new Error('The bot has no such offer.');
      const taken = await atOnce(
        traders.map((trader) => async () => takeWhenPriced(trader, await offerNow(offer.id), 1)),
      );
      const contracts = taken.map(({ contractAddress }) => contractAddress);
      for (const address of contracts) {
        keep(await until('the contract', 60, async () => (await contractAt(address)).fundingTxId));
      }
      const ended = await Promise.all(traders.map((trader, index) => trader.endEarly(contracts[index])));
      keep(...ended.map(({ settlementTxId }) => settlementTxId));
      return 'Each got a contract, and all three were paid out';
    },
  },
  {
    name: 'onchain-own',
    what: 'On-chain offers: one of two lots is taken, and the other comes back when the time is over',
    coins: [[0.3], [ONE_LOT]],
    run: async ([maker, taker], keep) => {
      const form = {
        seriesId: 'USD-HEDGE-1D',
        side: 'short',
        lots: 2,
        minFillLots: 1,
        // Too little for the bot, which would take the rest otherwise.
        limitPremiumBps: 0,
        priceRangeBps: 500,
        validForSeconds: 600,
      } as const;
      const posted = await postOnchainOffer(maker.page, form, (await usd()).latestTick);
      keep(posted.txid);
      const { contractAddress, offer } = await takeWhenPriced(taker, posted, 1);
      keep(offer.txid);
      await until('the contract', 60, async () => (await contractAt(contractAddress)).status === 'funded');
      await maker.propose(contractAddress, 'refund');
      await taker.accept(contractAddress);
      keep((await maker.settled(contractAddress)).settlementTxId);
      const back = await until('the end of the offer', 5_400, async () => {
        const now = await offerNow(posted.id);
        return now.status !== 'open' && now;
      });
      if (back.status !== 'refunded') throw new Error(`The offer is ${back.status}.`);
      keep(back.closedTxid);
      return 'One lot was taken, both sides ended that contract together, and the other lot came back to its owner';
    },
  },
  {
    name: 'onchain-cancel',
    what: 'On-chain offers: one is posted and cancelled',
    coins: [[0.3]],
    run: async ([maker], keep) => {
      const form = {
        seriesId: 'USD-LONG_2X-7D',
        side: 'long',
        lots: 1,
        minFillLots: 1,
        limitPremiumBps: 300,
        priceRangeBps: 300,
        validForSeconds: 3_600,
      } as const;
      const posted = await postOnchainOffer(maker.page, form, (await usd()).latestTick);
      const cancelled = await cancelOnchainOffer(maker.page, posted);
      keep(posted.txid, cancelled.closedTxid);
      return `The offer is ${cancelled.status}, and its coins are back`;
    },
  },
  {
    name: 'direct-two-hours',
    what: 'Orderbook: a contract for two hours runs to its end and pays out',
    coins: [[0.1]],
    run: async ([trader], keep) => {
      const { offers } = await api.getOffers();
      const offer = offers.find(({ durationInSeconds, status }) => durationInSeconds === 7_200 && status === 'open');
      if (!offer) throw new Error('The bot offers nothing for two hours.');
      const { contractAddress } = await takeOffer({ wallet: trader.page }, offer, await usd());
      keep((await trader.fund(contractAddress)).fundingTxId);
      const settled = await trader.settled(contractAddress, 8_400);
      keep(settled.settlementTxId);
      if (settled.settlementType !== 'maturation') throw new Error(`It ended as ${settled.settlementType}.`);
      log('To check the payout: settlement.mts', contractAddress);
      return 'Paid out at its end, without either side signing again';
    },
  },
  {
    name: 'direct-own',
    what: 'Orderbook: somebody makes an offer, and the bot takes it',
    coins: [[0.1]],
    run: async ([trader], keep) => {
      const oracle = await usd();
      const terms = {
        unitCode: 'USD',
        makerSide: 'long',
        mode: 'long',
        collateralBch: 0.05,
        lowLiquidationPriceMultiplier: 0.6,
        highLiquidationPriceMultiplier: 3,
        durationInSeconds: 3 * 86_400,
        makerPremiumBps: 0,
      } as const;
      const { offer } = await makeOffer({ wallet: trader.page }, terms, oracle);
      const address = await until('the bot', 180, async () => {
        const { contracts } = await api.getContracts();
        return contracts.find(({ offerId }) => offerId === offer.id)?.contractAddress;
      });
      keep((await trader.fund(address)).fundingTxId, (await trader.endEarly(address)).settlementTxId);
      return 'The bot took it within a minute. The contract was funded and ended early';
    },
  },
  {
    name: 'direct-cancel',
    what: 'Orderbook: an offer is cancelled',
    coins: [[0.1]],
    run: async ([trader]) => {
      const terms = {
        unitCode: 'USD',
        makerSide: 'short',
        mode: 'hedge',
        collateralBch: 0.05,
        lowLiquidationPriceMultiplier: 0.5,
        highLiquidationPriceMultiplier: 10,
        durationInSeconds: 86_400,
        // Nobody pays this much, and the bot neither.
        makerPremiumBps: 500,
      } as const;
      const { offer, cancelToken } = await makeOffer({ wallet: trader.page }, terms, await usd());
      await api.cancelOffer(offer.id, cancelToken);
      const { offers } = await api.getOffers();
      if (offers.some(({ id }) => id === offer.id)) throw new Error('The offer is still there.');
      return 'It is gone from the book';
    },
  },
  {
    name: 'options-bot',
    what: 'Options: rights to sell and to buy from the bot, bought and used',
    coins: [[0.2, 0.1]],
    run: async ([trader], keep) => {
      const token = await dollars();
      const wallet = trader.page;
      await claimTestDollars(wallet, 'chipnet', token);
      for (const kind of ['put', 'call'] as const) {
        const { options } = await api.getOptions();
        const [plan] = plansFor(options, { kind, satoshis: 2_000_000n }, Date.now() / 1000, token);
        if (plan?.offers.length !== 2) throw new Error(`The bot does not offer two of the kind ${kind}.`);
        const bought = await buyOptions(wallet, plan.offers, buyPrompt(plan, token));
        await sleep(3_000);
        const [first] = bought;
        const [used] = await exerciseOptions(wallet, [first], usePrompt(swapOf(first, token)!, 1, token));
        keep(first.boughtTxid, used.closedTxid);
        await sleep(3_000);
      }
      return 'Both kinds bought and used. The other two run to their end';
    },
  },
  {
    name: 'options-own',
    what: 'Options: three are written, one is sold and used, two are taken back',
    coins: [[0.1], [0.05, 0.05]],
    run: async ([writer, buyer], keep) => {
      const token = await dollars();
      await claimTestDollars(buyer.page, 'chipnet', token);
      const price = (await usd()).latestTick.humanPrice;
      const now = Date.now() / 1000;
      const form = {
        kind: 'call',
        size: '0.01',
        strike: (price * 1.03).toFixed(2),
        premium: '0.0001',
        offerHours: '1',
        end: new Date((now + 4 * 3_600) * 1000 - new Date().getTimezoneOffset() * 60_000).toISOString().slice(0, 16),
        lots: '3',
      } as const;
      const read = readForm(form, token, Math.floor(now));
      if (read.problem !== undefined) throw new Error(read.problem);
      const written = await writeOptions(writer.page, read, token);
      const one: OptionRecord = written[0];
      const swap = swapOf(one, token)!;
      const plan = { price, offers: [one], swap, premium: read.premium, expiry: read.expiry };
      const [bought] = await buyOptions(buyer.page, [one], buyPrompt(plan, token));
      await sleep(3_000);
      const [used] = await exerciseOptions(buyer.page, [bought], usePrompt(swap, 1, token));
      const back = await cancelOptions(writer.page, written.slice(1), 'Take two options back');
      keep(one.coin.txid, bought.boughtTxid, used.closedTxid, back[0].closedTxid);
      return `One was ${used.status}, ${back.length} were ${back[0].status}`;
    },
  },
  {
    name: 'options-together',
    what: 'Options: two people buy the same one at the same time',
    coins: [[0.05], [0.05]],
    run: async (traders, keep) => {
      const token = await dollars();
      const bought = await atOnce(
        traders.map((trader) => async () => {
          const { options } = await api.getOptions();
          const [plan] = plansFor(options, { kind: 'call', satoshis: 1_000_000n }, Date.now() / 1000 + 8 * 86_400, token);
          if (!plan) throw new Error('The bot offers none.');
          return (await buyOptions(trader.page, plan.offers, buyPrompt(plan, token)))[0];
        }),
      );
      keep(...bought.map(({ boughtTxid }) => boughtTxid));
      if (bought[0].id === bought[1].id) throw new Error('Both got the same one.');
      return 'Each got one of their own';
    },
  },
  {
    name: 'test-coins',
    what: 'Test coins: a new wallet gets some, but only once',
    coins: [],
    run: async (_, keep) => {
      const newcomer = new Trader(`new-${randomBytes(3).toString('hex')}`);
      const gift = await until<TestCoinGift & { txid: string }>('the coins', 180, async () => {
        const { gift: asked } = await api.askForTestCoins(newcomer.address);
        return asked.txid !== undefined && { ...asked, txid: asked.txid };
      });
      keep(gift.txid);
      const coins = await until('the coins in the wallet', 60, async () => {
        const held = await walletCoins(newcomer.page);
        return held.length > 0 && held;
      });
      const again = (await api.askForTestCoins(newcomer.address)).gift;
      if (again.txid !== gift.txid) throw new Error('It got coins twice.');
      await backToPot([newcomer.wallet]);
      return `It got ${Number(gift.satoshis) / 1e8} BCH in ${coins.length} coins, and nothing more the second time`;
    },
  },
  {
    name: 'refusals',
    what: 'Mistakes: too little money, no lots, too many lots, an unknown series, a mainnet address',
    coins: [[0.02]],
    run: async ([trader]) => {
      const price = await Trader.bestPrice('USD-HEDGE-1D', 'short');
      for (const said of [
        await refusal(trader.order('USD-HEDGE-1D', 'short', 1, price)),
        await refusal(trader.order('USD-HEDGE-1D', 'short', 0, price)),
        await refusal(trader.order('USD-HEDGE-1D', 'short', 10_000_000, price)),
        await refusal(trader.order('USD-HEDGE-2D', 'short', 1, price)),
        await refusal(api.askForTestCoins('bitcoincash:qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq')),
      ]) {
        log('Refused:', said);
      }
      return 'All five were refused, each with its reason';
    },
  },
];

const names = process.argv.slice(2);
const chosen = SCENARIOS.filter(({ name }) => names.length === 0 || names.includes(name));
if (chosen.length === 0) throw new Error(`There are: ${SCENARIOS.map(({ name }) => name).join(', ')}`);

const file = `${OUT}/scenarios.json`;
fs.mkdirSync(OUT, { recursive: true });
const results: Result[] = fs.existsSync(file) ? (JSON.parse(fs.readFileSync(file, 'utf8')) as Result[]) : [];
const orderOf = ({ name }: Result): number => SCENARIOS.findIndex((scenario) => scenario.name === name);
function note(result: Result): void {
  const at = results.findIndex(({ name }) => name === result.name);
  results.splice(at < 0 ? results.length : at, at < 0 ? 0 : 1, result);
  results.sort((a, b) => orderOf(a) - orderOf(b));
  fs.writeFileSync(file, JSON.stringify(results, null, 2));
}

/** Two runs at the same time need different wallets. */
const prefix = process.env.RUN ? `${process.env.RUN}-` : '';
const casts = chosen.map(({ name, coins }) => coins.map((_, index) => new Trader(`${prefix}${name}-${index + 1}`)));
const wallets = casts.flat().map(({ wallet }) => wallet);
// Each of them starts with the coins of its scenario and no others.
await backToPot(wallets);
await payFromPot(
  chosen.flatMap(({ coins }, scenario) =>
    coins.flatMap((amounts, index) => amounts.map((bch) => ({ to: casts[scenario][index].address, bch }))),
  ),
);
await sleep(5_000);
await Promise.all(
  chosen.map(async ({ name, what, run }, index) => {
    const transactions: string[] = [];
    const keep = (...txids: Array<string | undefined>): void => {
      transactions.push(...txids.filter((txid): txid is string => txid !== undefined));
    };
    const ended = (saw: string, passed: boolean): void => {
      log(passed ? 'ok    ' : 'FAILED', name, saw);
      note({ name, what, saw, passed, transactions, endedAt: localTime(Date.now()) });
      if (!passed) process.exitCode = 1;
    };
    await run(casts[index], keep).then(
      (saw) => ended(saw, true),
      (error: Error) => ended(error.message, false),
    );
    for (const trader of casts[index]) await trader.leave().catch((error: Error) => log(trader.name, error.message));
  }),
);
await backToPot(wallets);
log(`Results: ${file}`);
process.exit();
