//! Which handshake a channel to a server uses: post-quantum, and classic only with a server
//! whose Borg is from before post-quantum handshakes.

use anyhow::{Context, Result};
use borg_link::{Channel, Downgraded, Exchange, Identity, PublicKey, Relay, initiate, relay};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

/// How long this process goes straight to a classic handshake with a server that took one
/// without saying it takes post-quantum, before it tries post-quantum again.
const CLASSIC_RECHECK: Duration = Duration::from_secs(10 * 60);

fn classic_servers() -> &'static Mutex<HashMap<PublicKey, Instant>> {
    static CLASSIC: OnceLock<Mutex<HashMap<PublicKey, Instant>>> = OnceLock::new();
    CLASSIC.get_or_init(Default::default)
}

fn classic_lately(server: &PublicKey, now: Instant) -> bool {
    let servers = classic_servers().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    servers.get(server).is_some_and(|since| now.saturating_duration_since(*since) < CLASSIC_RECHECK)
}

fn remember(server: &PublicKey, exchange: Exchange, now: Instant) {
    let mut servers = classic_servers().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match exchange {
        Exchange::Classic => servers.insert(*server, now),
        Exchange::PostQuantum => servers.remove(server),
    };
}

/// A channel to `server` over the relay, with the handshake [`settle`] picks.
pub(super) async fn open(
    relay: &Relay,
    server: &PublicKey,
    identity: &Identity,
    hello: &[u8],
    name: &str,
) -> Result<Channel> {
    let attempt = |exchange| async move {
        let socket = relay::dial(relay, server).await.with_context(|| format!("borg on {name} is not reachable"))?;
        Ok(initiate(socket, identity, server, hello, exchange).await)
    };
    let channel = settle(classic_lately(server, Instant::now()), name, attempt).await?;
    remember(server, channel.exchange(), Instant::now());
    Ok(channel)
}

/// Tries a post-quantum handshake, then a classic one. A classic one that reaches a server
/// taking post-quantum ones means the post-quantum one was stopped on the way, so it fails,
/// unless no post-quantum one was tried because the server took a classic one lately. Each
/// attempt fails outright when the server cannot be reached and gives the handshake's result
/// otherwise.
async fn settle<T, F, Fut>(classic_lately: bool, name: &str, mut attempt: F) -> Result<T>
where
    F: FnMut(Exchange) -> Fut,
    Fut: Future<Output = Result<Result<T>>>,
{
    let mut failed = None;
    if !classic_lately {
        match attempt(Exchange::PostQuantum).await? {
            Ok(opened) => return Ok(opened),
            Err(error) => failed = Some(error),
        }
    }
    match attempt(Exchange::Classic).await? {
        Err(error) if error.downcast_ref::<Downgraded>().is_some() => match failed {
            None => attempt(Exchange::PostQuantum).await?,
            Some(failed) => Err(failed.context(borg_i18n::tr!(cloud_post_quantum_failed, server = name))),
        },
        classic => classic,
    }
}

#[cfg(test)]
mod tests;
