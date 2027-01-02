// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What the server does by itself while it answers requests. Every job is a
//! loop of its own, so a slow one does not hold up the others, and no job ever
//! runs twice at the same time.

use crate::app::App;
use crate::backup;
use crate::copies;
use crate::electrum::LOOK_EVERY;
use crate::fee_box::SHARE_EVERY;
use serde_json::json;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Interval, MissedTickBehavior};

const FUNDING_POLL: Duration = Duration::from_secs(15);
pub const LIMITER_CLEANUP: Duration = Duration::from_secs(60);

/// Becomes `true` when the server stops.
pub type Stop = watch::Receiver<bool>;

/// Rounds of one job. A round that takes longer than the period delays the next.
pub struct Rounds {
    timer: Interval,
    stop: Stop,
}

impl Rounds {
    /// The first round is due at once.
    pub fn every(period: Duration, stop: &Stop) -> Rounds {
        let mut timer = tokio::time::interval(period);
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let stop = stop.clone();
        Rounds { timer, stop }
    }

    /// Waits for the next round; `false` when the server stops.
    pub async fn next(&mut self) -> bool {
        tokio::select! {
            _ = self.stop.wait_for(|stop| *stop) => false,
            _ = self.timer.tick() => true,
        }
    }
}

/// For work that waits for others who may not answer: the end of the server need not wait for it.
async fn unless_stopped(stop: &Stop, work: impl Future<Output = ()>) {
    let mut stop = stop.clone();
    tokio::select! {
        _ = stop.wait_for(|stop| *stop) => {}
        () = work => {}
    }
}

/// Starts every job. They end after `stop` turns true, each at the end of its round.
pub fn start(app: &Arc<App>, stop: &Stop) -> JoinSet<()> {
    let mut jobs = JoinSet::new();
    let every = |period| (app.clone(), Rounds::every(period, stop));

    let (priced, new_prices) = watch::channel(());
    let (this, mut rounds) = every(app.config.oracle_poll);
    jobs.spawn(async move {
        while rounds.next().await {
            this.prices.refresh_all().await;
            this.publish(json!({
                "type": "prices",
                "ticks": this.prices.ticks(),
                "oracleStatus": this.prices.status(),
            }));
            priced.send_replace(());
        }
    });

    let (this, mut rounds) = every(app.config.oracle_poll);
    let stopping = stop.clone();
    jobs.spawn(async move {
        while rounds.next().await {
            unless_stopped(&stopping, this.refresh_reference()).await;
        }
    });

    let (this, mut rounds) = every(app.config.settlement_poll);
    jobs.spawn(async move {
        while rounds.next().await {
            this.check_contracts().await;
        }
    });

    if app.chain.is_some() {
        let (this, mut rounds) = every(LOOK_EVERY);
        let stopping = stop.clone();
        jobs.spawn(async move {
            while rounds.next().await {
                let look = this.chain.as_ref().expect("checked above").look();
                unless_stopped(&stopping, look).await;
            }
        });

        let (this, stopping) = (app.clone(), stop.clone());
        jobs.spawn(async move {
            if let Some(nodes) = &this.chain.as_ref().expect("checked above").nodes {
                unless_stopped(&stopping, nodes.keep_looking()).await;
            }
        });

        let (this, mut prices) = (app.clone(), new_prices.clone());
        jobs.spawn(async move {
            // Ends with the job above, which holds the other end.
            while prices.changed().await.is_ok() {
                this.run_due_batches().await;
            }
        });
        let (this, mut prices) = (app.clone(), new_prices);
        jobs.spawn(async move {
            while prices.changed().await.is_ok() {
                this.match_offers().await;
            }
        });

        let (this, mut rounds) = every(FUNDING_POLL);
        jobs.spawn(async move {
            while rounds.next().await {
                this.expire_funding().await;
            }
        });

        let (this, mut rounds) = every(app.config.offer_poll);
        jobs.spawn(async move {
            while rounds.next().await {
                this.refresh_offers().await;
                if let Err(error) = this.refund_expired_offers().await {
                    eprintln!("Expired offers not refunded: {error}");
                }
            }
        });

        let (this, mut rounds) = every(app.config.offer_poll);
        jobs.spawn(async move {
            while rounds.next().await {
                this.refresh_options().await;
                if let Err(error) = this.reclaim_ended_options().await {
                    eprintln!("Ended options not sent home: {error}");
                }
                if let Err(error) = this.rest_failed_auctions().await {
                    eprintln!("Failed auctions not brought back to rest: {error}");
                }
                if let Err(error) = this.forget_unsold_options() {
                    eprintln!("Old offers not forgotten: {error}");
                }
            }
        });

        let (this, mut rounds) = every(app.config.offer_poll);
        jobs.spawn(async move {
            while rounds.next().await {
                this.refresh_spot().await;
                if let Err(error) = this.send_spot_home().await {
                    eprintln!("Spot orders not sent home: {error}");
                }
                if let Err(error) = this.forget_unfilled_spot() {
                    eprintln!("Old spot orders not forgotten: {error}");
                }
            }
        });

        let (this, mut rounds) = every(SHARE_EVERY);
        let stopping = stop.clone();
        jobs.spawn(async move {
            while rounds.next().await {
                let share = async {
                    if let Err(error) = this.share_fees().await {
                        eprintln!("Fees of options not handed out: {error}");
                    }
                };
                unless_stopped(&stopping, share).await;
            }
        });

        if app.has_delphi_experiment() {
            let (this, mut rounds) = every(app.config.offer_poll);
            let stopping = stop.clone();
            jobs.spawn(async move {
                while rounds.next().await {
                    unless_stopped(&stopping, this.check_delphi_contracts()).await;
                }
            });
        }
    }

    if app.copies.is_some() {
        let (this, mut rounds) = every(copies::ROUND);
        let stopping = stop.clone();
        jobs.spawn(async move {
            while rounds.next().await {
                unless_stopped(&stopping, this.keep_copies()).await;
            }
        });
    }

    if app.config.backup_dir.is_some() {
        let (this, mut rounds) = every(app.config.backup_interval);
        jobs.spawn(async move {
            while rounds.next().await {
                let app = this.clone();
                let copy = tokio::task::spawn_blocking(move || back_up(&app));
                copy.await.expect("the backup does not panic");
            }
        });
    }

    let (this, mut rounds) = every(LIMITER_CLEANUP);
    jobs.spawn(async move {
        while rounds.next().await {
            this.limiter.forget_idle(this.now_ms());
        }
    });
    jobs
}

