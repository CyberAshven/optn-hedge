import { CashAddressType, binToHex, encodeCashAddress, hash160, hexToBin } from '@bitauth/libauth';
import type { BchNetwork } from './chainClient.js';

export function p2pkhLockingBytecodeHex(publicKeyHex: string): string {
  return `76a914${binToHex(hash160(hexToBin(publicKeyHex)))}88ac`;
}

export function p2pkhAddress(publicKeyHex: string, network: BchNetwork): string {
  const encoded = encodeCashAddress({
    prefix: network === 'chipnet' ? 'bchtest' : 'bitcoincash',
    type: CashAddressType.p2pkh,
    payload: hash160(hexToBin(publicKeyHex)),
  });
  if (typeof encoded === 'string') throw new Error(encoded);
  return encoded.address;
}
