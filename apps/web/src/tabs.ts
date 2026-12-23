/** The pages of the site. The part of the address after `#` names one, so each page has a link of its own. */
export const PAGE_TABS = [
  'home',
  'market',
  'trade',
  'auction',
  'offers',
  'orderbook',
  'contracts',
  'options',
  'docs',
] as const;

export type PageTab = (typeof PAGE_TABS)[number];

/** The page that `#options` or another end of an address asks for, and what `#options?kind=put` wants filled in there. */
export function readLink(hash: string): { tab: PageTab; wish: URLSearchParams } {
  const [name, wish] = hash.split('?');
  return { tab: PAGE_TABS.find((tab) => name === `#${tab}`) ?? 'home', wish: new URLSearchParams(wish) };
}

/** A link to a page with something filled in. */
export const linkTo = (tab: PageTab, wish: Record<string, string>): string =>
  `#${tab}?${new URLSearchParams(wish).toString()}`;
