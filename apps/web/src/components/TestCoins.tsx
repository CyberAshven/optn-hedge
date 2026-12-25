import { useEffect, useState } from 'react';
import { api, type TestCoinGift } from '../api';
import type { Network } from '../core/core';
import { bchText } from '../options';
import { TxLink } from './TxLink';

const ASK_AGAIN_MS = 3_000;
/** For when there are none here. */
const OTHER_FAUCET = 'https://tbch.googol.cash/';

/** Asks for coins of the test network and says when they have arrived. */
export function TestCoins({ address, network }: { address: string; network: Network }) {
  const [asked, setAsked] = useState(false);
  const [gift, setGift] = useState<TestCoinGift | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    if (!asked) return;
    let ended = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ask = async () => {
      try {
        const answer = await api.askForTestCoins(address);
        if (ended) return;
        setGift(answer.gift);
        if (!answer.gift.txid) timer = setTimeout(() => void ask(), ASK_AGAIN_MS);
      } catch (error) {
        if (ended) return;
        setAsked(false);
        setProblem(error instanceof Error ? error.message : String(error));
      }
    };
    void ask();
    return () => {
      ended = true;
      clearTimeout(timer);
    };
  }, [asked, address]);

  if (gift?.txid) {
    return (
      <div className="alert alert-success">
        {bchText(BigInt(gift.satoshis ?? 0))} are in your wallet, in several coins, so that you can place several orders
        at once: <TxLink txid={gift.txid} network={network} />
      </div>
    );
  }
  return (
    <div>
      <button
        type="button"
        className="btn btn-sm btn-primary"
        disabled={asked}
        onClick={() => {
          setProblem(null);
          setAsked(true);
        }}
      >
        {asked ? 'On their way…' : 'Get test coins'}
      </button>
      {problem && (
        <div className="alert alert-info">
          {problem} There are some at{' '}
          <a href={OTHER_FAUCET} target="_blank" rel="noreferrer">
            another faucet
          </a>{' '}
          too.
        </div>
      )}
    </div>
  );
}
