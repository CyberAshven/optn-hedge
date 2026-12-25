import { useEffect, useState } from 'react';
import QRCode from 'qrcode';
import { cashAddressToLockingBytecode } from '@bitauth/libauth';
import { Link2, X } from 'lucide-react';
import type { Network } from '../core/core';
import type { UserIdentity } from './Navbar';
import { TestCoins } from './TestCoins';
import type { WalletStatus, WizardConnectWallet } from '../wallet/wizardConnect';

interface WalletModalProps {
  network: Network;
  identity: UserIdentity | null;
  wallet: WizardConnectWallet | null;
  walletStatus: WalletStatus;
  onSave: (identity: UserIdentity | null) => void;
  onClose: () => void;
}

/**
 * Browsers have `navigator.clipboard` over https and on localhost only. On a plain network address, such as
 * http://192.168.0.10:8080, the older way still works.
 */
async function copyText(text: string): Promise<void> {
  if (navigator.clipboard) return navigator.clipboard.writeText(text);
  const field = document.createElement('textarea');
  field.value = text;
  document.body.append(field);
  field.select();
  const copied = document.execCommand('copy');
  field.remove();
  if (!copied) throw new Error('This browser does not let the page copy. Use the QR code or "Open in wallet".');
}

function WizardConnectSection({
  network,
  wallet,
  status,
}: {
  network: Network;
  wallet: WizardConnectWallet | null;
  status: WalletStatus;
}) {
  const [qr, setQr] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copiedUri, setCopiedUri] = useState<string | null>(null);

  useEffect(() => {
    if (status.state !== 'pairing' || !status.qrUri) {
      setQr('');
      return;
    }
    QRCode.toDataURL(status.qrUri, { margin: 1, width: 220 })
      .then(setQr)
      .catch(() => setQr(''));
  }, [status.state, status.qrUri]);

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  if (!wallet) {
    return <div className="alert alert-info">Loading network settings…</div>;
  }

  return (
    <div className="card-subtle" style={{ marginTop: 12 }}>
      <h4 style={{ margin: '0 0 6px' }}>WizardConnect</h4>
      <p style={{ color: 'var(--text-muted)', fontSize: '0.86rem', marginTop: 0 }}>
        Pair Paytaca, Selene or any WizardConnect wallet. The wallet shares its public keys and signs
        each order and funding transaction; your keys never leave it.
      </p>

      {status.state === 'connected' && (
        <>
          <div className="alert alert-success">
            Connected to <strong>{status.walletName}</strong>:{' '}
            <span className="mono" style={{ wordBreak: 'break-all' }}>
              {wallet.identity().address}
            </span>
          </div>
          {network === 'chipnet' && <TestCoins address={wallet.identity().address} network={network} />}
        </>
      )}
      {status.state === 'resuming' && (
        <div className="alert alert-info">
          Reconnecting to {status.walletName}. Open the wallet if it does not answer.
        </div>
      )}
      {status.state === 'pairing' && (
        <div style={{ display: 'grid', justifyItems: 'center', gap: 8 }}>
          {qr && (
            <img
              src={qr}
              alt="WizardConnect pairing QR code"
              style={{ borderRadius: 8, border: '1px solid var(--border)' }}
            />
          )}
          <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', justifyContent: 'center' }}>
            <a className="btn btn-sm" href={status.uri}>
              <Link2 size={14} /> Open in wallet
            </a>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() =>
                void run(async () => {
                  const uri = status.uri ?? '';
                  await copyText(uri);
                  setCopiedUri(uri);
                })
              }
            >
              {copiedUri === status.uri ? 'Link copied' : 'Copy link'}
            </button>
          </div>
          <span style={{ color: 'var(--text-muted)', fontSize: '0.8rem' }}>
            Scan with your wallet, or paste the link into it. Waiting for the wallet…
          </span>
        </div>
      )}
      {(error || status.error) && <div className="alert alert-error">{error ?? status.error}</div>}

      <div style={{ display: 'flex', gap: 8, marginTop: 10 }}>
        {status.state === 'connected' || status.state === 'resuming' ? (
          <button
            type="button"
            className="btn btn-danger btn-sm"
            disabled={busy}
            onClick={() => void run(() => wallet.disconnect())}
          >
            Disconnect wallet
          </button>
        ) : (
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={busy}
            onClick={() => void run(() => wallet.connect())}
          >
            {status.state === 'pairing' ? 'New pairing code' : 'Connect with WizardConnect'}
          </button>
        )}
      </div>
    </div>
  );
}

