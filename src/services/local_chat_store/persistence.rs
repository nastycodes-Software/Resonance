use ring::{
    aead::{self, Aad, LessSafeKey, Nonce, UnboundKey},
    hkdf,
    rand::{SecureRandom, SystemRandom},
};
use zeroize::Zeroizing;

pub(crate) const FILE_MAGIC: &[u8; 8] = b"RSCHAT01";
pub(crate) const NONCE_LEN: usize = 12;

pub(crate) fn derive_storage_key(identity_key: &[u8]) -> Result<Zeroizing<[u8; 32]>, String> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"Resonance local chat storage v1");
    let pseudorandom_key = salt.extract(identity_key);
    let mut key = Zeroizing::new([0; 32]);
    pseudorandom_key
        .expand(&[b"account chat history"], &aead::AES_256_GCM)
        .map_err(|_| "Could not derive the local chat encryption key.".to_string())?
        .fill(&mut key[..])
        .map_err(|_| "Could not derive the local chat encryption key.".to_string())?;
    Ok(key)
}

pub(crate) fn encrypt_history(
    plaintext: &[u8],
    account_id: &str,
    encryption_key: &[u8; 32],
) -> Result<Vec<u8>, String> {
    let mut nonce_bytes = [0; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| "Could not create a local chat encryption nonce.".to_string())?;
    let key = LessSafeKey::new(
        UnboundKey::new(&aead::AES_256_GCM, encryption_key)
            .map_err(|_| "Could not initialize local chat encryption.".to_string())?,
    );
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut ciphertext = plaintext.to_vec();
    key.seal_in_place_append_tag(nonce, Aad::from(account_id.as_bytes()), &mut ciphertext)
        .map_err(|_| "Could not encrypt local chat history.".to_string())?;
    let mut output = Vec::with_capacity(FILE_MAGIC.len() + NONCE_LEN + ciphertext.len());
    output.extend_from_slice(FILE_MAGIC);
    output.extend_from_slice(&nonce_bytes);
    output.extend_from_slice(&ciphertext);
    Ok(output)
}

pub(crate) fn decrypt_history(
    encrypted: &[u8],
    account_id: &str,
    encryption_key: &[u8; 32],
) -> Result<Vec<u8>, String> {
    let payload_start = FILE_MAGIC.len() + NONCE_LEN;
    if encrypted.len() < payload_start + aead::AES_256_GCM.tag_len()
        || !encrypted.starts_with(FILE_MAGIC)
    {
        return Err("Local chat history is corrupted or uses an unsupported format.".into());
    }
    let nonce = Nonce::try_assume_unique_for_key(
        encrypted[FILE_MAGIC.len()..payload_start]
            .try_into()
            .map_err(|_| "Local chat history is corrupted.".to_string())?,
    )
    .map_err(|_| "Local chat history is corrupted.".to_string())?;
    let mut ciphertext = encrypted[payload_start..].to_vec();
    let key = LessSafeKey::new(
        UnboundKey::new(&aead::AES_256_GCM, encryption_key)
            .map_err(|_| "Could not initialize local chat decryption.".to_string())?,
    );
    let plaintext = key
        .open_in_place(nonce, Aad::from(account_id.as_bytes()), &mut ciphertext)
        .map_err(|_| "Local chat history authentication failed.".to_string())?;
    Ok(plaintext.to_vec())
}
