use super::*;
use std::time::{Duration, Instant};

async fn sockets() -> (Socket, Socket) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = async {
        let (tcp, _) = listener.accept().await.unwrap();
        tokio_tungstenite::accept_async(MaybeTlsStream::Plain(tcp)).await.unwrap()
    };
    let client = async { tokio_tungstenite::connect_async(url).await.unwrap().0 };
    let (client, server) = tokio::join!(client, server);
    (client, server)
}

#[tokio::test]
async fn a_server_lets_go_of_a_client_that_says_nothing() {
    let (_client, server) = sockets().await;
    let wait = Duration::from_millis(200);
    let start = Instant::now();
    let Err(error) = respond_within(server, &Identity::generate(), wait).await else { panic!("answered nobody") };
    assert!(error.to_string().contains("sent nothing in time"), "{error:#}");
    assert!(start.elapsed() >= wait);
}

#[tokio::test]
async fn a_client_that_says_hello_in_time_is_answered() {
    let (client, server) = sockets().await;
    let (identity, caller) = (Identity::generate(), Identity::generate());
    let (opened, answered) = tokio::join!(
        initiate(client, &caller, identity.public(), b"hello", Exchange::PostQuantum),
        respond_within(server, &identity, Duration::from_secs(5)),
    );
    opened.unwrap();
    let (channel, hello) = answered.unwrap();
    assert_eq!(hello, b"hello");
    assert_eq!(channel.peer(), caller.public());
}

#[test]
fn only_the_holder_of_the_new_key_proves_it_and_only_for_its_own_channel() {
    let server = Identity::generate();
    let new = Identity::generate();
    let hash = [3; 32];
    let proof = rotation_proof(&new, server.public(), &hash).unwrap();
    assert!(proves_rotation(&server, new.public(), &hash, &proof));
    assert!(!proves_rotation(&server, new.public(), &[4; 32], &proof), "another channel");
    assert!(!proves_rotation(&server, Identity::generate().public(), &hash, &proof), "another key");
    assert!(!proves_rotation(&Identity::generate(), new.public(), &hash, &proof), "another server");
    assert!(!proves_rotation(&server, new.public(), &hash, &proof[..PROOF_LEN - 1]));
    assert!(!proves_rotation(&server, &[0; KEY_LEN], &hash, &[0; PROOF_LEN]), "a key with no secret");
}

async fn handshake(exchange: Exchange) -> (Result<Channel>, Result<(Channel, Vec<u8>)>) {
    let (client, server) = sockets().await;
    let (identity, caller) = (Identity::generate(), Identity::generate());
    tokio::join!(
        initiate(client, &caller, identity.public(), b"hello", exchange),
        respond_within(server, &identity, Duration::from_secs(5)),
    )
}

#[tokio::test]
async fn a_post_quantum_handshake_carries_messages_both_ways() {
    let (opened, answered) = handshake(Exchange::PostQuantum).await;
    let mut client = opened.unwrap();
    let (mut server, hello) = answered.unwrap();
    assert_eq!(hello, b"hello");
    assert_eq!((client.exchange(), server.exchange()), (Exchange::PostQuantum, Exchange::PostQuantum));
    assert_eq!(client.pairing_code(), server.pairing_code());
    client.send(b"ping").await.unwrap();
    assert_eq!(server.recv().await.unwrap().unwrap(), b"ping");
    server.send(b"pong").await.unwrap();
    assert_eq!(client.recv().await.unwrap().unwrap(), b"pong");
}

#[tokio::test]
async fn a_classic_handshake_to_a_server_that_takes_post_quantum_is_refused() {
    let (opened, _) = handshake(Exchange::Classic).await;
    let error = opened.err().expect("a classic handshake went through");
    assert!(error.downcast_ref::<Downgraded>().is_some(), "{error:#}");
}

#[tokio::test]
async fn a_borg_from_before_post_quantum_is_answered_classically() {
    let (mut client, server) = sockets().await;
    let (identity, caller) = (Identity::generate(), Identity::generate());
    let older = async {
        let mut handshake =
            builder(&caller, Exchange::Classic)?.remote_public_key(identity.public())?.build_initiator()?;
        let mut buffer = vec![0; NOISE_LIMIT];
        let size = handshake.write_message(b"hello", &mut buffer)?;
        client.send(Message::Binary(buffer[..size].to_vec().into())).await?;
        let answer = next_binary(&mut client).await?.context("no answer")?;
        let size = handshake.read_message(&answer, &mut buffer)?;
        Ok::<_, anyhow::Error>(buffer[..size].to_vec())
    };
    let (said, answered) = tokio::join!(older, respond_within(server, &identity, Duration::from_secs(5)));
    assert_eq!(said.unwrap(), TAKES_POST_QUANTUM);
    let (channel, hello) = answered.unwrap();
    assert_eq!(hello, b"hello");
    assert_eq!(channel.exchange(), Exchange::Classic);
}

#[tokio::test]
async fn a_post_quantum_handshake_to_a_borg_from_before_it_fails_without_a_downgrade() {
    let (client, mut server) = sockets().await;
    let (identity, caller) = (Identity::generate(), Identity::generate());
    let older = async {
        let mut handshake = builder(&identity, Exchange::Classic).unwrap().build_responder().unwrap();
        let first = next_binary(&mut server).await.unwrap().unwrap();
        assert!(handshake.read_message(&first, &mut vec![0; NOISE_LIMIT]).is_err());
        drop(server);
    };
    let (opened, ()) =
        tokio::join!(initiate(client, &caller, identity.public(), b"hello", Exchange::PostQuantum), older);
    let error = opened.err().expect("a Borg from before post-quantum answered one");
    assert!(error.downcast_ref::<Downgraded>().is_none(), "{error:#}");
}

#[tokio::test]
async fn a_changed_key_exchange_reply_breaks_the_handshake() {
    let (client, mut server) = sockets().await;
    let (identity, caller) = (Identity::generate(), Identity::generate());
    let meddler = async {
        let mut buffer = vec![0; NOISE_LIMIT];
        let first = next_binary(&mut server).await.unwrap().unwrap();
        let (mut handshake, kind, _) = read_first(&identity, &first, &mut buffer).unwrap();
        assert_eq!(kind, Exchange::PostQuantum);
        let (mut reply, key) = exchange::accept(&buffer[..exchange::OFFER_LEN]).unwrap();
        handshake.set_psk(PSK_PLACE, key.as_ref()).unwrap();
        let size = handshake.write_message(&[], &mut buffer).unwrap();
        reply[0] ^= 1;
        server.send(Message::Binary([reply.as_slice(), &buffer[..size]].concat().into())).await.unwrap();
        server
    };
    let (opened, _server) =
        tokio::join!(initiate(client, &caller, identity.public(), b"hello", Exchange::PostQuantum), meddler);
    let error = opened.err().expect("a changed reply went through");
    assert!(error.to_string().contains("failed to decrypt"), "{error:#}");
}