export function WalletModal({ network, identity, wallet, walletStatus, onSave, onClose }: WalletModalProps) {
  const [showManual, setShowManual] = useState(identity?.source === 'manual');
  const [address, setAddress] = useState(identity?.source === 'wizardconnect' ? '' : identity?.address ?? '');
  const [publicKey, setPublicKey] = useState(
    identity?.source === 'wizardconnect' ? '' : identity?.publicKey ?? '',
  );
  const [label, setLabel] = useState(identity?.label ?? 'My wallet');
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    document.addEventListener('keydown', closeOnEscape);
    return () => document.removeEventListener('keydown', closeOnEscape);
  }, [onClose]);

  const handleSave = () => {
    const trimmedAddr = address.trim();
    const trimmedPub = publicKey.trim().toLowerCase();
    const decoded = cashAddressToLockingBytecode(trimmedAddr);
    if (typeof decoded === 'string' || decoded.bytecode.length === 0) {
      setError('Invalid Bitcoin Cash CashAddress.');
      return;
    }
    if (!/^(02|03)[0-9a-f]{64}$/.test(trimmedPub)) {
      setError('Public key must be a 66-character compressed hex key starting with 02 or 03.');
      return;
    }
    setError(null);
    onSave({ address: trimmedAddr, publicKey: trimmedPub, label: label.trim() || 'My wallet', source: 'manual' });
    onClose();
  };

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true">
      <div className="modal">
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginBottom: 4 }}>
          <h3 style={{ margin: 0 }}>Connect a Bitcoin Cash wallet</h3>
          <button type="button" className="btn btn-sm" onClick={onClose} aria-label="Close">
            <X size={16} />
          </button>
        </div>

        <WizardConnectSection network={network} wallet={wallet} status={walletStatus} />

        <button
          type="button"
          className="btn btn-sm"
          style={{ marginTop: 14 }}
          onClick={() => setShowManual((v) => !v)}
        >
          {showManual ? 'Hide manual entry' : 'Enter an address and key manually'}
        </button>

        {showManual && (
          <div className="card-subtle" style={{ marginTop: 10 }}>
            <p style={{ color: 'var(--text-muted)', fontSize: '0.84rem', marginTop: 0 }}>
              For peer-to-peer offers only. Auction orders need a connected wallet to sign them.
            </p>
            <div className="field">
              <label htmlFor="wallet-label">Label</label>
              <input id="wallet-label" className="input" value={label} onChange={(e) => setLabel(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="wallet-address">Payout address</label>
              <input
                id="wallet-address"
                className="input mono"
                value={address}
                onChange={(e) => setAddress(e.target.value)}
                placeholder="bitcoincash:qq..."
              />
            </div>
            <div className="field">
              <label htmlFor="wallet-pubkey">Compressed public key (33 bytes hex)</label>
              <input
                id="wallet-pubkey"
                className="input mono"
                value={publicKey}
                onChange={(e) => setPublicKey(e.target.value)}
                placeholder="02... or 03..."
              />
            </div>
            {error && <div className="alert alert-error">{error}</div>}
            <div style={{ display: 'flex', gap: 8, justifyContent: 'flex-end', marginTop: 14 }}>
              {identity?.source === 'manual' && (
                <button
                  type="button"
                  className="btn btn-danger"
                  onClick={() => {
                    onSave(null);
                    onClose();
                  }}
                >
                  Forget
                </button>
              )}
              <button type="button" className="btn btn-primary" onClick={handleSave}>
                Save
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
