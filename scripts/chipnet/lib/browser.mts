import { type ChildProcessByStdio, spawn } from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs';
import type { Readable } from 'node:stream';
import type { PageTab } from '../../../apps/web/src/tabs';
import { OUT, SITE, log, sleep } from './common.mts';
import { Wallet } from './wallet.mts';

const CHROME = process.env.CHROME ?? 'chromium';

type Chrome = ChildProcessByStdio<null, null, Readable>;

interface Message {
  id?: number;
  method?: string;
  /** These two are different for every method. */
  params?: any;
  result?: any;
  error?: { message: string };
}

/** What the page says at the end of an action. Until then it says that the wallet has a request. */
const ENDED = `[document.querySelector('.alert[role=status]') ?? document.querySelector('.alert-error, .alert-success')]
  .find((alert) => alert?.matches('.alert-error, .alert-success'))?.textContent.trim()`;

/** One page in a browser without a window, driven over the DevTools protocol. */
export class Browser {
  private readonly questions = new Map<number, (message: Message) => void>();
  private asked = 0;
  private readonly gone: Promise<never>;
  /** Errors the page threw or logged. */
  readonly problems = new Set<string>();

  private constructor(
    readonly name: string,
    private readonly chrome: Chrome,
    private readonly profile: string,
    private readonly socket: WebSocket,
  ) {
    socket.addEventListener('message', ({ data }) => this.hear(JSON.parse(String(data)) as Message));
    this.gone = once(socket, 'close').then(() => Promise.reject(new Error(`The browser of ${name} is gone.`)));
    this.gone.catch(() => undefined);
  }

  static async launch(name: string): Promise<Browser> {
    fs.mkdirSync(OUT, { recursive: true });
    const profile = fs.mkdtempSync(`${OUT}/profile-`);
    // `http://optn.test` is this computer under a name that browsers do not trust: what a visitor without HTTPS gets.
    const chrome = spawn(
      CHROME,
      [
        '--headless=new',
        '--remote-debugging-port=0',
        `--user-data-dir=${profile}`,
        `--window-size=${process.env.WIDTH ?? 1280},1500`,
        '--host-resolver-rules=MAP optn.test 127.0.0.1',
        'about:blank',
      ],
      { stdio: ['ignore', 'ignore', 'pipe'] },
    );
    const address = await new Promise<string>((found, failed) => {
      let said = '';
      chrome.once('error', failed);
      chrome.once('exit', () => failed(new Error(`${CHROME} did not start: ${said}`)));
      chrome.stderr.setEncoding('utf8').on('data', (text: string) => {
        said += text;
        const [, at] = /DevTools listening on ws:\/\/([^/]+)/.exec(said) ?? [];
        if (at) found(at);
      });
    });
    const targets = (await (await fetch(`http://${address}/json/list`)).json()) as Array<Record<string, string>>;
    const socket = new WebSocket(targets.find(({ type }) => type === 'page')!.webSocketDebuggerUrl);
    await once(socket, 'open');
    const browser = new Browser(name, chrome, profile, socket);
    await browser.send('Runtime.enable');
    await browser.send('Page.enable');
    return browser;
  }

  private hear({ id, method, params, ...rest }: Message): void {
    if (id !== undefined) this.questions.get(id)?.(rest);
    if (method === 'Runtime.exceptionThrown') {
      const { exception, text } = params.exceptionDetails;
      this.problems.add(exception?.description ?? text);
    }
    if (method === 'Runtime.consoleAPICalled' && params.type === 'error') {
      this.problems.add(params.args.map((arg: Record<string, string>) => arg.value ?? arg.description).join(' '));
    }
  }

  async send(method: string, params: object = {}): Promise<any> {
    const id = (this.asked += 1);
    const answer = new Promise<Message>((done) => this.questions.set(id, done));
    this.socket.send(JSON.stringify({ id, method, params }));
    const { result, error } = await Promise.race([answer, this.gone]);
    this.questions.delete(id);
    if (error) throw new Error(`[${this.name}] ${method}: ${error.message}`);
    return result;
  }

  async eval<T = string>(expression: string): Promise<T> {
    const answer = await this.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (answer.exceptionDetails) throw new Error(`[${this.name}] ${answer.exceptionDetails.exception.description}`);
    return answer.result.value as T;
  }

  async goto(url: string): Promise<void> {
    await this.send('Page.navigate', { url });
    await this.waitFor(`document.readyState === 'complete' && !!document.querySelector('.navbar')`, 30, 'the page');
  }

  /** Goes to a tab of the site. */
  async open(tab: PageTab): Promise<void> {
    await this.eval(`location.hash = '#${tab}'`);
  }

