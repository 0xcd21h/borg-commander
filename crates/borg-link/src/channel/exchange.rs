use anyhow::{Context, Result};
use hkdf::Hkdf;
use ml_kem::{
    Decapsulate, Encapsulate, Kem, Key, KeyExport, MlKem768, TryKeyInit,
    ml_kem_768::{Ciphertext, DecapsulationKey, EncapsulationKey},
};
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

pub(super) const OFFER_LEN: usize = size_of::<Key<EncapsulationKey>>();
pub(super) const REPLY_LEN: usize = size_of::<Ciphertext>();
pub(super) const SHARED_LEN: usize = 32;
const LABEL: &[u8] = b"borg-link ml-kem-768 1";

/// The client's half of a post-quantum key exchange: a fresh ML-KEM-768 key for one handshake.
pub(super) struct Offer {
    key: DecapsulationKey,
    public: Vec<u8>,
}

impl Offer {
    pub(super) fn new() -> Self {
        let (key, public) = MlKem768::generate_keypair();
        Self { key, public: public.to_bytes().to_vec() }
    }

    pub(super) fn public(&self) -> &[u8] {
        &self.public
    }

    pub(super) fn finish(&self, reply: &[u8]) -> Result<Zeroizing<[u8; SHARED_LEN]>> {
        let mut shared = self.key.decapsulate_slice(reply).ok().context("the server's key exchange is malformed")?;
        let key = derive(&shared, reply, &self.public);
        shared.as_mut_slice().zeroize();
        Ok(key)
    }
}

/// The server's half: the reply to a client's offer and the key both ends now share.
pub(super) fn accept(offered: &[u8]) -> Result<(Vec<u8>, Zeroizing<[u8; SHARED_LEN]>)> {
    let public = EncapsulationKey::new_from_slice(offered).ok().context("the client's key exchange is malformed")?;
    let (reply, mut shared) = public.encapsulate();
    let key = derive(&shared, &reply, offered);
    shared.as_mut_slice().zeroize();
    Ok((reply.to_vec(), key))
}

fn derive(shared: &[u8], reply: &[u8], offered: &[u8]) -> Zeroizing<[u8; SHARED_LEN]> {
    let mut key = Zeroizing::new([0; SHARED_LEN]);
    Hkdf::<Sha256>::new(None, shared)
        .expand_multi_info(&[LABEL, reply, offered], key.as_mut())
        .expect("the key fits one block");
    key
}

#[cfg(test)]
mod tests;
