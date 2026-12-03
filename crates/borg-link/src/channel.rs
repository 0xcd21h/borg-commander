//! The encrypted channel: a Noise IK handshake over a socket the relay joined, then messages
//! of any size up to a limit, split into Noise messages and joined again. A post-quantum
//! handshake adds a fresh ML-KEM-768 key exchange whose secret enters Noise as its PSK, so the
//! channel's keys hold while either X25519 or ML-KEM does.

mod exchange;

use anyhow::{Context, Result, bail, ensure};
use futures::{SinkExt, StreamExt};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};
use zeroize::Zeroize;

use crate::key::{Identity, KEY_LEN, PublicKey};
use exchange::Offer;

pub(crate) const NOISE: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
const POST_QUANTUM_NOISE: &str = "Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s";
/// Binds every handshake to this protocol, so a message from another one cannot pass for it.
const PROLOGUE: &[u8] = b"borg-link 1";
const POST_QUANTUM_PROLOGUE: &[u8] = b"borg-link 2";
const PSK_PLACE: usize = 2;
/// What a server that takes post-quantum handshakes answers to a classic one, so a client that
/// was pushed back to classic notices.
const TAKES_POST_QUANTUM: &[u8] = b"post-quantum";

/// How the two ends of a channel agreed on its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exchange {
    /// X25519 together with ML-KEM-768.
    PostQuantum,
    /// X25519 alone, for a Borg from before post-quantum handshakes.
    Classic,
}

impl Exchange {
    fn pattern(self) -> &'static str {
        match self {
            Self::PostQuantum => POST_QUANTUM_NOISE,
            Self::Classic => NOISE,
        }
    }

    fn prologue(self) -> &'static [u8] {
        match self {
            Self::PostQuantum => POST_QUANTUM_PROLOGUE,
            Self::Classic => PROLOGUE,
        }
    }
}

/// A classic handshake reached a server that takes post-quantum ones: someone on the way may
/// have stopped the post-quantum handshake to make the client fall back.
#[derive(Debug)]
pub struct Downgraded;

impl std::fmt::Display for Downgraded {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the server takes post-quantum handshakes, but this one was classic")
    }
}

impl std::error::Error for Downgraded {}
pub const NOISE_LIMIT: usize = 65_535;
const TAG: usize = 16;
/// Payload bytes per Noise message: what is left after the tag and the byte that says
/// whether more of the message follows.
const CHUNK: usize = NOISE_LIMIT - TAG - 1;
const MORE: u8 = 1;
const LAST: u8 = 0;
/// The largest message a channel carries.
pub const MESSAGE_LIMIT: usize = 16 * 1024 * 1024;
const ROTATION_LABEL: &[u8] = b"borg-link rotate 1";
pub const PROOF_LEN: usize = 32;
/// How long a client the relay joined may take to send its first message. Anyone who knows a
/// server's key can ask the relay for it, so a client that says nothing is let go.
pub const HELLO_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct Channel {
    socket: Socket,
    noise: snow::TransportState,
    peer: PublicKey,
    /// The hash of the whole handshake, the same at both ends.
    handshake_hash: Vec<u8>,
    exchange: Exchange,
}

impl Channel {
    /// The key of the borg at the other end, proven by the handshake.
    pub fn peer(&self) -> &PublicKey {
        &self.peer
    }

    pub fn exchange(&self) -> Exchange {
        self.exchange
    }

    /// The code both ends of this channel show while pairing.
    pub fn pairing_code(&self) -> crate::PairingCode {
        crate::PairingCode::of(&self.handshake_hash)
    }

    pub fn rotation_proof(&self, new: &Identity) -> Option<[u8; PROOF_LEN]> {
        rotation_proof(new, &self.peer, &self.handshake_hash)
    }

    pub fn proves_rotation(&self, own: &Identity, new: &PublicKey, proof: &[u8]) -> bool {
        proves_rotation(own, new, &self.handshake_hash, proof)
    }

