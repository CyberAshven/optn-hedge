// Takes a picture of a whole page at several widths, and says when something is wider than the screen.
//   shot.mts '#options' [390,1280] [selector to wait for]
import { Browser } from './lib/browser.mts';
import { SITE, log, sleep } from './lib/common.mts';

const [address = '', widths = '390,1280', selector = 'main'] = process.argv.slice(2);
const page = await Browser.launch('shot');
try {
  await page.goto(new URL(address, SITE).href);
  await page.waitFor(`!!document.querySelector(${JSON.stringify(selector)})`, 30, selector);
  for (const width of widths.split(',').map(Number)) {
    const screen = { width, height: 900, deviceScaleFactor: 1, mobile: width < 600 };
    await page.send('Emulation.setDeviceMetricsOverride', screen);
    // For the prices that come after the page.
    await sleep(1_500);
    const [wide, height] = await page.eval<number[]>(
      `[document.documentElement.scrollWidth, document.documentElement.scrollHeight]`,
    );
    const file = await page.picture(String(width), { x: 0, y: 0, width, height, scale: 1 });
    log(file, wide > width ? `WIDER THAN THE SCREEN: ${wide}` : '');
  }
  log('Errors in the page:', [...page.problems].join(' | ') || 'none');
} finally {
  await page.close();
}
