// Contract 1 through an offer on the chain: `a` posts two lots, `b` takes one, `a` takes the other back,
// and both end the contract early.
import { type Browser, run } from './lib/browser.mts';
import { sleep } from './lib/common.mts';

/** The offer with this text. */
const row = (text: string): string =>
  `[...document.querySelectorAll('.card-subtle')].find((row) => row.innerText.includes('${text}'))`;

await run(['a', 'b'], async (a, b) => {
  for (const page of [a, b]) {
    await page.open('offers');
    await page.press('Hedge');
    await page.press('1D');
    await page.waitForText(/USD-HEDGE-1D/, 10, 'the series');
  }
  await a.type('#offer-lots', '2');
  await a.type('#offer-min-fill', '1');
  await a.type('#offer-premium', '10');
  await a.type('#offer-hours', '1');
  await a.act('Sign and post', /on the chain with/);
  await a.picture('posted');

  const offer = row('+0.10%\\n2 lots');
  await b.type('input[aria-label="Lots to take"]', '1', offer);
  let said = await b.act(/Take the long side/, /./, offer);
  // The contract starts at a price that was signed after the offer was made. There is a new one every minute.
  for (let tries = 0; /newer than the latest signed price/.test(said) && tries < 12; tries += 1) {
    await sleep(15_000);
    said = await b.act(/Take the long side/, /./, offer);
  }
  const [contract] = /bchtest:\w+/.exec(said) ?? [];
  if (!contract || !/is open/.test(said)) throw new Error(said);
  await b.picture('taken');

  const rest = row('1/2 lots filled');
  await a.waitFor(`!!${rest}`, 60, 'the lot that was taken');
  await a.act('Cancel', /cancelled and the coins/, rest);
  await closeTogether(a, b, contract);
});

/** One side proposes to end the contract at the price of now, and the other one agrees. */
async function closeTogether(first: Browser, second: Browser, contract: string): Promise<void> {
  for (const page of [first, second]) {
    await page.open('contracts');
    await page.press(new RegExp(contract.slice(8, 22)));
    await page.waitForText(/Close early/, 60, 'the form');
  }
  await first.press(/Propose early close at the current price/);
  await first.waitForText(/You signed. Waiting for the other side/, 120, 'the proposal');
  await second.press(/Sign and close now/);
  await second.waitForText(/Closed early in transaction.*/, 120, 'the end of the contract');
  await second.picture('closed');
}