fn back_up(app: &App) {
    let Some(dir) = &app.config.backup_dir else {
        return;
    };
    match backup::run(&app.store, dir, app.config.backups_kept, app.now_ms()) {
        Ok(copy) => println!("Database backup written: {}", copy.display()),
        Err(error) => eprintln!("Database backup failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copies::tests::{relays, world_with_copies};
    use crate::nodes::tests::{world_with, Manners};
    use crate::nostr::tests::Manners::Honest;
    use crate::records::OptionStatus;
    use crate::testing::{until, TempDir, World, SERIES, WEEK};
    use optn_core::offer_series::OnchainOfferStatus;
    use optn_core::option::OptionKind;
    use optn_core::types::{ContractStatus, Side};
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(20);

    #[tokio::test]
    async fn the_price_of_chainlink_is_read_again_and_again() {
        let settings = [
            ("CHAINLINK_BSC_RPC_URLS", "https://node"),
            ("ORACLE_POLL_MS", "5"),
        ];
        let world = World::new(&settings);
        let (stop, stopping) = watch::channel(false);
        let mut jobs = start(&world.app, &stopping);
        for price in [400, 410] {
            world.chainlink_says(price);
            let is_read = || {
                let reference = world.app.guard.reference(world.now());
                reference.is_some_and(|reference| reference.price == price as f64)
            };
            let reading = async {
                while !is_read() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            timeout(PATIENCE, reading).await.expect("the price is read");
        }
        stop.send_replace(true);
        while jobs.join_next().await.is_some() {}
    }

    #[tokio::test]
    async fn nodes_are_looked_at_before_they_are_needed() {
        let (world, _) = world_with(&[Manners::Honest; 2], &[]).await;
        let (stop, stopping) = watch::channel(false);
        let mut jobs = start(&world.app, &stopping);
        let nodes = world.app.chain().unwrap().nodes.as_ref().unwrap();
        until(|| nodes.seen().is_well()).await;
        stop.send_replace(true);
        while jobs.join_next().await.is_some() {}
    }

    #[tokio::test]
    async fn the_terms_of_contracts_are_copied() {
        let relays = relays([Honest; 3]).await;
        let world = world_with_copies(&relays);
        world.funded_contract(WEEK).await;
        let (stop, stopping) = watch::channel(false);
        let mut jobs = start(&world.app, &stopping);
        until(|| world.app.copies.as_ref().unwrap().seen().safe == 1).await;
        stop.send_replace(true);
        while jobs.join_next().await.is_some() {}
    }

    /// With nobody asking for anything, the server clears the auction, matches
    /// offers, settles, sends expired offers and options home, forgets them after
    /// a while and writes backups.
    #[tokio::test]
    async fn the_server_works_by_itself_until_it_is_stopped() {
        let dir = TempDir::new();
        let store = crate::store::Store::open(&dir.path().join("data")).unwrap();
        let backups = dir.path().join("backups");
        let world = World::with_store(
            store,
            &[
                ("ORACLE_POLL_MS", "20"),
                ("SETTLEMENT_POLL_MS", "20"),
                ("ONCHAIN_OFFER_POLL_MS", "20"),
                ("BACKUP_DIR", backups.to_str().unwrap()),
            ],
        );
        let app = &world.app;
        let contract = world.funded_contract(WEEK).await;
        for side in [Side::Short, Side::Long] {
            world.place(side, 10, 20).await;
        }
        let post = async |side, lots, limit, seconds| {
            let trader = world.trader(side);
            let mut request = world.offer_request(trader, side, lots, limit);
            request.price_range_bps = Some(5_000);
            request.valid_for_seconds = Some(seconds);
            world.post_offer(trader, request).await
        };
        let crossing = [
            post(Side::Short, 9, 20, 7_200).await,
            post(Side::Long, 9, 20, 7_200).await,
        ];
        let expiring = post(Side::Short, 5, -50, 600).await;
        let option = world.offer_options(OptionKind::Call, 1).await.remove(0);

        let (stop, stopping) = watch::channel(false);
        let mut jobs = start(app, &stopping);
        let mut events = app.events.subscribe();
        let wait_for = async |done: &dyn Fn() -> bool| {
            let done = timeout(PATIENCE, async {
                while !done() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            });
            done.await.expect("a job did not do its work");
        };
        // Below the lower bound of the contract that is funded.
        world.next_price(29_000);
        let status = |id: &str| app.offer(id).unwrap().status;
        wait_for(&|| {
            !app.store
                .latest_batches(1, |batch| batch.series_id == SERIES)
                .is_empty()
        })
        .await;
        wait_for(&|| {
            crossing
                .iter()
                .all(|o| status(&o.id) == OnchainOfferStatus::Filled)
        })
        .await;
        let address = &contract.contract_address;
        wait_for(&|| world.contract(address).status == ContractStatus::Settled).await;
        let end = expiring.terms.refund_time + 1;
        world.chain.ledger().tip.median_time_past = end;
        world.set_clock(end * 1_000);
        wait_for(&|| status(&expiring.id) == OnchainOfferStatus::Refunded).await;
        let end = option.terms.offer_end + 1;
        world.chain.ledger().tip.median_time_past = end;
        world.set_clock(end * 1_000);
        let refunded = || app.store.option(&option.id).unwrap().option.status;
        wait_for(&|| refunded() == OptionStatus::Refunded).await;
        let closed_by = app
            .store
            .option(&option.id)
            .unwrap()
            .option
            .closed_txid
            .clone();
        world.chain.confirm(&closed_by.unwrap());
        world.set_clock((end + WEEK) * 1_000);
        wait_for(&|| app.store.option(&option.id).is_none()).await;
        wait_for(&|| std::fs::read_dir(&backups).is_ok_and(|mut files| files.next().is_some()))
            .await;
        let mut kinds = Vec::new();
        while let Ok(event) = events.try_recv() {
            let event: serde_json::Value = serde_json::from_str(&event).unwrap();
            kinds.push(event["type"].as_str().unwrap().to_string());
        }
        assert!(kinds.contains(&"prices".to_string()), "{kinds:?}");
        assert!(world.chain.ledger().looks > 0);

        stop.send_replace(true);
        let ended = timeout(PATIENCE, async {
            while let Some(job) = jobs.join_next().await {
                job.unwrap();
            }
        });
        ended.await.expect("every job ends");
    }
}
