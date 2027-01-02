import { castContractDataV1toContractDataV2 } from '../../lib/util/compatibility-util.js';
import { SettlementTypeV1, SettlementTypeV2 } from '../../lib/interfaces/index.js';
import type { ContractDataV1, ContractDataV2 } from '../../lib/interfaces/index.js';

interface CastContractDataV1ToContractDataV2TestCase
{
	v1: ContractDataV1;
	v2: ContractDataV2;
}

const unsettledTestCase: CastContractDataV1ToContractDataV2TestCase = {
	v1: {
		version: 'AnyHedge v0.11',
		address: 'bitcoincash:pq37yna5c2k7vc6e0nkxtqlpujkcn0qllvvrpy7sxk',
		parameters: {
			maturityTimestamp: 1710129469,
			startTimestamp: 1710122260,
			highLiquidationPrice: 410940,
			lowLiquidationPrice: 32875,
			payoutSats: 1520913,
			nominalUnitsXSatsPerBch: 50000000000,
			oraclePublicKey: '02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818',
			longLockScript: '76a91414096600b93c7b50c29fe25582c4906f946e74bf88ac',
			hedgeLockScript: '76a914a30934e855a4d0e14c9d07d54853911e6b328d2988ac',
			enableMutualRedemption: 0,
			longMutualRedeemPublicKey: '03551dd2a6e60143ec31267f910ec34ac64c2ab6c9bbdf09f7d8685f500d8eda50',
			hedgeMutualRedeemPublicKey: '028b713d865d13156754a7085fe6b0c2db507fa977990db986b7737a045ab56ea0',
		},
		metadata: {
			takerSide: 'hedge',
			makerSide: 'long',
			hedgePayoutAddress: 'bitcoincash:qz3sjd8g2kjdpc2vn5ra2jznjy0xkv5d9ygcflztay',
			longPayoutAddress: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
			startingOracleMessage: '1465ee6576e6070060e6070086a00000',
			startingOracleSignature: 'c2097c1c0de5e166a47a357e31bc4b5a8536e5da6828c2746a221650f09e69deb241ebd048f4770b869f9fb71f675623b4e1f9cc3093961cd5beedd9d90ca35a',
			durationInSeconds: 7209,
			highLiquidationPriceMultiplier: 10,
			lowLiquidationPriceMultiplier: 0.8,
			startPrice: 41094,
			nominalUnits: 500,
			hedgeInputInOracleUnits: 500.00014962,
			longInputInOracleUnits: 125.00383860000001,
			hedgeInputInSatoshis: 1216723,
			longInputInSatoshis: 304190,
			minerCostInSatoshis: 630,
		},
		fundings: [
			{
				fundingTransactionHash: '22427416f8d3514a34bcfac36b62720108b587f15a6702b77f4afecea7e9fbc3',
				fundingOutputIndex: 0,
				fundingSatoshis: 1522089,
			},
		],
		fees: [
			{
				address: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
				satoshis: 9819,
				name: 'Liquidity premium',
				description: 'Provides counterparty liquidity at a premium.',
			},
			{
				address: 'bitcoincash:qzccgk7lqlpq8qdwfzwvl2cv89vup7kxgg4rz0dgdt',
				satoshis: 546,
				name: 'Settlement Service Fee',
				description: 'Validates contract parameters and then monitors the contracts oracle prices and automates settlement.',
			},
		],
	},
	v2: {
		version: 'AnyHedge v0.12 (casted from v0.11)',
		address: 'bitcoincash:pq37yna5c2k7vc6e0nkxtqlpujkcn0qllvvrpy7sxk',
		fees: [
			{
				name: 'Liquidity premium',
				description: 'Provides counterparty liquidity at a premium.',
				address: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
				satoshis: 9819n,
			},
			{
				name: 'Settlement Service Fee',
				description: 'Validates contract parameters and then monitors the contracts oracle prices and automates settlement.',
				address: 'bitcoincash:qzccgk7lqlpq8qdwfzwvl2cv89vup7kxgg4rz0dgdt',
				satoshis: 546n,
			},
		],
		parameters: {
			oraclePublicKey: '02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818',
			lowLiquidationPrice: 32875n,
			highLiquidationPrice: 410940n,
			startTimestamp: 1710122260n,
			maturityTimestamp: 1710129469n,
			nominalUnitsXSatsPerBch: 50000000000n,
			satsForNominalUnitsAtHighLiquidation: 0n,
			payoutSats: 1520913n,
			shortLockScript: '76a914a30934e855a4d0e14c9d07d54853911e6b328d2988ac',
			longLockScript: '76a91414096600b93c7b50c29fe25582c4906f946e74bf88ac',
			enableMutualRedemption: 0n,
			shortMutualRedeemPublicKey: '028b713d865d13156754a7085fe6b0c2db507fa977990db986b7737a045ab56ea0',
			longMutualRedeemPublicKey: '03551dd2a6e60143ec31267f910ec34ac64c2ab6c9bbdf09f7d8685f500d8eda50',
		},
		metadata: {
			takerSide: 'short',
			makerSide: 'long',
			shortPayoutAddress: 'bitcoincash:qz3sjd8g2kjdpc2vn5ra2jznjy0xkv5d9ygcflztay',
			longPayoutAddress: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
			startingOracleMessage: '1465ee6576e6070060e6070086a00000',
			startingOracleSignature: 'c2097c1c0de5e166a47a357e31bc4b5a8536e5da6828c2746a221650f09e69deb241ebd048f4770b869f9fb71f675623b4e1f9cc3093961cd5beedd9d90ca35a',
			startPrice: 41094n,
			durationInSeconds: 7209n,
			nominalUnits: 500,
			lowLiquidationPriceMultiplier: 0.8,
			highLiquidationPriceMultiplier: 10,
			shortInputInOracleUnits: 500.00014962,
			longInputInOracleUnits: 125.00383860000001,
			shortInputInSatoshis: 1216723n,
			longInputInSatoshis: 304190n,
			minerCostInSatoshis: 630n,
			isSimpleHedge: 1n,
		},
		fundings: [
			{
				fundingTransactionHash: '22427416f8d3514a34bcfac36b62720108b587f15a6702b77f4afecea7e9fbc3',
				fundingOutputIndex: 0n,
				fundingSatoshis: 1522089n,
			},
		],
	},
};

