import { afterEach, describe, expect, it, vi } from 'vitest';
import { addressOn, isMissing, kept, wantedNetwork } from './network';
import { serverFor } from './server';

it('takes the network from the address, and leaves it to the server without one', () => {
  expect(wantedNetwork('?network=mainnet')).toBe('mainnet');
  expect(wantedNetwork('?a=b&network=chipnet')).toBe('chipnet');
  for (const search of ['', '?network=', '?network=Mainnet', '?network=regtest']) {
    expect(wantedNetwork(search)).toBe(null);
    // A page that comes from a server for mainnet begins there.
    expect(wantedNetwork(search, true)).toBe('mainnet');
  }
  expect(wantedNetwork('?network=chipnet', true)).toBe('chipnet');
});

it('says that a network is missing only when there is no server for it', () => {
  // The answer of a server counts, whether it is away again or not.
  for (const isAway of [false, true]) {
    for (const isFromMainnet of [false, true]) {
      expect(isMissing('mainnet', 'chipnet', isAway, isFromMainnet)).toBe(true);
      expect(isMissing('chipnet', 'mainnet', isAway, isFromMainnet)).toBe(true);
      expect(isMissing('mainnet', 'mainnet', isAway, isFromMainnet)).toBe(false);
      expect(isMissing(null, 'chipnet', isAway, isFromMainnet)).toBe(false);
    }
  }
  // One that has not answered yet: nobody has to have started one for mainnet, but its own page comes from it.
  expect(isMissing('mainnet', null, true)).toBe(true);
  expect(isMissing('mainnet', null, true, true)).toBe(false);
  expect(isMissing('mainnet', null, false)).toBe(false);
  expect(isMissing('chipnet', null, true)).toBe(false);
  expect(isMissing(null, null, true)).toBe(false);
});

it('stays on the same page when the network changes', () => {
  const place = { pathname: '/optn-hedge/', hash: '#auction?tenor=1D' };
  expect(addressOn('mainnet', place)).toBe('/optn-hedge/?network=mainnet#auction?tenor=1D');
});

it('asks the server of the chosen network, and keeps the records of the two apart', () => {
  const servers = ['https://test.example', { mainnet: 'https://real.example' }] as const;
  expect(serverFor('mainnet', ...servers)).toBe('https://real.example');
  expect(serverFor('chipnet', ...servers)).toBe('https://test.example');
  expect(serverFor(null, ...servers)).toBe('https://test.example');
  // The page of a server for mainnet, which is told where chipnet runs.
  const fromMainnet = ['', { chipnet: 'https://test.example', mainnet: '' }] as const;
  expect(serverFor('mainnet', ...fromMainnet)).toBe('');
  expect(serverFor('chipnet', ...fromMainnet)).toBe('https://test.example');
  // Without one for mainnet the server of the page says itself on which network it is.
  expect(serverFor('mainnet', 'https://test.example')).toBe('https://test.example');
  expect(serverFor('mainnet')).toBe('');
  expect([kept('orders', 'mainnet'), kept('orders', 'chipnet'), kept('orders', null)]).toEqual([
    'mainnet_orders',
    'orders',
    'orders',
  ]);
});

describe('a page on mainnet', () => {
  afterEach(() => {
    vi.unstubAllEnvs();
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it.each([
    ['?network=mainnet', '', 'mainnet_optn-hedge-wizardconnect'],
    ['', 'https://test.example', 'mainnet_optn-hedge-wizardconnect'],
    ['?network=chipnet', 'https://test.example', 'optn-hedge-wizardconnect'],
    ['', '', 'optn-hedge-wizardconnect'],
  ])('with %j and chipnet at %j resumes the wallet kept as %s', async (search, ofChipnet, expected) => {
    const asked: string[] = [];
    vi.stubEnv('VITE_CHIPNET_SERVER_URL', ofChipnet);
    vi.stubGlobal('window', { location: { search } });
    const getItem = (name: string) => {
      asked.push(name);
      return null;
    };
    vi.stubGlobal('localStorage', { getItem });
    vi.resetModules();
    const { WizardConnectWallet } = await import('./wallet/wizardConnect');
    expect(await new WizardConnectWallet('bitcoincash').resume()).toBe(false);
    expect(asked).toEqual([expected]);
  });
});
