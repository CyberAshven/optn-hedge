// Contract 1 with the bot, through the auction: `c` accepts the price of the bot and signs both steps of the funding.
// The contract ends a day later, and the server pays it out. `settlement.mts` checks that.
import { run } from './lib/browser.mts';
import { log } from './lib/common.mts';

await run(['c'], async (page) => {
  await page.open('auction');
  await page.press('Hedge');
  await page.press('1D');
  await page.waitForText(/USD-HEDGE-1D/, 10, 'the series');
  await page.press(/Hedge/, `[...document.querySelectorAll('.field')].find((field) => /Side/.test(field.textContent))`);
  await page.type('#auction-lots', '1');
  await page.type('#auction-premium', '30');
  await page.act('Sign and place order', /is in the book/);
  await page.waitFor(
    `[...document.querySelectorAll('button')].some((button) => button.textContent.trim() === 'Open the contract')`,
    180,
    'the bot',
  );
  await page.press('Open the contract');
  await page.press('Step 1: commit my coins');
  await page.press('Step 2: sign the funding transaction');
  await page.waitFor(
    `[...document.querySelectorAll('.tag-green')].some((tag) => tag.textContent === 'funded')`,
    120,
    'the funding',
  );
  log('Funded:', await page.waitForText(/bchtest:p\w{50,}/, 10, 'the address'));
  await page.picture('funded');
});
