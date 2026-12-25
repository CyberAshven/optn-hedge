import { expect, it } from 'vitest';
import { addressOn, kept, wantedNetwork } from './network';
import { serverFor } from './server';

it('takes the network from the address, and leaves it to the server without one', () => {
  expect(wantedNetwork('?network=mainnet')).toBe('mainnet');
  expect(wantedNetwork('?a=b&network=chipnet')).toBe('chipnet');
  for (const search of ['', '?network=', '?network=Mainnet', '?network=regtest']) {
    expect(wantedNetwork(search)).toBe(null);
  }
});

it('stays on the same page when the network changes', () => {
  const place = { pathname: '/optn-hedge/', hash: '#auction?tenor=1D' };
  expect(addressOn('mainnet', place)).toBe('/optn-hedge/?network=mainnet#auction?tenor=1D');
});

it('asks the server of the chosen network, and keeps the records of the two apart', () => {
  const servers = ['https://test.example', 'https://real.example'] as const;
  expect(serverFor('mainnet', ...servers)).toBe('https://real.example');
  expect(serverFor('chipnet', ...servers)).toBe('https://test.example');
  expect(serverFor(null, ...servers)).toBe('https://test.example');
  // Without one for mainnet the server of the page says itself on which network it is.
  expect(serverFor('mainnet', 'https://test.example')).toBe('https://test.example');
  expect(serverFor('mainnet')).toBe('');
  expect([kept('orders', 'mainnet'), kept('orders', 'chipnet'), kept('orders', null)]).toEqual([
    'mainnet_orders',
    'orders',
    'orders',
  ]);
});
