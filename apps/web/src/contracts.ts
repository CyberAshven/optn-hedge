import type { ContractSide, MatchedContract } from './types';

/** Everybody's contracts are public. The reader's own come first, as those may want something from them. */
export function sortContracts(
  contracts: MatchedContract[],
  isMine: (contract: MatchedContract) => boolean,
): { mine: MatchedContract[]; others: MatchedContract[] } {
  const newestFirst = [...contracts].sort((a, b) => b.createdAt - a.createdAt);
  return { mine: newestFirst.filter(isMine), others: newestFirst.filter((contract) => !isMine(contract)) };
}

/** Paid out, or never funded. The list of the server leaves out how such a contract was funded and closed early. */
export const hasEnded = ({ status }: MatchedContract): boolean => status === 'settled' || status === 'voided';

/** What the funding of a contract waits for, seen from one of its sides. */
export type FundingStep = 'my coins' | 'their coins' | 'my signature' | 'their signature' | 'nothing' | 'voided';

export function fundingStep({ status, fundingSession }: MatchedContract, side: ContractSide): FundingStep {
  if (status === 'voided') return 'voided';
  if (status !== 'awaiting_funding' || fundingSession?.status === 'broadcast') return 'nothing';
  const own = fundingSession?.[side];
  if (!own) return 'my coins';
  if (fundingSession?.status === 'collecting_inputs') return 'their coins';
  return own.signed ? 'their signature' : 'my signature';
}

/** Both sides have to name their coins within ten minutes. */
const COINS_WITHIN_MS = 600_000;

/** Until when the next step has to be done. After that the deal is off. */
export const fundingDeadline = ({ createdAt, fundingSession }: MatchedContract): number =>
  fundingSession?.status === 'collecting_signatures' && fundingSession.signingDeadlineMs
    ? fundingSession.signingDeadlineMs
    : (fundingSession?.inputsDeadlineMs ?? createdAt + COINS_WITHIN_MS);
