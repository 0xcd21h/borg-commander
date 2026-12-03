use super::*;

#[test]
fn both_ends_derive_the_same_key() {
    let offer = Offer::new();
    let (reply, server) = accept(offer.public()).unwrap();
    assert_eq!(offer.public().len(), OFFER_LEN);
    assert_eq!(reply.len(), REPLY_LEN);
    assert_eq!(*offer.finish(&reply).unwrap(), *server);
}

#[test]
fn a_changed_reply_gives_another_key() {
    let offer = Offer::new();
    let (mut reply, server) = accept(offer.public()).unwrap();
    reply[REPLY_LEN - 1] ^= 1;
    assert_ne!(*offer.finish(&reply).unwrap(), *server);
}

#[test]
fn each_offer_is_new() {
    assert_ne!(Offer::new().public(), Offer::new().public());
}

#[test]
fn malformed_halves_are_refused() {
    let offer = Offer::new();
    assert!(accept(&offer.public()[1..]).is_err());
    assert!(accept(&[0xff; OFFER_LEN]).is_err(), "coefficients beyond the modulus");
    assert!(offer.finish(&[0; REPLY_LEN - 1]).is_err());
}
