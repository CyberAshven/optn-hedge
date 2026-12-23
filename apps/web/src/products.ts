/** Series products and lengths as the site names them. */
export const PRODUCTS: Array<{ id: string; label: string; short: string; long: string }> = [
  { id: 'HEDGE', label: 'Hedge', short: 'Hedge (lock value)', long: 'Long 2x (takes the risk)' },
  { id: 'LONG_2X', label: 'Long 2x', short: 'Short side', long: 'Long 2x' },
  { id: 'LONG_4X', label: 'Long 4x', short: 'Short side', long: 'Long 4x' },
  { id: 'SHORT_2X', label: 'Short 2x', short: 'Short 2x', long: 'Long side' },
];
export const TENORS = ['1D', '7D', '30D', '90D'];
/** Dollars in one lot. */
export const LOT_CURRENCY_UNITS = 10;

export function formatBch(sats: bigint): string {
  return `${(Number(sats) / 1e8).toFixed(6)} BCH`;
}

export function formatPremium(bps: number | null): string {
  if (bps === null) return '—';
  return `${bps > 0 ? '+' : ''}${(bps / 100).toFixed(2)}%`;
}
