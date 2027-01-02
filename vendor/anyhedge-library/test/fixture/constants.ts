import type { Utxo } from 'cashscript';
import type { ContractSide } from '../../lib/index.js';
import { DUST_LIMIT, SATS_PER_BCH } from '../../lib/constants.js';
import { contractCoinToFunding } from '../../lib/util/anyhedge-util.js';

export const PROD_ORACLE_PUBKEY = '02bca289e12298914e45f1afdcb6e6fe822b9f9c7cd671fb195c476ac465725e6f';

export const ORACLE_WIF = 'L3arptJTY5isNAyLQt2h4VUw2bjvk3GxfzMknAiuGdC96wSnJGvN';
export const ORACLE_PUBKEY = '029174c105b4d7be73b0e25b3b204dfab054bd2c12f7d7e38a5de4f4d05decc58f';

export const SHORT_WIF = 'L5mXvFcWzsG4A9vKD57kh1HqqBN1hkEUXyaR5fzdcNqwBgmTVSqm';
export const SHORT_PUBKEY = '038bffb48c79f9bcde062d076be660ddd829c345a291f1b27ea40671162b81c4ae';
export const SHORT_ADDRESS = 'bitcoincash:qrhd0pehw7c6j5k6d9ehul5lu32hq2rj0uc766xvnd';

export const LONG_WIF = 'KzxHPjZZ9gqUpqbmA49anBVzrepM8agHiobunudQerd6w7cBqtVS';
export const LONG_PUBKEY = '027dbb7ecd0de50bc35b795a69415b275bc951f8d236bec647a3e19140e957fcd7';
export const LONG_ADDRESS = 'bitcoincash:qrx4ryzzm3t33dkqcvzqqr5auxqmwfy3gsme38xqlg';

export const START_TIMESTAMP = BigInt('1620000000');
export const DEFAULT_DURATION = BigInt(60 * 60 * 24);
export const MATURITY_TIMESTAMP = START_TIMESTAMP + DEFAULT_DURATION;
export const DUMMY_HASH = '0000000000000000000000000000000000000000000000000000000000000001';

export const TAKER_SIDE: ContractSide = 'short';
export const MAKER_SIDE: ContractSide = 'long';

export const DEFAULT_NOMINAL_UNITS = 100000;
export const DEFAULT_START_PRICE = BigInt('22222');
export const DEFAULT_VOLATILITY_PROTECTION = 0.25;
export const DEFAULT_HIGH_LIQUIDATION_PRICE_MULTIPLIER = 11;
export const DEFAULT_LIQUIDATION_PRICE = BigInt('16667');
export const DEFAULT_LIQUIDATION_TIMESTAMP = START_TIMESTAMP + BigInt('3600');
export const DEFAULT_SHORT_PAYOUT = BigInt('599988001');
export const DEFAULT_LONG_PAYOUT = DUST_LIMIT;

export const DEFAULT_FEE_ADDRESS = 'bitcoincash:qzvfvkfljrp3h76dtgyyu6njnnyq2hhfksk6v043nw';

export const COIN_10M_BCH: Utxo =
{
	txid: DUMMY_HASH,
	vout: 0,
	satoshis: BigInt('10000000') * SATS_PER_BCH,
};

export const CONTRACT_FUNDING_10M_BCH = contractCoinToFunding(COIN_10M_BCH);

export const SEVERAL_DIFFERENT_COINS: Utxo[] =
[
	{
		txid: '0000000000000000000000000000000000000000000000000000000000000001',
		vout: 0,
		satoshis: BigInt('10') * SATS_PER_BCH,
	},
	{
		txid: '0202020202020202020202020202020202020202020202020202020202020202',
		vout: 2,
		satoshis: BigInt('5') * SATS_PER_BCH,
	},
	{
		txid: '1212121212121212121212121212121212121212121212121212121212121212',
		vout: 0,
		satoshis: BigInt('7') * SATS_PER_BCH,
	},
];
