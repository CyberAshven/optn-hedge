import type { MatchedContract } from './types';

/** Everybody's contracts are public. The reader's own come first, as those may want something from them. */
export function sortContracts(
  contracts: MatchedContract[],
  isMine: (contract: MatchedContract) => boolean,
): { mine: MatchedContract[]; others: MatchedContract[] } {
  const newestFirst = [...contracts].sort((a, b) => b.createdAt - a.createdAt);
  return { mine: newestFirst.filter(isMine), others: newestFirst.filter((contract) => !isMine(contract)) };
}