const maturationTestCase: CastContractDataV1ToContractDataV2TestCase = {
	v1: {
		version: 'AnyHedge v0.11',
		address: 'bitcoincash:pqs8ntjc9xnxd24w025fj4u5vsz569lvyqlvtapvwl',
		parameters: {
			maturityTimestamp: 1665455381,
			startTimestamp: 1665448181,
			highLiquidationPrice: 110060,
			lowLiquidationPrice: 7337,
			payoutSats: 2725910,
			nominalUnitsXSatsPerBch: 20000000000,
			oraclePublicKey: '02d3c1de9d4bc77d6c3608cbe44d10138c7488e592dc2b1e10a6cf0e92c2ecb047',
			longLockScript: '76a914ea9c5eb7144061385f3249416eb0348c238f920d88ac',
			hedgeLockScript: '76a91414096600b93c7b50c29fe25582c4906f946e74bf88ac',
			enableMutualRedemption: 0,
			longMutualRedeemPublicKey: '028b713d865d13156754a7085fe6b0c2db507fa977990db986b7737a045ab56ea0',
			hedgeMutualRedeemPublicKey: '03551dd2a6e60143ec31267f910ec34ac64c2ab6c9bbdf09f7d8685f500d8eda50',
		},
		metadata: {
			takerSide: 'long',
			makerSide: 'hedge',
			hedgePayoutAddress: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
			longPayoutAddress: 'bitcoincash:qr4fch4hz3qxzwzlxfy5zm4sxjxz8rujp5z2vmvzum',
			startingOracleMessage: 'f5b8446300eb030007e80300fe2a0000',
			startingOracleSignature: 'a3244b7c19aa4aa3577b55fddd54804a2ff04dfe77a96d08f2d37bbd50b7da2b4c8d3db7056b710936bb03f1fc5899f324b12676bb2af1efee4d0afa75569590',
			durationInSeconds: 7200,
			highLiquidationPriceMultiplier: 10,
			lowLiquidationPriceMultiplier: 0.6666666666666667,
			startPrice: 11006,
			nominalUnits: 200,
			hedgeInputInOracleUnits: 200.00004146,
			longInputInOracleUnits: 100.01361314,
			hedgeInputInSatoshis: 1817191,
			longInputInSatoshis: 908719,
			minerCostInSatoshis: 629,
		},
		fundings: [
			{
				fundingTransactionHash: '1edb469b58d2431d3752eeded0af06990666da47eab02745bfec5d2c2bddec93',
				fundingOutputIndex: 0,
				fundingSatoshis: 2727085,
				settlement: {
					settlementTransactionHash: 'c56ae9bbe314c89004c660d21131cff2063ce3c103c6854340a0bfc64b6a3136',
					settlementType: SettlementTypeV1.MATURATION,
					settlementPrice: 11024,
					settlementMessage: '19d5446378eb03007fe80300102b0000',
					settlementSignature: 'b36e830fa3760b9c472a4f726258c6f577352270c39d852ea177ae82a1d7aa0251e5c80d07d2c9d769a13f2c9faedfe5f6523bf220aacf107448f6af89b4b1a9',
					previousMessage: 'ddd4446377eb03007ee80300102b0000',
					previousSignature: 'c5d4ddc51264df818e86cfabf233b6da52635db800dd55f8ae6c2db8960818e6dcb41906a66dcbe7c7dd37af51cd0881fa0713844e178fc03b4dc16f28bf2217',
					hedgePayoutInSatoshis: 1814223,
					longPayoutInSatoshis: 911687,
				},
			},
		],
		fees: [
			{
				address: 'bitcoincash:qpfrjju7mkr3v4nuzazamtq0g0f5sd3t35l4rk3mjf',
				satoshis: 546,
				name: 'Settlement Service Fee',
				description: 'Validates contract parameters and then monitors the contracts oracle prices and automates settlement.',
			},
		],
	},
	v2: {
		version: 'AnyHedge v0.12 (casted from v0.11)',
		address: 'bitcoincash:pqs8ntjc9xnxd24w025fj4u5vsz569lvyqlvtapvwl',
		fees: [
			{
				name: 'Settlement Service Fee',
				description: 'Validates contract parameters and then monitors the contracts oracle prices and automates settlement.',
				address: 'bitcoincash:qpfrjju7mkr3v4nuzazamtq0g0f5sd3t35l4rk3mjf',
				satoshis: 546n,
			},
		],
		parameters: {
			oraclePublicKey: '02d3c1de9d4bc77d6c3608cbe44d10138c7488e592dc2b1e10a6cf0e92c2ecb047',
			lowLiquidationPrice: 7337n,
			highLiquidationPrice: 110060n,
			startTimestamp: 1665448181n,
			maturityTimestamp: 1665455381n,
			nominalUnitsXSatsPerBch: 20000000000n,
			satsForNominalUnitsAtHighLiquidation: 0n,
			payoutSats: 2725910n,
			shortLockScript: '76a91414096600b93c7b50c29fe25582c4906f946e74bf88ac',
			longLockScript: '76a914ea9c5eb7144061385f3249416eb0348c238f920d88ac',
			enableMutualRedemption: 0n,
			shortMutualRedeemPublicKey: '03551dd2a6e60143ec31267f910ec34ac64c2ab6c9bbdf09f7d8685f500d8eda50',
			longMutualRedeemPublicKey: '028b713d865d13156754a7085fe6b0c2db507fa977990db986b7737a045ab56ea0',
		},
		metadata: {
			takerSide: 'long',
			makerSide: 'short',
			shortPayoutAddress: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
			longPayoutAddress: 'bitcoincash:qr4fch4hz3qxzwzlxfy5zm4sxjxz8rujp5z2vmvzum',
			startingOracleMessage: 'f5b8446300eb030007e80300fe2a0000',
			startingOracleSignature: 'a3244b7c19aa4aa3577b55fddd54804a2ff04dfe77a96d08f2d37bbd50b7da2b4c8d3db7056b710936bb03f1fc5899f324b12676bb2af1efee4d0afa75569590',
			startPrice: 11006n,
			durationInSeconds: 7200n,
			nominalUnits: 200,
			lowLiquidationPriceMultiplier: 0.6666666666666667,
			highLiquidationPriceMultiplier: 10,
			shortInputInOracleUnits: 200.00004146,
			longInputInOracleUnits: 100.01361314,
			shortInputInSatoshis: 1817191n,
			longInputInSatoshis: 908719n,
			minerCostInSatoshis: 629n,
			isSimpleHedge: 1n,
		},
		fundings: [
			{
				fundingTransactionHash: '1edb469b58d2431d3752eeded0af06990666da47eab02745bfec5d2c2bddec93',
				fundingOutputIndex: 0n,
				fundingSatoshis: 2727085n,
				settlement: {
					settlementType: SettlementTypeV2.MATURATION,
					settlementMessage: '19d5446378eb03007fe80300102b0000',
					settlementPrice: 11024n,
					settlementSignature: 'b36e830fa3760b9c472a4f726258c6f577352270c39d852ea177ae82a1d7aa0251e5c80d07d2c9d769a13f2c9faedfe5f6523bf220aacf107448f6af89b4b1a9',
					settlementTransactionHash: 'c56ae9bbe314c89004c660d21131cff2063ce3c103c6854340a0bfc64b6a3136',
					previousMessage: 'ddd4446377eb03007ee80300102b0000',
					previousSignature: 'c5d4ddc51264df818e86cfabf233b6da52635db800dd55f8ae6c2db8960818e6dcb41906a66dcbe7c7dd37af51cd0881fa0713844e178fc03b4dc16f28bf2217',
					shortPayoutInSatoshis: 1814223n,
					longPayoutInSatoshis: 911687n,
				},
			},
		],
	},
};

