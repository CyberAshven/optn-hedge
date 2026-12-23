//! The OPTN Hedge server. It matches offers and orders, follows contracts on
//! chain and pays them out. It holds no keys and no money.

mod api;
mod app;
mod auction;
mod background;
mod backup;
mod chain;
mod close;
mod config;
mod funding;
mod guard;
mod http;
mod limits;
mod market;
mod offers;
mod options;
mod orderbook;
mod preflight;
mod prices;
mod proofs;
mod public_json;
mod records;
mod settle;
mod simulation;
mod store;
#[cfg(test)]
mod testing;
mod watcher;

use app::App;
use config::Config;
use optn_core::{bail, Error, Result};
use std::future::IntoFuture;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use store::Store;
use tokio::net::TcpListener;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;
use tokio::time::timeout;

const USAGE: &str = "\
Usage: optn-server                                run the server
       optn-server preflight                      check the settings and every outside service
       optn-server settle <contract.json> [...]   pay a contract out without the server

Settings are environment variables; README.md lists them.";

/// Docker kills the process 10 seconds after it asks it to stop.
const STOP_WITHIN: Duration = Duration::from_secs(8);

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match arguments.split_first() {
        None => serve().await,
        Some((command, rest)) if command == "settle" => settle::run(rest).await,
        Some((command, [])) if command == "preflight" => preflight::run().await,
        Some(_) => Err(Error::new(USAGE)),
    };
    result.unwrap_or_else(|error| {
        eprintln!("{error}");
        ExitCode::from(2)
    })
}

/// Runs until the process is asked to stop. A part that ends before that is a
/// fault: the process ends too, and is started again by whatever runs it.
async fn serve() -> Result<ExitCode> {
    let config = Config::from_env()?;
    let address = format!("{}:{}", config.host, config.port);
    let store = Store::open(&config.data_dir)?;
    let app = Arc::new(App::new(config, store)?);
    let cannot = |what: &str, error: std::io::Error| Error::new(format!("{what}: {error}"));
    let listener = TcpListener::bind(&address)
        .await
        .map_err(|error| cannot(&format!("Cannot listen on {address}"), error))?;
    let mut terminate =
        signal(SignalKind::terminate()).map_err(|error| cannot("No signals", error))?;
    if app.chain.is_none() {
        eprintln!("Chain access is off: no auction, no on-chain offers, no funding checks.");
    }

    let (stop, stopping) = watch::channel(false);
    let mut jobs = background::start(&app, &stopping);
    let mut asked_to_stop = stopping;
    let service = api::router(app.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let server = axum::serve(listener, service).with_graceful_shutdown(async move {
        // Fails only when the sender is gone, and then the server stops as well.
        let _ = asked_to_stop.wait_for(|stop| *stop).await;
    });
    let mut server = tokio::spawn(server.into_future());
    println!("OPTN Hedge server listening on http://{address}");

    let ended = tokio::select! {
        _ = terminate.recv() => None,
        _ = tokio::signal::ctrl_c() => None,
        job = jobs.join_next() => Some(format!("A background job ended: {job:?}")),
        served = &mut server => Some(format!("The API ended: {served:?}")),
    };
    println!("Shutting down.");
    stop.send_replace(true);
    let finish = async {
        if !server.is_finished() {
            let _ = server.await;
        }
        while jobs.join_next().await.is_some() {}
    };
    if timeout(STOP_WITHIN, finish).await.is_err() {
        eprintln!("Some work did not end in time and was cut off.");
    }
    app.store.close();
    match ended {
        None => Ok(ExitCode::SUCCESS),
        Some(fault) => bail!("{fault}"),
    }
}