    pub async fn send(&mut self, message: &[u8]) -> Result<()> {
        ensure!(message.len() <= MESSAGE_LIMIT, "message too large");
        let chunks: Vec<&[u8]> = if message.is_empty() { vec![&[]] } else { message.chunks(CHUNK).collect() };
        let last = chunks.len() - 1;
        let mut sealed = vec![0; NOISE_LIMIT];
        for (index, chunk) in chunks.into_iter().enumerate() {
            let mut plain = Vec::with_capacity(chunk.len() + 1);
            plain.push(if index == last { LAST } else { MORE });
            plain.extend_from_slice(chunk);
            let size = self.noise.write_message(&plain, &mut sealed)?;
            self.socket.feed(Message::Binary(sealed[..size].to_vec().into())).await?;
        }
        self.socket.flush().await?;
        Ok(())
    }

    /// The next whole message, or `None` once the other end closed.
    pub async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        let mut message = Vec::new();
        let mut opened = vec![0; NOISE_LIMIT];
        loop {
            let Some(sealed) = next_binary(&mut self.socket).await? else { return Ok(None) };
            let size = self.noise.read_message(&sealed, &mut opened).context("a message failed to decrypt")?;
            let (&flag, chunk) = opened[..size].split_first().context("an empty message")?;
            message.extend_from_slice(chunk);
            ensure!(message.len() <= MESSAGE_LIMIT, "message too large");
            match flag {
                LAST => return Ok(Some(message)),
                MORE => {}
                _ => bail!("a malformed message"),
            }
        }
    }

    pub async fn close(mut self) {
        let _ = self.socket.close(None).await;
    }
}

/// The next binary frame, skipping pings and pongs; `None` once the socket closed.
pub(crate) async fn next_binary(socket: &mut Socket) -> Result<Option<Vec<u8>>> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => return Ok(Some(bytes.to_vec())),
            Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
            Some(Ok(Message::Text(_))) => bail!("unexpected text from the relay"),
            Some(Ok(Message::Close(_))) | None => return Ok(None),
            Some(Err(error)) => return Err(error.into()),
        }
    }
}

fn rotation_mac(secret: &[u8; KEY_LEN], handshake_hash: &[u8], new: &PublicKey) -> Hmac<Sha256> {
    let mut key = [0; PROOF_LEN];
    Hkdf::<Sha256>::new(None, secret).expand(ROTATION_LABEL, &mut key).expect("the key fits one block");
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&key).expect("HMAC takes a key of any size");
    key.zeroize();
    mac.update(handshake_hash);
    mac.update(new);
    mac
}

fn rotation_proof(new: &Identity, server: &PublicKey, handshake_hash: &[u8]) -> Option<[u8; PROOF_LEN]> {
    let mut secret = new.shared_secret(server)?;
    let proof = rotation_mac(&secret, handshake_hash, new.public()).finalize().into_bytes().into();
    secret.zeroize();
    Some(proof)
}

fn proves_rotation(own: &Identity, new: &PublicKey, handshake_hash: &[u8], proof: &[u8]) -> bool {
    let Some(mut secret) = own.shared_secret(new) else { return false };
    let proven = rotation_mac(&secret, handshake_hash, new).verify_slice(proof).is_ok();
    secret.zeroize();
    proven
}

fn builder(identity: &Identity, exchange: Exchange) -> Result<snow::Builder<'_>> {
    Ok(snow::Builder::new(exchange.pattern().parse()?)
        .local_private_key(identity.private())?
        .prologue(exchange.prologue())?)
}