const mutualRedemptionTestCase: CastContractDataV1ToContractDataV2TestCase = {
	v1: {
		version: 'AnyHedge v0.11',
		address: 'bitcoincash:ppw6x9fzl7u58mj6ytxm7w0840c2gfaq4g45ez8hvc',
		parameters: {
			maturityTimestamp: 1708946849,
			startTimestamp: 1708917989,
			highLiquidationPrice: 264150,
			lowLiquidationPrice: 21132,
			payoutSats: 946432,
			nominalUnitsXSatsPerBch: 20000000000,
			oraclePublicKey: '02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818',
			longLockScript: '76a91414096600b93c7b50c29fe25582c4906f946e74bf88ac',
			hedgeLockScript: '76a914980d8981c6b8f2cb5f48bd952dd21d0d3882735988ac',
			enableMutualRedemption: 1,
			longMutualRedeemPublicKey: '03551dd2a6e60143ec31267f910ec34ac64c2ab6c9bbdf09f7d8685f500d8eda50',
			hedgeMutualRedeemPublicKey: '028b713d865d13156754a7085fe6b0c2db507fa977990db986b7737a045ab56ea0',
		},
		metadata: {
			takerSide: 'hedge',
			makerSide: 'long',
			hedgePayoutAddress: 'bitcoincash:qzvqmzvpc6u09j6lfz7e2twjr5xn3qnntyjgc5s5z7',
			longPayoutAddress: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
			startingOracleMessage: 'e504dc6516980700019807002f670000',
			startingOracleSignature: 'be576ba6fc5dcb1fb7228063161ed613f44a815d7345415ed30df6f247b92d0357ca6ca18c5abfc974b4ddc63ecb411c0fa84b049fe367195febe80c4a26c654',
			durationInSeconds: 28860,
			highLiquidationPriceMultiplier: 10,
			lowLiquidationPriceMultiplier: 0.8,
			startPrice: 26415,
			nominalUnits: 200,
			hedgeInputInOracleUnits: 200.0001159,
			longInputInOracleUnits: 49.999896899999996,
			hedgeInputInSatoshis: 757146,
			longInputInSatoshis: 189286,
			minerCostInSatoshis: 629,
		},
		fundings: [
			{
				fundingTransactionHash: 'c0800dbb46827ca19a4e99a2f12407d756613bf29b73161068bbd9f141a64f04',
				fundingOutputIndex: 0,
				fundingSatoshis: 947607,
				settlement: {
					settlementTransactionHash: '85cde79ce53b90ba73b5b309cba1caddae7f05ba750629b00e9ff2cefbc2f8c8',
					settlementType: SettlementTypeV1.MUTUAL,
					settlementPrice: 26419,
					settlementMessage: '2105dc65179807000298070033670000',
					settlementSignature: 'c5e736cb384aa77b79db7721c3bd4a74f7c5ad5d691e525b4f33378389c722036483246d9069bf4ffb77f13b7e4f2bfe0991fe74cc841c8c94268556100f0c9e',
					previousMessage: '',
					previousSignature: '',
					hedgePayoutInSatoshis: 719646,
					longPayoutInSatoshis: 226786,
				},
			},
		],
		fees: [
			{
				address: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
				satoshis: 3979,
				name: 'Liquidity premium',
				description: 'Provides counterparty liquidity at a premium.',
			},
			{
				address: 'bitcoincash:qzwzu04g7fsfka98xxr6etj22g7wc5wcdsk4paz7vp',
				satoshis: 546,
				name: 'Settlement Service Fee',
				description: 'Validates contract parameters and then monitors the contracts oracle prices and automates settlement.',
			},
		],
	},
	v2: {
		version: 'AnyHedge v0.12 (casted from v0.11)',
		address: 'bitcoincash:ppw6x9fzl7u58mj6ytxm7w0840c2gfaq4g45ez8hvc',
		fees: [
			{
				name: 'Liquidity premium',
				description: 'Provides counterparty liquidity at a premium.',
				address: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
				satoshis: 3979n,
			},
			{
				name: 'Settlement Service Fee',
				description: 'Validates contract parameters and then monitors the contracts oracle prices and automates settlement.',
				address: 'bitcoincash:qzwzu04g7fsfka98xxr6etj22g7wc5wcdsk4paz7vp',
				satoshis: 546n,
			},
		],
		parameters: {
			oraclePublicKey: '02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818',
			lowLiquidationPrice: 21132n,
			highLiquidationPrice: 264150n,
			startTimestamp: 1708917989n,
			maturityTimestamp: 1708946849n,
			nominalUnitsXSatsPerBch: 20000000000n,
			satsForNominalUnitsAtHighLiquidation: 0n,
			payoutSats: 946432n,
			shortLockScript: '76a914980d8981c6b8f2cb5f48bd952dd21d0d3882735988ac',
			longLockScript: '76a91414096600b93c7b50c29fe25582c4906f946e74bf88ac',
			enableMutualRedemption: 1n,
			shortMutualRedeemPublicKey: '028b713d865d13156754a7085fe6b0c2db507fa977990db986b7737a045ab56ea0',
			longMutualRedeemPublicKey: '03551dd2a6e60143ec31267f910ec34ac64c2ab6c9bbdf09f7d8685f500d8eda50',
		},
		metadata: {
			takerSide: 'short',
			makerSide: 'long',
			shortPayoutAddress: 'bitcoincash:qzvqmzvpc6u09j6lfz7e2twjr5xn3qnntyjgc5s5z7',
			longPayoutAddress: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
			startingOracleMessage: 'e504dc6516980700019807002f670000',
			startingOracleSignature: 'be576ba6fc5dcb1fb7228063161ed613f44a815d7345415ed30df6f247b92d0357ca6ca18c5abfc974b4ddc63ecb411c0fa84b049fe367195febe80c4a26c654',
			startPrice: 26415n,
			durationInSeconds: 28860n,
			nominalUnits: 200,
			lowLiquidationPriceMultiplier: 0.8,
			highLiquidationPriceMultiplier: 10,
			shortInputInOracleUnits: 200.0001159,
			longInputInOracleUnits: 49.999896899999996,
			shortInputInSatoshis: 757146n,
			longInputInSatoshis: 189286n,
			minerCostInSatoshis: 629n,
			isSimpleHedge: 1n,
		},
		fundings: [
			{
				fundingTransactionHash: 'c0800dbb46827ca19a4e99a2f12407d756613bf29b73161068bbd9f141a64f04',
				fundingOutputIndex: 0n,
				fundingSatoshis: 947607n,
				settlement: {
					settlementType: SettlementTypeV2.MUTUAL,
					settlementMessage: '2105dc65179807000298070033670000',
					settlementPrice: 26419n,
					settlementSignature: 'c5e736cb384aa77b79db7721c3bd4a74f7c5ad5d691e525b4f33378389c722036483246d9069bf4ffb77f13b7e4f2bfe0991fe74cc841c8c94268556100f0c9e',
					settlementTransactionHash: '85cde79ce53b90ba73b5b309cba1caddae7f05ba750629b00e9ff2cefbc2f8c8',
					previousMessage: '',
					previousSignature: '',
					shortPayoutInSatoshis: 719646n,
					longPayoutInSatoshis: 226786n,
				},
			},
		],
	},
};

