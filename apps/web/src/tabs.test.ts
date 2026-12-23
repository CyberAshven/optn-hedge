import { describe, expect, it } from 'vitest';
import { PAGE_TABS, tabOfHash } from './tabs';

describe('links to one page', () => {
  it('finds the page a link asks for', () => {
    expect(PAGE_TABS.map((tab) => tabOfHash(`#${tab}`))).toEqual([...PAGE_TABS]);
  });

  it('opens the home page for anything else', () => {
    expect(['', '#', 'options', '#Options', '#options/1', '#nothing'].map(tabOfHash)).toEqual(Array(6).fill('home'));
  });
});
