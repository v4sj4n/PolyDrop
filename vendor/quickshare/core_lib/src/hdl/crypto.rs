//! AES-256-CBC with PKCS7 padding, hardware-accelerated.
//!
//! Replaces the software `libaes`, which profiling showed spending ~80% of the
//! receive wall-clock time - it was the phone-to-PC throughput ceiling (~7 MB/s
//! with AES pinned at ~800ms of every second). The `aes` crate uses AES-NI on
//! x86 at runtime, which is over an order of magnitude faster, so the ceiling
//! moves to the protobuf decode and the link.
//!
//! One place for the cipher so all four call sites - inbound/outbound encrypt
//! and decrypt - stay identical.

use super::InnerState;
use crate::location_nearby_connections::OfflineFrame;
use crate::securegcm::{DeviceToDeviceMessage, GcmMetadata, Type};
use crate::securemessage::{EncScheme, Header, HeaderAndBody, SecureMessage, SigScheme};
use crate::utils::gen_random;
use aes::cipher::{block_padding::Pkcs7, BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use hmac::{Hmac, KeyInit, Mac};
use prost::Message;
use sha2::Sha256;

type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;

/// Only called after verifying the HMAC over the original header and body.
pub fn aes256_cbc_decrypt<'a>(
    key: &[u8],
    iv: &[u8],
    ciphertext: &'a mut [u8],
) -> Result<&'a [u8], anyhow::Error> {
    Aes256CbcDec::new_from_slices(key, iv)
        .map_err(|e| anyhow::anyhow!("aes256-cbc init (decrypt): {e}"))?
        .decrypt_padded::<Pkcs7>(ciphertext)
        .map_err(|e| anyhow::anyhow!("aes256-cbc decrypt: {e}"))
}

pub fn aes256_cbc_encrypt(
    key: &[u8],
    iv: &[u8],
    mut plaintext: Vec<u8>,
) -> Result<Vec<u8>, anyhow::Error> {
    let len = plaintext.len();
    plaintext.resize(len + 16 - len % 16, 0);
    Aes256CbcEnc::new_from_slices(key, iv)
        .map_err(|e| anyhow::anyhow!("aes256-cbc init (encrypt): {e}"))?
        .encrypt_padded::<Pkcs7>(&mut plaintext, len)
        .map_err(|e| anyhow::anyhow!("aes256-cbc encrypt: {e}"))?;
    Ok(plaintext)
}

/// Both directions use the same envelope. Encode once into a buffer with
/// room for padding, sign the exact serialized bytes that go on the wire,
/// and include the length prefix in the final allocation.
pub(super) fn secure_frame(
    state: &InnerState,
    frame: &OfflineFrame,
) -> Result<Vec<u8>, anyhow::Error> {
    let key = state
        .encrypt_key
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("missing send key"))?;
    let signing_key = state
        .send_hmac_key
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("missing signing key"))?;
    let message = DeviceToDeviceMessage {
        sequence_number: Some(state.server_seq),
        message: Some(frame.encode_to_vec()),
    };
    let mut plaintext = Vec::with_capacity(message.encoded_len() + 16);
    message.encode(&mut plaintext)?;
    let iv = gen_random(16);
    let header_and_body = HeaderAndBody {
        body: aes256_cbc_encrypt(key, &iv, plaintext)?,
        header: Header {
            encryption_scheme: EncScheme::Aes256Cbc.into(),
            signature_scheme: SigScheme::HmacSha256.into(),
            iv: Some(iv),
            public_metadata: Some(
                GcmMetadata {
                    r#type: Type::DeviceToDeviceMessage.into(),
                    version: Some(1),
                }
                .encode_to_vec(),
            ),
            ..Default::default()
        },
    }
    .encode_to_vec();
    let mut hmac = Hmac::<Sha256>::new_from_slice(signing_key)?;
    hmac.update(&header_and_body);
    let message = SecureMessage {
        header_and_body,
        signature: hmac.finalize().into_bytes().to_vec(),
    };
    let length = message.encoded_len();
    let mut wire = Vec::with_capacity(4 + length);
    wire.extend_from_slice(&u32::try_from(length)?.to_be_bytes());
    message.encode(&mut wire)?;
    Ok(wire)
}
