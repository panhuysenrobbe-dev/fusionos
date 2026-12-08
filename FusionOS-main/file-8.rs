//! ML-DSA-65 (FIPS 204) verification of FusionOS OTA update envelopes.
//!
//! Verification only: the signing key never exists on the device, so this
//! module holds no secret and needs no zeroization. The signed message is a
//! fixed 110-byte preimage, so nothing here allocates; the image is covered by
//! its SHA3-256 digest.
#![forbid(unsafe_code)]

use ml_dsa::signature::Verifier;
use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa65, Signature, VerifyingKey};
use sha3::{Digest, Sha3_256};

pub const MAGIC: [u8; 4] = *b"FOTA";
pub const FORMAT_VERSION: u16 = 1;
pub const ALG_ML_DSA_65: u16 = 1;
pub const KEY_ID_LEN: usize = 16;
pub const TARGET_LEN: usize = 32;
pub const DIGEST_LEN: usize = 32;
pub const SIGNATURE_LEN: usize = 3309;
pub const VERIFYING_KEY_LEN: usize = 1952;
pub const HEADER_LEN: usize = 4 + 2 + 2 + KEY_ID_LEN + 4 + 8 + SIGNATURE_LEN;
pub const PREIMAGE_LEN: usize = 15 + 1 + 2 + 4 + 8 + DIGEST_LEN + TARGET_LEN + KEY_ID_LEN;

const LABEL: &[u8; 15] = b"FusionOS-OTA-v1";
const LABEL_SEPARATOR: u8 = 0x00;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtaError {
    Truncated,
    BadMagic,
    UnsupportedFormat,
    UnsupportedAlgorithm,
    LengthMismatch,
    UnknownKey,
    Rollback,
    ImageTooLarge,
    BadVerifyingKey,
    BadSignatureLength,
    BadSignature,
}

impl OtaError {
    pub fn as_str(self) -> &'static str {
        match self {
            OtaError::Truncated => "truncated envelope",
            OtaError::BadMagic => "bad envelope magic",
            OtaError::UnsupportedFormat => "unsupported envelope format",
            OtaError::UnsupportedAlgorithm => "unsupported signature algorithm",
            OtaError::LengthMismatch => "image length mismatch",
            OtaError::UnknownKey => "unknown signing key id",
            OtaError::Rollback => "update version is a rollback",
            OtaError::ImageTooLarge => "image exceeds the accepted size",
            OtaError::BadVerifyingKey => "malformed verifying key",
            OtaError::BadSignatureLength => "malformed signature length",
            OtaError::BadSignature => "signature verification failed",
        }
    }
}

/// A pinned ML-DSA-65 verifying key. No `Debug`: never log key material.
pub struct TrustAnchor {
    key_id: [u8; KEY_ID_LEN],
    verifying_key: VerifyingKey<MlDsa65>,
}

impl TrustAnchor {
    pub fn new(encoded_key: &[u8; VERIFYING_KEY_LEN]) -> Result<Self, OtaError> {
        // API: confirm `EncodedVerifyingKey::try_from(&[u8])` and
        // `VerifyingKey::decode` (Option vs Result) against the pinned version.
        let encoded = EncodedVerifyingKey::<MlDsa65>::try_from(encoded_key.as_slice())
            .map_err(|_| OtaError::BadVerifyingKey)?;
        let verifying_key =
            VerifyingKey::<MlDsa65>::decode(&encoded).ok_or(OtaError::BadVerifyingKey)?;
        let digest: [u8; DIGEST_LEN] = Sha3_256::digest(encoded_key)
            .as_slice()
            .try_into()
            .map_err(|_| OtaError::BadVerifyingKey)?;
        let mut key_id = [0u8; KEY_ID_LEN];
        key_id.copy_from_slice(&digest[..KEY_ID_LEN]);
        Ok(Self { key_id, verifying_key })
    }