/// Opens a channel to the server whose key is `server`, over a socket the relay joined to
/// it. `hello` travels encrypted in the first message. Only the holder of `server`'s private
/// key can complete the handshake, so a relay cannot answer in the server's name. A classic
/// handshake that reaches a server taking post-quantum ones fails with [`Downgraded`].
pub async fn initiate(
    mut socket: Socket,
    identity: &Identity,
    server: &PublicKey,
    hello: &[u8],
    exchange: Exchange,
) -> Result<Channel> {
    let mut handshake = builder(identity, exchange)?.remote_public_key(server)?.build_initiator()?;
    let offer = (exchange == Exchange::PostQuantum).then(Offer::new);
    let first = [offer.as_ref().map_or(&[][..], Offer::public), hello].concat();
    let mut buffer = vec![0; NOISE_LIMIT];
    let size = handshake.write_message(&first, &mut buffer)?;
    socket.send(Message::Binary(buffer[..size].to_vec().into())).await?;
    let answer = next_binary(&mut socket).await?.context("the server closed the connection")?;
    let sealed = match &offer {
        Some(offer) => {
            let (reply, sealed) =
                answer.split_at_checked(exchange::REPLY_LEN).context("the server's answer is too short")?;
            handshake.set_psk(PSK_PLACE, offer.finish(reply)?.as_ref())?;
            sealed
        }
        None => &answer,
    };
    let size = handshake.read_message(sealed, &mut buffer).context("the server's answer failed to decrypt")?;
    if exchange == Exchange::Classic && buffer[..size] == *TAKES_POST_QUANTUM {
        let _ = socket.close(None).await;
        return Err(Downgraded.into());
    }
    let handshake_hash = handshake.get_handshake_hash().to_vec();
    let noise = handshake.into_transport_mode()?;
    Ok(Channel { socket, noise, peer: *server, handshake_hash, exchange })
}

/// Answers a channel a client opened over a socket the relay joined: the channel, with the
/// client's key proven, and the client's hello.
pub async fn respond(socket: Socket, identity: &Identity) -> Result<(Channel, Vec<u8>)> {
    respond_within(socket, identity, HELLO_WAIT).await
}

async fn respond_within(
    mut socket: Socket,
    identity: &Identity,
    wait: std::time::Duration,
) -> Result<(Channel, Vec<u8>)> {
    let mut buffer = vec![0; NOISE_LIMIT];
    let first = tokio::time::timeout(wait, next_binary(&mut socket))
        .await
        .context("the client sent nothing in time")??
        .context("the client closed the connection")?;
    let (mut handshake, exchange, size) = read_first(identity, &first, &mut buffer)?;
    let (hello, reply, said) = match exchange {
        Exchange::PostQuantum => {
            let (offered, hello) =
                buffer[..size].split_at_checked(exchange::OFFER_LEN).context("the client's hello is too short")?;
            let (reply, key) = exchange::accept(offered)?;
            handshake.set_psk(PSK_PLACE, key.as_ref())?;
            (hello.to_vec(), reply, &[][..])
        }
        Exchange::Classic => (buffer[..size].to_vec(), Vec::new(), TAKES_POST_QUANTUM),
    };
    let peer: PublicKey = handshake
        .get_remote_static()
        .and_then(|key| <[u8; KEY_LEN]>::try_from(key).ok())
        .context("the client sent no key")?;
    let size = handshake.write_message(said, &mut buffer)?;
    let answer = [reply.as_slice(), &buffer[..size]].concat();
    socket.send(Message::Binary(answer.into())).await?;
    let handshake_hash = handshake.get_handshake_hash().to_vec();
    let noise = handshake.into_transport_mode()?;
    Ok((Channel { socket, noise, peer, handshake_hash, exchange }, hello))
}

/// Reads a client's first message as a post-quantum handshake, then as a classic one. Each try
/// has a handshake of its own, so a failed one leaves nothing behind.
fn read_first(identity: &Identity, first: &[u8], buffer: &mut [u8]) -> Result<(snow::HandshakeState, Exchange, usize)> {
    for exchange in [Exchange::PostQuantum, Exchange::Classic] {
        let mut handshake = builder(identity, exchange)?.build_responder()?;
        if let Ok(size) = handshake.read_message(first, buffer) {
            return Ok((handshake, exchange, size));
        }
    }
    bail!("the client's hello failed to decrypt")
}

#[cfg(test)]
mod tests;
