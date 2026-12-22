//! What the server does by itself while it answers requests. Every job is a
//! loop of its own, so a slow one does not hold up the others, and no job ever
//! runs twice at the same time.

use crate::app::App;
use crate::backup;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Interval, MissedTickBehavior};

const FUNDING_POLL: Duration = Duration::from_secs(15);
const LIMITER_CLEANUP: Duration = Duration::from_secs(60);

/// Becomes `true` when the server stops.
pub type Stop = watch::Receiver<bool>;

/// Rounds of one job. A round that takes longer than the period delays the next.
struct Rounds {
    timer: Interval,
    stop: Stop,
}

impl Rounds {
    /// Waits for the next round; `false` when the server stops.
    async fn next(&mut self) -> bool {
        tokio::select! {
            _ = self.stop.wait_for(|stop| *stop) => false,
            _ = self.timer.tick() => true,
        }
    }
}

/// Starts every job. They end after `stop` turns true, each at the end of its round.
pub fn start(app: &Arc<App>, stop: &Stop) -> JoinSet<()> {
    let mut jobs = JoinSet::new();
    let every = |period: Duration| {
        let mut timer = tokio::time::interval(period);
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let stop = stop.clone();
        (app.clone(), Rounds { timer, stop })
    };

    let (priced, new_prices) = watch::channel(());
    let (this, mut rounds) = every(app.config.oracle_poll);
    jobs.spawn(async move {
        while rounds.next().await {
            tokio::join!(this.guard.refresh(), this.prices.refresh_all());
            this.publish(json!({
                "type": "prices",
                "ticks": this.prices.ticks(),
                "oracleStatus": this.prices.status(),
            }));
            priced.send_replace(());
        }
    });

    let (this, mut rounds) = every(app.config.settlement_poll);
    jobs.spawn(async move {
        while rounds.next().await {
            this.check_contracts().await;
        }
    });

    if app.chain.is_some() {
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
