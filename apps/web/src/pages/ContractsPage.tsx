import { useEffect, useState } from 'react';
import QRCode from 'qrcode';
import type { MatchedContract } from '@optn-hedge/shared';
import { api } from '../api';
import { FeeBreakdown } from '../components/FeeBreakdown';

interface ContractsPageProps {
  contracts: MatchedContract[];
  selectedAddress: string | null;
  onSelectAddress: (address: string) => void;
  onContractUpdated: (contract: MatchedContract) => void;
}

export function ContractsPage({
  contracts,
  selectedAddress,
  onSelectAddress,
  onContractUpdated,
}: ContractsPageProps) {
  const selected =
    contracts.find((c) => c.contractAddress === selectedAddress) ??
    contracts[0] ??
    null;

  const [qrDataUrl, setQrDataUrl] = useState<string>('');
  const [txIdInput, setTxIdInput] = useState('');
  const [voutInput, setVoutInput] = useState('0');
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!selected) {
      setQrDataUrl('');
      return;
    }
    QRCode.toDataURL(selected.contractAddress, {
      margin: 1,
      width: 170,
      color: { dark: '#26de81', light: '#0a1017' },
    })
      .then(setQrDataUrl)
      .catch(() => setQrDataUrl(''));
  }, [selected?.contractAddress]);

  const handleRegisterFunding = async () => {
    if (!selected) return;
    setBusy(true);
    setError(null);
    setMsg(null);
    try {
      const res = await api.registerFunding(selected.contractAddress, {
        fundingTxId: txIdInput.trim(),
        fundingOutputIndex: Number.parseInt(voutInput, 10) || 0,
        fundingSatoshis: selected.payoutSats,
      });
      onContractUpdated(res.contract);
      setMsg('Funding TXID recorded! Self-hosted Settlement Watcher is now tracking this contract.');
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Funding registration failed');
    } finally {
      setBusy(false);
    }
  };

  const handleCheckSettlement = async () => {
    if (!selected) return;
    setBusy(true);
    setError(null);
    setMsg(null);
    try {
      const res = await api.checkSettlement(selected.contractAddress);
      onContractUpdated(res.contract);
      const ev = res.contract.settlementEvaluation;
      setMsg(
        ev?.ready
          ? `Settlement Triggered (${ev.reason}): Short=${ev.shortPayoutSatoshis} sats, Long=${ev.longPayoutSatoshis} sats.`
          : `Checked live oracle (${ev?.oraclePriceValue}): contract remains active inside boundaries.`,
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Settlement check failed');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div>
      <h2 style={{ marginTop: 0 }}>Matched AnyHedge v0.12 Contracts</h2>

      {contracts.length === 0 ? (
        <div className="card">
          <p style={{ color: 'var(--text-muted)', margin: 0 }}>
            No contracts have been matched yet. Post or take an offer from the
            Orderbook to compile a live AnyHedge v0.12 P2SH32 address.
          </p>
        </div>
      ) : (
        <div className="grid-trade">
          <div className="card">
            <h3 style={{ marginTop: 0 }}>Contract History ({contracts.length})</h3>
            <div style={{ display: 'grid', gap: 8 }}>
              {contracts.map((c) => (
                <button
                  key={c.contractAddress}
                  type="button"
                  onClick={() => onSelectAddress(c.contractAddress)}
                  style={{
                    textAlign: 'left',
                    padding: '10px 12px',
                    borderRadius: 9,
                    border:
                      selected?.contractAddress === c.contractAddress
                        ? '1px solid var(--emerald)'
                        : '1px solid var(--border)',
                    background: 'var(--bg-input)',
                    color: 'var(--text)',
                    cursor: 'pointer',
                  }}
                >
                  <div
                    style={{
                      display: 'flex',
                      justifyContent: 'space-between',
                      gap: 8,
                    }}
                  >
                    <strong>
                      {c.unitCode}/BCH ({c.mode.toUpperCase()})
                    </strong>
                    <span className="tag tag-sky">{c.status}</span>
                  </div>
                  <div
                    className="mono"
                    style={{
                      fontSize: '0.76rem',
                      color: 'var(--text-muted)',
                      marginTop: 4,
                      wordBreak: 'break-all',
                    }}
                  >
                    {c.contractAddress}
                  </div>
                </button>
              ))}
            </div>
          </div>

          {selected && (
            <div className="card">
              <div
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'flex-start',
                  gap: 16,
                  flexWrap: 'wrap',
                }}
              >
                <div style={{ flex: 1, minWidth: 240 }}>
                  <span className="tag tag-green">{selected.status}</span>
                  <h3 style={{ margin: '8px 0 6px' }}>
                    {selected.unitCode}/BCH Contract Details
                  </h3>
                  <div
                    className="mono"
                    style={{
                      fontSize: '0.82rem',
                      wordBreak: 'break-all',
                      color: 'var(--emerald)',
                    }}
                  >
                    {selected.contractAddress}
                  </div>
                </div>
                {qrDataUrl && (
                  <img
                    src={qrDataUrl}
                    alt="Contract P2SH32 QR"
                    style={{
                      borderRadius: 8,
                      border: '1px solid var(--border)',
                    }}
                  />
                )}
              </div>

              <div className="stat-grid" style={{ marginTop: 16 }}>
                <div className="stat-box">
                  <div className="k">Start Price</div>
                  <div className="v mono">
                    {selected.humanStartPrice} {selected.unitCode}
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Nominal Value</div>
                  <div className="v mono">{selected.nominalUnits} units</div>
                </div>
                <div className="stat-box">
                  <div className="k">Contract Locked Sats</div>
                  <div className="v mono">
                    {Number(selected.payoutSats).toLocaleString()} sats
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Short Total Required</div>
                  <div className="v mono">
                    {Number(
                      selected.shortRequiredFundingSatoshis,
                    ).toLocaleString()}{' '}
                    sats
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Long Total Required</div>
                  <div className="v mono">
                    {Number(
                      selected.longRequiredFundingSatoshis,
                    ).toLocaleString()}{' '}
                    sats
                  </div>
                </div>
                <div className="stat-box">
                  <div className="k">Maturity Timestamp</div>
                  <div className="v mono">
                    {new Date(
                      Number(selected.maturityTimestamp) * 1000,
                    ).toISOString()}
                  </div>
                </div>
              </div>

              <FeeBreakdown
                outputs={selected.devFeeOutputs}
                totalSats={selected.totalDevFeeSatoshis}
              />

              <div className="card-subtle" style={{ marginTop: 16 }}>
                <h4 style={{ margin: '0 0 8px' }}>
                  Collaborative Funding &amp; Watcher Registration
                </h4>
                <p
                  style={{
                    color: 'var(--text-muted)',
                    fontSize: '0.84rem',
                    marginTop: 0,
                  }}
                >
                  Once both peers collaboratively fund{' '}
                  <span className="mono">{selected.contractAddress}</span> (plus
                  the OPTN Dev Fee outputs above), submit the funding TXID so
                  OPTN&apos;s self-hosted watcher tracks liquidation and
                  maturation.
                </p>

                <div className="grid-2">
                  <div className="field" style={{ marginTop: 0 }}>
                    <label htmlFor="funding-txid">Funding TXID (64 hex)</label>
                    <input
                      id="funding-txid"
                      className="input mono"
                      value={txIdInput}
                      onChange={(e) => setTxIdInput(e.target.value)}
                      placeholder="64-character hex transaction id"
                    />
                  </div>
                  <div className="field" style={{ marginTop: 0 }}>
                    <label htmlFor="funding-vout">Contract Output Index</label>
                    <input
                      id="funding-vout"
                      className="input mono"
                      value={voutInput}
                      onChange={(e) => setVoutInput(e.target.value)}
                    />
                  </div>
                </div>

                {error && <div className="alert alert-error">{error}</div>}
                {msg && <div className="alert alert-success">{msg}</div>}

                <div style={{ display: 'flex', gap: 10, marginTop: 12, flexWrap: 'wrap' }}>
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    disabled={busy}
                    onClick={handleRegisterFunding}
                  >
                    Register Funding TXID
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={busy}
                    onClick={handleCheckSettlement}
                  >
                    Check Live Settlement Trigger
                  </button>
                </div>
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
