import { describe, expect, it } from 'vitest';
import { PAGE_TABS, linkTo, readLink } from './tabs';

const tabOf = (hash: string) => readLink(hash).tab;

describe('links to one page', () => {
  it('finds the page a link asks for', () => {
    expect(PAGE_TABS.map((tab) => tabOf(`#${tab}`))).toEqual([...PAGE_TABS]);
  });

  it('opens the home page for anything else', () => {
    expect(['', '#', 'options', '#Options', '#options/1', '#nothing', '#?kind=put'].map(tabOf)).toEqual(
      Array(7).fill('home'),
    );
  });

  it('carries what is to be filled in', () => {
    const { tab, wish } = readLink(linkTo('options', { kind: 'put', note: 'a & b?' }));
    expect([tab, wish.get('kind'), wish.get('note'), wish.get('days')]).toEqual(['options', 'put', 'a & b?', null]);
    expect([...readLink('#options').wish]).toEqual([]);
  });
});