  /** Waits until `expression` is something, and returns it. */
  async waitFor<T = string>(expression: string, seconds: number, what: string): Promise<T> {
    for (const end = Date.now() + seconds * 1000; ; await sleep(500)) {
      const value = await this.eval<T>(`(() => { try { return ${expression}; } catch { return false; } })()`);
      if (value) return value;
      if (Date.now() > end) {
        const alerts = await this.eval(`[...document.querySelectorAll('.alert')].map((e) => e.innerText).join(' | ')`);
        throw new Error(`[${this.name}] waited ${seconds} seconds for ${what}. The page says: ${alerts}`);
      }
    }
  }

  waitForText(pattern: RegExp, seconds: number, what: string): Promise<string> {
    return this.waitFor(`document.body.innerText.match(${pattern})?.[0]`, seconds, what);
  }

  /** Presses the first button or link in `scope` with this text, as soon as it can be pressed. */
  async press(text: string | RegExp, scope = 'document'): Promise<void> {
    const matches = typeof text === 'string' ? `=== ${JSON.stringify(text)}` : `.match(${text})`;
    const press = `(() => {
      const button = [...${scope}.querySelectorAll('button, a')]
        .find((button) => button.textContent.trim() ${matches} && !button.disabled);
      button?.click();
      return !!button;
    })()`;
    await this.waitFor(press, 60, `the button ${text}`);
  }

  /** Presses a button that needs the wallet, and returns what the page says in the end. */
  async act(text: string | RegExp, expected = /./, scope?: string): Promise<string> {
    await this.press(text, scope);
    const said = await this.waitFor(ENDED, 120, `the end of ${text}`);
    log(`[${this.name}]`, said);
    if (/Too many requests/.test(said)) {
      // The server limits how much one address asks in a minute, and all of these browsers have the same one.
      await sleep(30_000);
      return this.act(text, expected, scope);
    }
    if (!expected.test(said)) throw new Error(said);
    return said;
  }

  /** Fills in a field. */
  async type(selector: string, value: string, scope = 'document'): Promise<void> {
    const field = `${scope}.querySelector(${JSON.stringify(selector)})`;
    await this.waitFor(`!!${field}`, 30, `the field ${selector}`);
    // React only notices a value that was set with the function of the browser.
    await this.eval(`((field, value) => {
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), 'value').set.call(field, value);
      field.dispatchEvent(new Event(field.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
    })(${field}, ${JSON.stringify(value)})`);
  }

  /** Takes a picture of what is on the screen, or of the part of the page in `clip`. Returns its file. */
  async picture(name: string, clip?: object): Promise<string> {
    const file = `${OUT}/${this.name}-${name.toLowerCase().replaceAll(' ', '-')}.png`;
    const { data } = await this.send('Page.captureScreenshot', {
      format: 'png',
      ...(clip && { clip, captureBeyondViewport: true }),
    });
    fs.writeFileSync(file, Buffer.from(data, 'base64'));
    return file;
  }

  async close(): Promise<void> {
    if (this.chrome.exitCode === null && this.chrome.signalCode === null) {
      const end = once(this.chrome, 'exit');
      // Not a signal: CHROME may be a script that starts the browser.
      await this.send('Browser.close').catch(() => undefined);
      await end;
    }
    fs.rmSync(this.profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
}

/** Opens the site and pairs it with the wallet. */
async function connect(page: Browser, wallet: Wallet): Promise<void> {
  await page.goto(SITE);
  await page.press(/^Connect Wallet/);
  await page.press(/Connect with WizardConnect/);
  const uri = await page.waitFor(`document.querySelector('a[href^="wiz:"]')?.getAttribute('href')`, 30, 'the link');
  wallet.pair(uri);
  await page.waitForText(/Connected to Test wallet/, 60, 'the wallet');
  await page.eval(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))`);
}

/** Runs `story` with a browser for each of these wallets, paired with it. Ends the process, with 1 if that failed. */
export async function run(names: string[], story: (...pages: Browser[]) => Promise<void>): Promise<never> {
  const wallets = names.map((name) => Wallet.load(name));
  const pages: Browser[] = [];
  let code = 0;
  try {
    for (const name of names) pages.push(await Browser.launch(name));
    await Promise.all(pages.map((page, index) => connect(page, wallets[index])));
    await story(...pages);
    log('Done.', wallets.map(({ name, signatures }) => `${name} signed ${signatures} times`).join(', '));
  } catch (error) {
    code = 1;
    log('FAILED:', error);
    for (const page of pages) await page.picture('failed').catch(() => undefined);
  }
  for (const page of pages) {
    if (page.problems.size > 0) log(`[${page.name}] errors in the page:`, [...page.problems].join(' | '));
    await page.close();
  }
  log(`Pictures: ${OUT}`);
  process.exit(code);
}
