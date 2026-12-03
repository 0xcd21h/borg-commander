use super::*;
use anyhow::anyhow;

enum Answer {
    Opens,
    Closes,
    Downgrades,
    Unreachable,
}

async fn settled(classic_lately: bool, post_quantum: Answer, classic: Answer) -> (Result<Exchange>, Vec<Exchange>) {
    let mut tried = Vec::new();
    let mut post_quantum = Some(post_quantum);
    let mut classic = Some(classic);
    let result = settle(classic_lately, "web-1", |exchange| {
        tried.push(exchange);
        let answer = match exchange {
            Exchange::PostQuantum => post_quantum.take().unwrap_or(Answer::Opens),
            Exchange::Classic => classic.take().expect("one classic handshake at most"),
        };
        async move {
            match answer {
                Answer::Opens => Ok(Ok(exchange)),
                Answer::Closes => Ok(Err(anyhow!("the server closed the connection"))),
                Answer::Downgrades => Ok(Err(Downgraded.into())),
                Answer::Unreachable => Err(anyhow!("borg on web-1 is not reachable")),
            }
        }
    })
    .await;
    (result, tried)
}

#[tokio::test]
async fn a_server_that_takes_post_quantum_gets_it_first() {
    let (result, tried) = settled(false, Answer::Opens, Answer::Opens).await;
    assert_eq!(result.unwrap(), Exchange::PostQuantum);
    assert_eq!(tried, [Exchange::PostQuantum]);
}

#[tokio::test]
async fn an_older_server_gets_a_classic_handshake_after_the_post_quantum_one_fails() {
    let (result, tried) = settled(false, Answer::Closes, Answer::Opens).await;
    assert_eq!(result.unwrap(), Exchange::Classic);
    assert_eq!(tried, [Exchange::PostQuantum, Exchange::Classic]);
}

#[tokio::test]
async fn a_server_that_took_classic_lately_gets_classic_straight_away() {
    let (result, tried) = settled(true, Answer::Opens, Answer::Opens).await;
    assert_eq!(result.unwrap(), Exchange::Classic);
    assert_eq!(tried, [Exchange::Classic]);
}

#[tokio::test]
async fn a_server_updated_since_it_took_classic_gets_post_quantum_again() {
    let (result, tried) = settled(true, Answer::Opens, Answer::Downgrades).await;
    assert_eq!(result.unwrap(), Exchange::PostQuantum);
    assert_eq!(tried, [Exchange::Classic, Exchange::PostQuantum]);
}

#[tokio::test]
async fn a_stopped_post_quantum_handshake_never_falls_back_to_classic() {
    let (result, tried) = settled(false, Answer::Closes, Answer::Downgrades).await;
    let error = format!("{:#}", result.unwrap_err());
    assert!(error.contains("web-1") && error.contains("closed the connection"), "{error}");
    assert_eq!(tried, [Exchange::PostQuantum, Exchange::Classic]);
}

#[tokio::test]
async fn an_unreachable_server_is_dialed_once() {
    let (result, tried) = settled(false, Answer::Unreachable, Answer::Opens).await;
    assert!(result.unwrap_err().to_string().contains("not reachable"));
    assert_eq!(tried, [Exchange::PostQuantum]);
}

#[test]
fn a_classic_server_is_tried_again_after_a_while() {
    let server = [7; borg_link::KEY_LEN];
    let then = Instant::now();
    remember(&server, Exchange::Classic, then);
    assert!(classic_lately(&server, then + CLASSIC_RECHECK / 2));
    assert!(!classic_lately(&server, then + CLASSIC_RECHECK));
    remember(&server, Exchange::PostQuantum, then);
    assert!(!classic_lately(&server, then));
}
