import { useEffect, useState } from 'react';
import { api, type OracleWithTick } from '../api';
import { FeeBreakdown } from '../components/FeeBreakdown';
import { PayoutChart } from '../components/PayoutChart';
import type {
  ContractMode,
  ContractSide,
  EnrichedP2POffer,
  MatchedContract,
  SimulationResponse,
} from '../types';
import { makeOffer, takeOffer, type Trader } from '../wallet/directActions';

interface TradePageProps {
  oracles: OracleWithTick[];
  offers: EnrichedP2POffer[];
  /** Whoever trades here, once there is a wallet or an address. */
  trader: Trader | null;
  onOpenWallet: () => void;
  onOfferCreated: (offer: EnrichedP2POffer, cancelToken: string) => void;
  onContractMatched: (contract: MatchedContract) => void;
}

const DURATION_PRESETS = [
  { label: '2 Hours', seconds: 7_200 },
  { label: '1 Day', seconds: 86_400 },
  { label: '3 Days', seconds: 259_200 },
  { label: '7 Days', seconds: 604_800 },
  { label: '14 Days', seconds: 1_209_600 },
  { label: '30 Days', seconds: 2_592_000 },
  { label: '90 Days', seconds: 7_776_000 },
];

/** Where the price has to fall or rise to, as a share of the start price, for a side with this leverage to lose it all. */
const lowestOf = (leverage: number): number => Number((1 - 1 / leverage).toFixed(6));
const highestOf = (leverage: number): number => Number((1 + 1 / (leverage - 1)).toFixed(6));

