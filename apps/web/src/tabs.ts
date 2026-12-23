/** The pages of the site. The part of the address after `#` names one, so each page has a link of its own. */
export const PAGE_TABS = ['home', 'trade', 'auction', 'offers', 'orderbook', 'contracts', 'options', 'docs'] as const;

export type PageTab = (typeof PAGE_TABS)[number];

/** The page that `#options` or another end of an address asks for. */
export const tabOfHash = (hash: string): PageTab => PAGE_TABS.find((tab) => hash === `#${tab}`) ?? 'home';
