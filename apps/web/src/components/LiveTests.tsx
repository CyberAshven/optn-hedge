import results from '../live-tests.json';
import { TxLink } from './TxLink';

/** What `scripts/chipnet/scenarios.mts` did on chipnet and saw there. The file is what it wrote. */
export const LIVE_TESTS = results;

const lastDay = LIVE_TESTS.map(({ endedAt }) => endedAt.slice(0, 10))
  .sort()
  .at(-1);

export function LiveTests() {
  return (
    <>
      <p className="muted">Last run on {lastDay}, with test wallets. The numbers open the transactions.</p>
      <ul className="live-tests">
        {LIVE_TESTS.map(({ name, what, saw, passed, transactions }) => (
          <li key={name}>
            <span className={passed ? 'tag tag-green' : 'tag tag-red'}>{passed ? 'Works' : 'Failed'}</span>
            <div>
              {what}
              <p className="muted">{saw}</p>
              {transactions.length > 0 && (
                <p className="live-links">
                  {transactions.map((txid, index) => (
                    <TxLink key={txid} txid={txid} network="chipnet">
                      {String(index + 1)}
                    </TxLink>
                  ))}
                </p>
              )}
            </div>
          </li>
        ))}
      </ul>
    </>
  );
}
