// Checks a running site for mainnet as far as that goes without a coin, and ends with an error when something is wrong.
//   check.mts          only asks
//   check.mts trade    also lets two new wallets make a contract. Nobody pays for it, so it goes away by itself
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { api } from '../../apps/web/src/api';
import { loadCore, type OwnedCoin } from '../../apps/web/src/core/core';
import type { ContractSide } from '../../apps/web/src/types';
import { makeOffer, takeOffer, termsOf } from '../../apps/web/src/wallet/directActions';
import { placeOrder } from '../../apps/web/src/wallet/orderActions';
import { nowSeconds, outpointOf, signProof } from '../../apps/web/src/wallet/sign';
import { SITE, log, sleep } from '../chipnet/lib/common.mts';
import { connected } from '../chipnet/lib/page.mts';
import { Wallet } from '../chipnet/lib/wallet.mts';

/** Tries what should not work, and says why it did not. */
async function refused(what: string, attempt: Promise<unknown>, reason: RegExp): Promise<void> {
  const error = await attempt.then(
    () => assert.fail(`${what} was not refused`),
    (error: Error) => error,
  );
  assert.match(error.message, reason, `${what} was refused for another reason`);
  log(`Refused as it should be: ${what} (${error.message.slice(0, 120)})`);
}

const chainServersOf = (health: object) =>
  (health as { chainServers: { listed: number; answering: number; height: number } | null }).chainServers;

let health = await api.health();
assert.equal(health.network, 'mainnet', `${SITE} is a site for ${health.network}`);
// A server that has just started still connects to them.
for (let left = 20; left > 0 && (chainServersOf(health)?.answering ?? 0) < 2; left -= 1) {
  await sleep(1_000);
  health = await api.health();
}
const chainServers = chainServersOf(health);
assert.ok(chainServers && chainServers.answering >= 2, `chain servers: ${JSON.stringify(chainServers)}`);
log(`${chainServers.answering} of ${chainServers.listed} chain servers are well, at block ${chainServers.height}`);

const core = await loadCore();
const { oracles } = await api.getOracles();
const oracle = oracles.find(({ unitCode, latestTick }) => unitCode === 'USD' && latestTick);
assert.ok(oracle?.latestTick, 'there is no dollar price');
const { publicKey: oraclePublicKey, latestTick: tick } = oracle;
const price = core('signedPrice', { oraclePublicKey, tick, now: nowSeconds() }) / oracle.attestationScaling;
log(`BCH is at ${price} dollars, signed by the oracle ${nowSeconds() - tick.messageTimestamp} seconds ago`);
const guard = health.priceGuard;
assert.equal(guard?.status, 'agrees', `the check against Chainlink says ${JSON.stringify(guard)}`);
log(`Chainlink says ${guard.referencePriceUsd}, which is close enough`);

const { series } = await api.getSeries();
assert.equal(series.length, 16, 'series of the auction');
await Promise.all(series.map(({ id }) => api.requiredFunds(id, 'short', 1, 0)));
const market = await api.getMarket();
assert.equal(market.network, 'mainnet');
log(`${series.length} series are open for orders`);

assert.equal(health.options, false, 'options are on');
assert.deepEqual((await api.getOptions()).options, []);
await refused('options', api.submitOptions({ txid: '00'.repeat(32) }), /no options/);
await refused('test dollars', api.claimTestDollars('00'), /no test dollars/);
if (health.onchainOffers) {
  log('ATTENTION: on-chain offers are on. Nobody from outside has audited their contract.');
} else {
  await refused('an on-chain offer', api.submitOnchainOffer({ txid: '00'.repeat(32) }), /switched off/);
}

if (process.argv[2] === 'trade') {
  const [short, long] = (['short', 'long'] as const).map((side) => {
    const page = connected(Wallet.forNothing(side));
    const { address, publicKeyHex: publicKey } = page.identity();
    return { side, page, publicKey, address, identity: { address, publicKey, label: side, source: 'manual' as const } };
  });
  const terms = {
    unitCode: 'USD',
    makerSide: 'short' as ContractSide,
    mode: 'hedge' as const,
    // About five dollars.
    collateralBch: Number((5 / price).toFixed(4)),
    lowLiquidationPriceMultiplier: 0.75,
    highLiquidationPriceMultiplier: 5,
    durationInSeconds: 86_400,
    makerPremiumBps: 0,
  };
  const large = { ...terms, collateralBch: 1_000_000 };
  await refused('a contract that is too large', makeOffer(short, large, oracle), /at most \d+ USD/);
  const { offer } = await makeOffer(short, terms, oracle);
  const { offers } = await api.getOffers();
  assert.ok(offers.some(({ id }) => id === offer.id), 'the offer is not in the book');
  const contract = await takeOffer(long, offer, oracle);
  assert.match(contract.contractAddress, /^bitcoincash:p/);
  log(`A contract over ${contract.nominalUnits / 100} dollars at ${contract.humanStartPrice}: ${contract.contractAddress}`);
  log(`Its fee is ${contract.totalDevFeeSatoshis} sats`);
  for (const { side, page, publicKey, address: changeAddress } of [short, long]) {
    // The core builds the contract anew and compares it, before it lets this coin into it, which does not exist.
    const coin: OwnedCoin = { txid: randomBytes(32).toString('hex'), vout: 0, satoshis: '100000000', publicKey };
    const now = nowSeconds();
    const agreed = { offer: termsOf(offer) };
    const proof = core('commitCoins', { contract, side, agreed, coins: [coin], changeAddress, tick, now });
    const signature = await signProof(page, proof);
    const body = { side, outpoints: [outpointOf(coin)], changeAddress, signature };
    await refused(
      `a coin of the ${side} side that does not exist`,
      api.submitFundingInputs(contract.contractAddress, body),
      /No such mempool or blockchain transaction/,
    );
  }
  const order = { seriesId: 'USD-HEDGE-1D', side: 'short' as const, lots: 1, limitPremiumBps: 0 };
  await refused('an order from an empty wallet', placeOrder(short.page, order), /holds 0 sats/);
}
log('Everything is as it should be.');
