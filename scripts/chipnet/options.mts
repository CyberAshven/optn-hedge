// Contract 2, both kinds: `a` writes five options, `b` buys some and uses two of them, `a` takes the unsold ones back.
// What `b` did not use ends about three hours later. A bot pays it out then, if it is worth something.
import { run } from './lib/browser.mts';

const KINDS = [
  { right: 'Right to sell BCH', goal: 'Protect against a fall', step: -1, wanted: '0.03', bought: 'sell 0.03 BCH' },
  // One option is for 0.01 BCH, so four of them fit in here.
  { right: 'Right to buy BCH', goal: 'Gain from a rise', step: 1, wanted: '0.045', bought: 'buy 0.04 BCH' },
];

const card = (title: string): string =>
  `[...document.querySelectorAll('.card')].find((card) => card.querySelector('h3')?.textContent === '${title}')`;
const rows = (title: string, text: string): string =>
  `[...${card(title)}.querySelectorAll('.card-subtle')].filter((row) => row.textContent.includes('${text}'))`;
const USED = `${rows('My options', 'Used: you got')}.length`;

/** In the form of the field: the local time without a zone. */
function localTime(ms: number): string {
  const minutes = Math.ceil(ms / 60_000) - new Date(ms).getTimezoneOffset();
  return new Date(minutes * 60_000).toISOString().slice(0, 16);
}

await run(['a', 'b'], async (a, b) => {
  for (const page of [a, b]) {
    await page.open('options');
    await page.waitForText(/You have .* BCH\./, 30, 'the balance');
    await page.act('Get test dollars', /^You got /);
  }
  for (const { right, goal, step, wanted, bought } of KINDS) {
    const usedBefore = await a.eval<number>(USED);
    await a.press(new RegExp(`^${right}: you lock`));
    // The bot offers round prices. Next to them, `b` can only buy from `a`.
    const price = Number(await a.eval(`document.querySelector('#option-strike').value`)) + step;
    await a.type('#option-strike', String(price));
    await a.type('#option-offerHours', '1');
    await a.type('#option-end', localTime(Date.now() + 3.1 * 3_600_000));
    await a.act('Sign and offer', /^5 options are on offer/);
    await a.picture(right);

    await b.press(goal, card('Buy'));
    await b.type('#buy-days', '0');
    await b.type('#buy-amount', wanted);
    const offer = `${rows('Buy', `${price.toFixed(2)} for one BCH`)}[0]`;
    const said = await b.act('Buy', new RegExp(`^Bought\\. You may ${bought} for`), offer);
    const [, held] = /You may (.*) any time/.exec(said)!;
    const own = `${rows('My options', `Your right to ${held}`)}[0]`;
    await b.type('select', '2', own);
    await b.act(/^Use now/, /^Done: you used the right to/, own);
    await b.picture(goal);

    await a.waitFor(`${USED} > ${usedBefore}`, 60, 'the payment for those that were used');
    await a.act('Take back', /^Taken back\. Your/, `${rows('My options', 'On offer until')}[0]`);
  }
});