const liquidationTestCase: CastContractDataV1ToContractDataV2TestCase = {
	v1: {
		version: 'AnyHedge v0.11',
		address: 'bitcoincash:ppd0zj09ql9jhszw8ec3vysfgv3lkeya2s9xrndwkc',
		parameters: {
			maturityTimestamp: 1709791843,
			startTimestamp: 1709611843,
			highLiquidationPrice: 456600,
			lowLiquidationPrice: 39784,
			payoutSats: 170168913,
			nominalUnitsXSatsPerBch: 6770000000002,
			oraclePublicKey: '02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818',
			longLockScript: '76a9143fe055ae1ea27a26fa9eb52beeea22b50b68628a88ac',
			hedgeLockScript: '76a91414096600b93c7b50c29fe25582c4906f946e74bf88ac',
			enableMutualRedemption: 1,
			longMutualRedeemPublicKey: '02cfa9813088494d006643d63dddf7163b51516bc58e3c386c288c03967999da9c',
			hedgeMutualRedeemPublicKey: '03551dd2a6e60143ec31267f910ec34ac64c2ab6c9bbdf09f7d8685f500d8eda50',
		},
		metadata: {
			takerSide: 'long',
			makerSide: 'hedge',
			hedgePayoutAddress: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
			longPayoutAddress: 'bitcoincash:qql7q4dwr6385fh6n66jhmh2y26sk6rz3gfz4njcqv',
			startingOracleMessage: '439be6653ec5070028c507005cb20000',
			startingOracleSignature: 'a2f561b0b5fc17b2369cec18b8da10e611fc7461536c466cc92c2889f2e5c404c5c1c8bc492bf638108afd7a83960dd7a3e7e2ba8b7fccf5c5964e0b2bd4cb58',
			durationInSeconds: 180000,
			highLiquidationPriceMultiplier: 10,
			lowLiquidationPriceMultiplier: 0.8712998712999,
			startPrice: 45660,
			nominalUnits: 67700.00000001736,
			hedgeInputInOracleUnits: 67699.999812,
			longInputInOracleUnits: 9999.1258638,
			hedgeInputInSatoshis: 148269820,
			longInputInSatoshis: 21899093,
			minerCostInSatoshis: 632,
		},
		fundings: [
			{
				fundingTransactionHash: '782303ced4e8cb1d27154a267182baf9cb4017a9230ad387b1203ccd0ee35575',
				fundingOutputIndex: 0,
				fundingSatoshis: 170170091,
				settlement: {
					settlementTransactionHash: 'e2b70369c00ed2f1aa235293604b2b395f362be30ebff01501dbef2313873e42',
					settlementType: SettlementTypeV1.LIQUIDATION,
					settlementPrice: 39606,
					settlementMessage: '9b78e765eec80700d8c80700b69a0000',
					settlementSignature: 'ee222bab4d65b51a34f8e2f86324e7ac93a613aae4ce8432367b231cfed482715e18b6cd939669da73e8d5675b801fafdf6463c51f7c289a59bdd14ee4359ada',
					previousMessage: '5f78e765edc80700d7c80700199c0000',
					previousSignature: 'a923804c61e7c4fddb97ca997c817a728ac3500692540f2689604983590489e38a1c81be4172a93cb3ac6ab8cc5fa33cf49529cd4572f351e9ee645c78845d79',
					hedgePayoutInSatoshis: 170168912,
					longPayoutInSatoshis: 546,
				},
			},
		],
		fees: [
			{
				name: 'Liquidity premium',
				description: 'Provides counterparty liquidity at a premium.',
				address: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
				satoshis: 1107882,
			},
			{
				name: 'Settlement Service Fee',
				description: 'Validates contract parameters and then monitors the contracts oracle prices and automates settlement.',
				address: 'bitcoincash:qzxv79k3m3y40yvxed2c52dcrhjthgufasdr64sfxs',
				satoshis: 164156,
			},
		],
	},
	v2: {
		version: 'AnyHedge v0.12 (casted from v0.11)',
		address: 'bitcoincash:ppd0zj09ql9jhszw8ec3vysfgv3lkeya2s9xrndwkc',
		fees: [
			{
				name: 'Liquidity premium',
				description: 'Provides counterparty liquidity at a premium.',
				address: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
				satoshis: 1107882n,
			},
			{
				name: 'Settlement Service Fee',
				description: 'Validates contract parameters and then monitors the contracts oracle prices and automates settlement.',
				address: 'bitcoincash:qzxv79k3m3y40yvxed2c52dcrhjthgufasdr64sfxs',
				satoshis: 164156n,
			},
		],
		parameters: {
			oraclePublicKey: '02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818',
			lowLiquidationPrice: 39784n,
			highLiquidationPrice: 456600n,
			startTimestamp: 1709611843n,
			maturityTimestamp: 1709791843n,
			nominalUnitsXSatsPerBch: 6770000000002n,
			satsForNominalUnitsAtHighLiquidation: 0n,
			payoutSats: 170168913n,
			shortLockScript: '76a91414096600b93c7b50c29fe25582c4906f946e74bf88ac',
			longLockScript: '76a9143fe055ae1ea27a26fa9eb52beeea22b50b68628a88ac',
			enableMutualRedemption: 1n,
			shortMutualRedeemPublicKey: '03551dd2a6e60143ec31267f910ec34ac64c2ab6c9bbdf09f7d8685f500d8eda50',
			longMutualRedeemPublicKey: '02cfa9813088494d006643d63dddf7163b51516bc58e3c386c288c03967999da9c',
		},
		metadata: {
			takerSide: 'long',
			makerSide: 'short',
			shortPayoutAddress: 'bitcoincash:qq2qjesqhy78k5xznl39tqkyjphegmn5hum4sckvhp',
			longPayoutAddress: 'bitcoincash:qql7q4dwr6385fh6n66jhmh2y26sk6rz3gfz4njcqv',
			startingOracleMessage: '439be6653ec5070028c507005cb20000',
			startingOracleSignature: 'a2f561b0b5fc17b2369cec18b8da10e611fc7461536c466cc92c2889f2e5c404c5c1c8bc492bf638108afd7a83960dd7a3e7e2ba8b7fccf5c5964e0b2bd4cb58',
			startPrice: 45660n,
			durationInSeconds: 180000n,
			nominalUnits: 67700.00000001736,
			lowLiquidationPriceMultiplier: 0.8712998712999,
			highLiquidationPriceMultiplier: 10,
			shortInputInOracleUnits: 67699.999812,
			longInputInOracleUnits: 9999.1258638,
			shortInputInSatoshis: 148269820n,
			longInputInSatoshis: 21899093n,
			minerCostInSatoshis: 632n,
			isSimpleHedge: 1n,
		},
		fundings: [
			{
				fundingTransactionHash: '782303ced4e8cb1d27154a267182baf9cb4017a9230ad387b1203ccd0ee35575',
				fundingOutputIndex: 0n,
				fundingSatoshis: 170170091n,
				settlement: {
					settlementType: SettlementTypeV2.LIQUIDATION,
					settlementMessage: '9b78e765eec80700d8c80700b69a0000',
					settlementPrice: 39606n,
					settlementSignature: 'ee222bab4d65b51a34f8e2f86324e7ac93a613aae4ce8432367b231cfed482715e18b6cd939669da73e8d5675b801fafdf6463c51f7c289a59bdd14ee4359ada',
					settlementTransactionHash: 'e2b70369c00ed2f1aa235293604b2b395f362be30ebff01501dbef2313873e42',
					previousMessage: '5f78e765edc80700d7c80700199c0000',
					previousSignature: 'a923804c61e7c4fddb97ca997c817a728ac3500692540f2689604983590489e38a1c81be4172a93cb3ac6ab8cc5fa33cf49529cd4572f351e9ee645c78845d79',
					shortPayoutInSatoshis: 170168912n,
					longPayoutInSatoshis: 546n,
				},
			},
		],
	},
};

