import { homedir, tmpdir } from 'node:os';

/** The site to use, with the server behind it. */
export const SITE = process.env.SITE ?? 'http://127.0.0.1:18100';
/** Keys of the test wallets. They never go into the repository. */
export const KEYS = process.env.CHIPNET_KEYS ?? `${homedir()}/.optn-hedge-chipnet`;
/** Pictures of what the browsers saw. */
export const OUT = process.env.OUT ?? `${tmpdir()}/optn-hedge-chipnet`;

export const sleep = (ms: number): Promise<void> => new Promise((done) => setTimeout(done, ms));

export const localTime = (ms: number): string => new Date(ms).toLocaleString('sv-SE');

const { log: print } = console;
export const log = (...parts: unknown[]): void => print(localTime(Date.now()).slice(11), ...parts);

/** libauth answers with a text when something is wrong. */
export function ok<T>(result: T | string): T {
  if (typeof result === 'string') throw new Error(result);
  return result;
}