export function TradePage({
  oracles,
  offers,
  trader,
  onOpenWallet,
  onOfferCreated,
  onContractMatched,
}: TradePageProps) {
  const [chosenOracle, setOraclePublicKey] = useState<string | null>(null);
  const oraclePublicKey = chosenOracle ?? oracles.find(({ unitCode }) => unitCode === 'USD')?.publicKey;
  const [mode, setMode] = useState<ContractMode>('hedge');
  const [collateralBch, setCollateralBch] = useState('0.1');
  const [protectionPct, setProtectionPct] = useState(25);
  const [leverage, setLeverage] = useState(3);
  const [durationSeconds, setDurationSeconds] = useState(604_800);
  const [makerPremiumBps, setMakerPremiumBps] = useState(0);
  const [sim, setSim] = useState<SimulationResponse | null>(null);
  const [simError, setSimError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);

  const side: ContractSide = mode === 'long' ? 'long' : 'short';
  const lowMult =
    mode === 'hedge'
      ? Number((1 - protectionPct / 100).toFixed(6))
      : mode === 'long'
        ? lowestOf(leverage)
        : 0.75;
  const highMult = mode === 'short' ? highestOf(leverage) : 10;

  useEffect(() => {
    let active = true;
    const bchNum = Number(collateralBch);
    if (!oraclePublicKey || !Number.isFinite(bchNum) || bchNum <= 0) return;

    const timer = setTimeout(() => {
      api
        .simulate({
          oraclePublicKey,
          mode,
          side,
          collateralBch: bchNum,
          lowLiquidationPriceMultiplier: lowMult,
          highLiquidationPriceMultiplier: highMult,
          durationInSeconds: durationSeconds,
          makerPremiumBps,
        })
        .then((res) => {
          if (active) {
            setSim(res);
            setSimError(null);
          }
        })
        .catch((err) => {
          if (active) {
            setSimError(err instanceof Error ? err.message : 'Simulation failed');
          }
        });
    }, 150);

    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [
    oraclePublicKey,
    mode,
    side,
    collateralBch,
    lowMult,
    highMult,
    durationSeconds,
    makerPremiumBps,
  ]);

  const selectedOracle = oracles.find((o) => o.publicKey === oraclePublicKey);

  const handlePostOffer = async () => {
    if (!trader) {
      onOpenWallet();
      return;
    }
    const bchNum = Number(collateralBch);
    if (!selectedOracle) return;
    if (!Number.isFinite(bchNum) || bchNum <= 0.0005) {
      setSimError('Enter at least 0.001 BCH collateral.');
      return;
    }
    setSubmitting(true);
    setStatusMsg(null);
    setSimError(null);
    const terms = {
      unitCode: selectedOracle.unitCode,
      makerSide: side,
      mode,
      collateralBch: bchNum,
      lowLiquidationPriceMultiplier: lowMult,
      highLiquidationPriceMultiplier: highMult,
      durationInSeconds: durationSeconds,
      makerPremiumBps,
    };
    try {
      const { offer, cancelToken } = await makeOffer(trader, terms, selectedOracle);
      onOfferCreated(offer, cancelToken);
      setStatusMsg(
        `Your offer ${offer.id} is in the order book. When somebody takes it, both of you have ten minutes to fund the contract, so keep this page open. It tells you when that happens.`,
      );
    } catch (err) {
      setSimError(err instanceof Error ? err.message : 'Failed to post offer');
    } finally {
      setSubmitting(false);
    }
  };

  const handleTakeCounterOffer = async (offer: EnrichedP2POffer) => {
    if (!trader) {
      onOpenWallet();
      return;
    }
    if (!selectedOracle) return;
    setSubmitting(true);
    setSimError(null);
    try {
      onContractMatched(await takeOffer(trader, offer, selectedOracle));
    } catch (err) {
      setSimError(err instanceof Error ? err.message : 'Failed to match offer');
    } finally {
      setSubmitting(false);
    }
  };

  const counterSide: ContractSide = side === 'short' ? 'long' : 'short';
  const matchingCounterOffers = offers.filter(
    (o) =>
      o.oraclePublicKey === oraclePublicKey &&
      o.takerSide === side,
  );

  return (
    <div>
      <h2 style={{ marginTop: 0 }}>Create or Match AnyHedge v0.12 Position</h2>
      <div className="grid-trade">
        <div className="card">
          <div className="segmented" role="tablist">
            <button
              type="button"
              className={mode === 'hedge' ? 'active' : ''}
              onClick={() => setMode('hedge')}
            >
              Hedge (1x Short)
            </button>
            <button
              type="button"
              className={mode === 'long' ? 'active' : ''}
              onClick={() => setMode('long')}
            >
              Long BCH
            </button>
            <button
              type="button"
              className={mode === 'short' ? 'active' : ''}
              onClick={() => setMode('short')}
            >
              Short BCH
            </button>
          </div>

          <div className="field">
            <label htmlFor="oracle-select">
              <span>Target Asset Oracle</span>
              <span className="mono">
                {selectedOracle?.latestTick
                  ? `${selectedOracle.latestTick.humanPrice.toFixed(2)} ${selectedOracle.unitCode}`
                  : ''}
              </span>
            </label>
            <select
              id="oracle-select"
              className="select"
              value={oraclePublicKey ?? ''}
              onChange={(e) => setOraclePublicKey(e.target.value)}
            >
              {oracles.map((o) => (
                <option
                  key={o.publicKey}
                  value={o.publicKey}
                  disabled={!o.openForNewContracts}
                >
                  {o.pairLabel} — {o.unitName}
                  {o.openForNewContracts ? '' : ' (oracle ending — closed)'}
                </option>
              ))}
            </select>
          </div>

          <div className="field">
            <label htmlFor="collateral-input">
              <span>Your Collateral ({side.toUpperCase()} side)</span>
              <span>BCH</span>
            </label>
            <input
              id="collateral-input"
              type="number"
              min="0.01"
              step="0.05"
              className="input mono"
              value={collateralBch}
              onChange={(e) => setCollateralBch(e.target.value)}
            />
          </div>

          {mode === 'hedge' ? (
            <div className="field">
              <label htmlFor="protection-slider">
                <span>Downside Price Protection</span>
                <span className="mono">{protectionPct}% drop</span>
              </label>
              <input
                id="protection-slider"
                type="range"
                min={15}
                max={80}
                step={5}
                value={protectionPct}
                onChange={(e) => setProtectionPct(Number(e.target.value))}
              />
            </div>
          ) : (
            <div className="field">
              <label htmlFor="leverage-slider">
                <span>{mode === 'long' ? 'Long' : 'Short'} Leverage</span>
                <span className="mono">{leverage.toFixed(1)}x</span>
              </label>
              <input
                id="leverage-slider"
                type="range"
                min={1.5}
                max={6}
                step={0.5}
                value={leverage}
                onChange={(e) => setLeverage(Number(e.target.value))}
              />
            </div>
          )}

          <div className="field">
            <label htmlFor="duration-select">
              <span>Contract Duration</span>
              <span className="mono">
                {(durationSeconds / 86_400).toFixed(2)} days
              </span>
            </label>
            <select
              id="duration-select"
              className="select"
              value={durationSeconds}
              onChange={(e) => setDurationSeconds(Number(e.target.value))}
            >
              {DURATION_PRESETS.map((d) => (
                <option
                  key={d.seconds}
                  value={d.seconds}
                  disabled={
                    selectedOracle !== undefined &&
                    Date.now() / 1000 + d.seconds >
                      selectedOracle.latestSafeMaturityTimestamp
                  }
                >
                  {d.label}
                </option>
              ))}
            </select>
          </div>

          <div className="field">
            <label htmlFor="premium-slider">
              <span>Optional P2P Maker Premium / Discount</span>
              <span className="mono">
                {makerPremiumBps >= 0 ? `+${makerPremiumBps}` : makerPremiumBps}{' '}
                bps ({(makerPremiumBps / 100).toFixed(2)}%)
              </span>
            </label>
            <input
              id="premium-slider"
              type="range"
              min={-250}
              max={250}
              step={5}
              value={makerPremiumBps}
              onChange={(e) => setMakerPremiumBps(Number(e.target.value))}
            />
          </div>

          {simError && <div className="alert alert-error">{simError}</div>}
          {statusMsg && <div className="alert alert-success">{statusMsg}</div>}

          <button
            type="button"
            className="btn btn-primary"
            style={{ width: '100%', marginTop: 18 }}
            disabled={submitting}
            onClick={handlePostOffer}
          >
            {trader
              ? `Post P2P ${mode.toUpperCase()} Offer (Need ${counterSide.toUpperCase()} Taker)`
              : 'Connect a wallet to post an offer'}
          </button>
        </div>

        <div>
          {sim ? (
            <div className="card">
              <div
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'center',
                  flexWrap: 'wrap',
                  gap: 8,
                }}
              >
                <h3 style={{ margin: 0 }}>
                  Live Simulation — {sim.unitCode} / BCH
                </h3>
                <span className="mono tag tag-sky">
                  Start Price: {sim.humanStartPrice.toFixed(4)} {sim.unitCode}
                </span>
              </div>

              <div className="stat-grid" style={{ marginTop: 14 }}>
                <div className="stat-box">
                  <div className="k">Low Liquidation</div>
                  <div className="v mono" style={{ color: 'var(--red)' }}>
                    {sim.humanLowLiquidationPrice.toFixed(2)} {sim.unitCode}
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">High Liquidation</div>
                  <div className="v mono" style={{ color: 'var(--amber)' }}>
                    {sim.mode === 'hedge'
                      ? `${sim.humanHighLiquidationPrice.toFixed(2)} ${sim.unitCode} (1x)`
                      : `${sim.humanHighLiquidationPrice.toFixed(2)} ${sim.unitCode}`}
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Short Collateral</div>
                  <div className="v mono">
                    {(Number(sim.shortInputSatoshis) / 1e8).toFixed(6)} BCH
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Long Collateral</div>
                  <div className="v mono">
                    {(Number(sim.longInputSatoshis) / 1e8).toFixed(6)} BCH
                  </div>
                </div>
              </div>

              <PayoutChart
                curve={sim.payoutCurve}
                humanStartPrice={sim.humanStartPrice}
                humanLowLiqPrice={sim.humanLowLiquidationPrice}
                humanHighLiqPrice={sim.humanHighLiquidationPrice}
                unitCode={sim.unitCode}
              />

              <FeeBreakdown
                outputs={sim.devFeeOutputs}
                totalSats={sim.totalDevFeeSatoshis}
              />
            </div>
          ) : (
            <div className="card">
              <p style={{ color: 'var(--text-muted)', margin: 0 }}>
                Calculating live AnyHedge v0.12 parameters...
              </p>
            </div>
          )}

          <div className="card" style={{ marginTop: 18 }}>
            <h3 style={{ marginTop: 0 }}>
              Matching Open P2P Offers (Take {side.toUpperCase()} Side)
            </h3>
            {matchingCounterOffers.length === 0 ? (
              <p style={{ color: 'var(--text-muted)', marginBottom: 0 }}>
                No open counter-offers for this oracle &amp; side yet. Post your
                offer on the left so a peer can match it!
              </p>
            ) : (
              <div className="table-wrap">
                <table className="stacked">
                  <thead>
                    <tr>
                      <th>Mode</th>
                      <th>Your Side</th>
                      <th>Required Input</th>
                      <th>Duration</th>
                      <th>Action</th>
                    </tr>
                  </thead>
                  <tbody>
                    {matchingCounterOffers.map((o) => (
                      <tr key={o.id}>
                        <td>{o.mode.toUpperCase()}</td>
                        <td data-label="Your side">
                          <span className="tag tag-green">
                            {o.takerSide.toUpperCase()}
                          </span>
                        </td>
                        <td className="mono" data-label="Required input">
                          {o.estimatedTakerInputSatoshis === null
                            ? '—'
                            : `${(
                                Number(o.estimatedTakerInputSatoshis) / 1e8
                              ).toFixed(5)} BCH`}
                        </td>
                        <td className="mono" data-label="Duration">
                          {(o.durationInSeconds / 86_400).toFixed(1)}d
                        </td>
                        <td>
                          <button
                            type="button"
                            className="btn btn-sm btn-primary"
                            disabled={submitting}
                            onClick={() => void handleTakeCounterOffer(o)}
                          >
                            Take Offer
                          </button>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
