import { useMemo } from 'react';
import { fundingDeadline, fundingStep } from '../contracts';
import type { MatchedContract } from '../types';
import { loadRecords, myPart } from '../wallet/records';

/**
 * Tells a trader on every page that a contract waits for them. There are ten minutes to name the coins, and two to
 * sign, so nobody should have to look for it.
 */
export function WaitingContract({
  contracts,
  onOpenContract,
}: {
  contracts: MatchedContract[];
  onOpenContract: (address: string) => void;
}) {
  const waiting = useMemo(() => {
    const records = loadRecords();
    return contracts.find((contract) => {
      const part = myPart(contract, records);
      return part && ['my coins', 'my signature'].includes(fundingStep(contract, part.side));
    });
  }, [contracts]);
  if (!waiting) return null;
  const until = new Date(fundingDeadline(waiting)).toLocaleTimeString();
  return (
    <div className="alert alert-info waiting-contract" role="status">
      <span>
        <strong>A contract waits for your wallet until {until}.</strong> Somebody took the other side. If you miss the
        time, the deal is off.
      </span>
      <button
        type="button"
        className="btn btn-sm btn-primary"
        onClick={() => onOpenContract(waiting.contractAddress)}
      >
        Fund it now
      </button>
    </div>
  );
}