    pub fn from_slice(encoded_key: &[u8]) -> Result<Self, OtaError> {
        let key: &[u8; VERIFYING_KEY_LEN] = encoded_key
            .try_into()
            .map_err(|_| OtaError::BadVerifyingKey)?;
        Self::new(key)
    }

    pub fn key_id(&self) -> &[u8; KEY_ID_LEN] {
        &self.key_id
    }
}

fn preimage(
    device_target: &[u8; TARGET_LEN],
    key_id: &[u8; KEY_ID_LEN],
    version: u32,
    image_len: u64,
    digest: &[u8; DIGEST_LEN],
) -> [u8; PREIMAGE_LEN] {
    let mut p = [0u8; PREIMAGE_LEN];
    p[0..15].copy_from_slice(LABEL);
    p[15] = LABEL_SEPARATOR;
    p[16..18].copy_from_slice(&ALG_ML_DSA_65.to_be_bytes());
    p[18..22].copy_from_slice(&version.to_be_bytes());
    p[22..30].copy_from_slice(&image_len.to_be_bytes());
    p[30..62].copy_from_slice(digest);
    p[62..94].copy_from_slice(device_target);
    p[94..110].copy_from_slice(key_id);
    p
}

/// Verify `envelope` and return the image bytes. The caller must not touch
/// storage before this returns `Ok`.
pub fn verify<'a>(
    anchor: &TrustAnchor,
    device_target: &[u8; TARGET_LEN],
    min_version: u32,
    max_image_len: u64,
    envelope: &'a [u8],
) -> Result<&'a [u8], OtaError> {
    let header: &[u8; HEADER_LEN] = envelope
        .get(..HEADER_LEN)
        .and_then(|h| h.try_into().ok())
        .ok_or(OtaError::Truncated)?;
    if header[..4] != MAGIC[..] {
        return Err(OtaError::BadMagic);
    }
    if u16::from_be_bytes([header[4], header[5]]) != FORMAT_VERSION {
        return Err(OtaError::UnsupportedFormat);
    }
    if u16::from_be_bytes([header[6], header[7]]) != ALG_ML_DSA_65 {
        return Err(OtaError::UnsupportedAlgorithm);
    }
    let mut key_id = [0u8; KEY_ID_LEN];
    key_id.copy_from_slice(&header[8..24]);
    let version = u32::from_be_bytes([header[24], header[25], header[26], header[27]]);
    let image_len = u64::from_be_bytes([
        header[28], header[29], header[30], header[31], header[32], header[33], header[34],
        header[35],
    ]);
    // In bounds: `header` is exactly HEADER_LEN bytes, so HEADER_LEN <= len.
    let image = &envelope[HEADER_LEN..];
    let actual_len = u64::try_from(image.len()).map_err(|_| OtaError::LengthMismatch)?;
    if actual_len != image_len {
        return Err(OtaError::LengthMismatch);
    }
    if key_id != anchor.key_id {
        return Err(OtaError::UnknownKey);
    }
    if version < min_version {
        return Err(OtaError::Rollback);
    }
    if image_len > max_image_len {
        return Err(OtaError::ImageTooLarge);
    }
    let digest: [u8; DIGEST_LEN] = Sha3_256::digest(image)
        .as_slice()
        .try_into()
        .map_err(|_| OtaError::BadSignature)?;
    let message = preimage(device_target, &key_id, version, image_len, &digest);
    // API: confirm `EncodedSignature::try_from(&[u8])` and `Signature::decode`.
    let encoded = EncodedSignature::<MlDsa65>::try_from(&header[36..])
        .map_err(|_| OtaError::BadSignatureLength)?;
    let signature = Signature::<MlDsa65>::decode(&encoded).ok_or(OtaError::BadSignature)?;
    anchor
        .verifying_key
        .verify(&message, &signature)
        .map_err(|_| OtaError::BadSignature)?;
    Ok(image)
}