describe('castContractDataV1ToContractDataV2()', () =>
{
	test('Converts a ContractDataV1 without a settlement to ContractDataV2', async () =>
	{
		// Get the result of the function and confirm match with known result
		const contractDataV2 = castContractDataV1toContractDataV2(unsettledTestCase.v1);
		expect(contractDataV2).toEqual(unsettledTestCase.v2);
	});

	test('Converts a ContractDataV1 with a Maturation Settlement to ContractDataV2', async () =>
	{
		// Get the result of the function and confirm match with known result
		const contractDataV2 = castContractDataV1toContractDataV2(maturationTestCase.v1);
		expect(contractDataV2).toEqual(maturationTestCase.v2);
	});

	test('Converts a ContractDataV1 with a Mutual Redemption Settlement to ContractDataV2', async () =>
	{
		// Get the result of the function and confirm match with known result
		const contractDataV2 = castContractDataV1toContractDataV2(mutualRedemptionTestCase.v1);
		expect(contractDataV2).toEqual(mutualRedemptionTestCase.v2);
	});

	test('Converts a ContractDataV1 with a Liquidation Settlement to ContractDataV2', async () =>
	{
		// Get the result of the function and confirm match with known result
		const contractDataV2 = castContractDataV1toContractDataV2(liquidationTestCase.v1);
		expect(contractDataV2).toEqual(liquidationTestCase.v2);
	});
});
