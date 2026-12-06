import { useState } from 'react';
import {
  CashAddressType,
  binToHex,
  cashAddressToLockingBytecode,
  encodeCashAddress,
  hash160,
  secp256k1,
} from '@bitauth/libauth';
import { KeyRound, X } from 'lucide-react';
import type { UserIdentity } from './Navbar';

interface WalletModalProps {
  identity: UserIdentity | null;
  onSave: (identity: UserIdentity | null) => void;
  onClose: () => void;
}

export function WalletModal({ identity, onSave, onClose }: WalletModalProps) {
  const [address, setAddress] = useState(identity?.address ?? '');
  const [publicKey, setPublicKey] = useState(identity?.publicKey ?? '');
  const [label, setLabel] = useState(identity?.label ?? 'OPTNWallet');
  const [error, setError] = useState<string | null>(null);

  const handleSave = () => {
    const trimmedAddr = address.trim();
    const trimmedPub = publicKey.trim().toLowerCase();

    if (!trimmedAddr.toLowerCase().startsWith('bitcoincash:')) {
      setError('Payout address must start with bitcoincash:');
      return;
    }
    const decoded = cashAddressToLockingBytecode(trimmedAddr);
    if (typeof decoded === 'string' || decoded.bytecode.length === 0) {
      setError('Invalid Bitcoin Cash CashAddress.');
      return;
    }
    if (!/^(02|03)[0-9a-f]{64}$/.test(trimmedPub)) {
      setError(
        'Mutual redemption public key must be a 66-char compressed hex key starting with 02 or 03.',
      );
      return;
    }
    setError(null);
    onSave({
      address: trimmedAddr,
      publicKey: trimmedPub,
      label: label.trim() || 'OPTNWallet',
      isLocalTestKey: false,
    });
    onClose();
  };

  const handleGenerateTestIdentity = () => {
    const priv = new Uint8Array(32);
    crypto.getRandomValues(priv);
    const pub = secp256k1.derivePublicKeyCompressed(priv);
    if (typeof pub === 'string') {
      setError(pub);
      return;
    }
    const pkh = hash160(pub);
    const encoded = encodeCashAddress({
      prefix: 'bitcoincash',
      type: CashAddressType.p2pkh,
      payload: pkh,
    });
    if (typeof encoded === 'string') {
      setError(encoded);
      return;
    }
    const pubHex = binToHex(pub);
    setAddress(encoded.address);
    setPublicKey(pubHex);
    setLabel('Local Browser Test Key');
    setError(null);
    onSave({
      address: encoded.address,
      publicKey: pubHex,
      label: 'Local Browser Test Key',
      isLocalTestKey: true,
    });
  };

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true">
      <div className="modal">
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            marginBottom: 12,
          }}
        >
          <h3 style={{ margin: 0 }}>Non-Custodial BCH Identity</h3>
          <button type="button" className="btn btn-sm" onClick={onClose}>
            <X size={16} />
          </button>
        </div>

        <p style={{ color: 'var(--text-muted)', fontSize: '0.88rem', marginTop: 0 }}>
          OPTN Hedge never asks for or stores your seed phrase on the server.
          Enter your payout address and compressed public key from{' '}
          <strong>OPTNWallet</strong>, Electron Cash, or Cashonize, or generate a
          local browser test identity for trying the P2P orderbook.
        </p>

        <div className="field">
          <label htmlFor="wallet-label">Label</label>
          <input
            id="wallet-label"
            className="input"
            value={label}
            onChange={(e) => setLabel(e.target.value)}
            placeholder="OPTNWallet"
          />
        </div>

        <div className="field">
          <label htmlFor="wallet-address">Bitcoin Cash Payout Address</label>
          <input
            id="wallet-address"
            className="input mono"
            value={address}
            onChange={(e) => setAddress(e.target.value)}
            placeholder="bitcoincash:qq..."
          />
        </div>

        <div className="field">
          <label htmlFor="wallet-pubkey">
            Compressed Mutual-Redeem Public Key (33 bytes hex)
          </label>
          <input
            id="wallet-pubkey"
            className="input mono"
            value={publicKey}
            onChange={(e) => setPublicKey(e.target.value)}
            placeholder="02... or 03..."
          />
        </div>

        {error && <div className="alert alert-error">{error}</div>}

        {identity?.isLocalTestKey && (
          <div className="alert alert-info">
            Currently using a local browser test keypair (public identity only). Do
            not send large mainnet funds to a test address without exporting keys.
          </div>
        )}

        <div
          style={{
            display: 'flex',
            gap: 10,
            justifyContent: 'space-between',
            flexWrap: 'wrap',
            marginTop: 18,
          }}
        >
          <button
            type="button"
            className="btn"
            onClick={handleGenerateTestIdentity}
          >
            <KeyRound size={16} />
            Generate Test Keypair
          </button>

          <div style={{ display: 'flex', gap: 8 }}>
            {identity && (
              <button
                type="button"
                className="btn btn-danger"
                onClick={() => {
                  onSave(null);
                  onClose();
                }}
              >
                Disconnect
              </button>
            )}
            <button
              type="button"
              className="btn btn-primary"
              onClick={handleSave}
            >
              Save Identity
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
