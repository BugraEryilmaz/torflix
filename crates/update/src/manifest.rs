//! The signed inventory of a release: `torflix-update.json` and its
//! detached Ed25519 signature `torflix-update.json.sig`, hex encoded.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::{Error, Result, Target};

pub const SCHEMA: u32 = 1;
pub const APP: &str = "torflix";
pub const CHANNEL: &str = "stable";
/// The manifest's asset name in a release.
pub const MANIFEST: &str = "torflix-update.json";
/// Its signature's asset name.
pub const SIGNATURE: &str = "torflix-update.json.sig";
/// The largest manifest or signature read.
pub const MAX_MANIFEST: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub app: String,
    /// Semantic version without the leading `v`.
    pub version: String,
    pub channel: String,
    /// The source commit the packages were built from.
    pub commit: String,
    /// Names the key that signed this manifest.
    pub key_id: String,
    pub assets: Vec<Asset>,
}

/// One package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub os: String,
    pub arch: String,
    /// `zip` on Windows, `tar.gz` on macOS.
    pub package: String,
    /// The oldest OS version it runs on, for display.
    pub min_os: String,
    pub name: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha256: String,
}

impl Asset {
    pub fn fits(&self, target: &Target) -> bool {
        self.os == target.os && self.arch == target.arch && self.package == target.package
    }
}

/// A public key the app trusts to sign manifests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedKey {
    pub id: String,
    pub key: VerifyingKey,
}

fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let text = text.trim();
    if text.len() != N * 2 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Parse `id:hex,id:hex`: the keys a build trusts, given when it is built.
pub fn parse_keys(spec: &str) -> std::result::Result<Vec<TrustedKey>, String> {
    spec.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|entry| {
            let (id, hex) = entry
                .split_once(':')
                .ok_or_else(|| format!("expected id:hex, got {entry}"))?;
            let bytes = unhex::<32>(hex).ok_or_else(|| format!("key {id} is not 32 hex bytes"))?;
            let key = VerifyingKey::from_bytes(&bytes).map_err(|e| format!("key {id}: {e}"))?;
            Ok(TrustedKey {
                id: id.to_owned(),
                key,
            })
        })
        .collect()
}

/// A signing key from its 32-byte hex secret.
pub fn signing_key(secret_hex: &str) -> std::result::Result<SigningKey, String> {
    unhex::<32>(secret_hex)
        .map(|bytes| SigningKey::from_bytes(&bytes))
        .ok_or_else(|| "the signing key must be 32 hex bytes".to_owned())
}

/// The signature file's content for `bytes`.
pub fn sign(bytes: &[u8], key: &SigningKey) -> String {
    crate::hex(&key.sign(bytes).to_bytes())
}

/// Check `signature` over the manifest's exact `bytes` with the trusted key
/// it names, then the fields every manifest must have.
pub fn verify(bytes: &[u8], signature: &str, keys: &[TrustedKey]) -> Result<Manifest> {
    let manifest: Manifest = serde_json::from_slice(bytes)
        .map_err(|e| Error::Rejected(format!("the manifest is unreadable: {e}")))?;
    let trusted = keys
        .iter()
        .find(|k| k.id == manifest.key_id)
        .ok_or_else(|| {
            Error::Rejected(format!("it is signed by unknown key {}", manifest.key_id))
        })?;
    let signature = unhex::<64>(signature)
        .map(|b| Signature::from_bytes(&b))
        .ok_or_else(|| Error::Rejected("the signature is malformed".into()))?;
    trusted
        .key
        .verify_strict(bytes, &signature)
        .map_err(|_| Error::Rejected("the signature does not match".into()))?;
    if manifest.schema != SCHEMA {
        return Err(Error::Rejected(format!(
            "manifest schema {} is not {SCHEMA}",
            manifest.schema
        )));
    }
    if manifest.app != APP || manifest.channel != CHANNEL {
        return Err(Error::Rejected(format!(
            "it is for {} on the {} channel",
            manifest.app, manifest.channel
        )));
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn manifest(key_id: &str) -> Manifest {
        Manifest {
            schema: SCHEMA,
            app: APP.into(),
            version: "1.2.3".into(),
            channel: CHANNEL.into(),
            commit: "abc".into(),
            key_id: key_id.into(),
            assets: Vec::new(),
        }
    }

    #[test]
    fn only_trusted_untampered_manifests_verify() {
        let signer = key(7);
        let trusted = vec![TrustedKey {
            id: "k1".into(),
            key: signer.verifying_key(),
        }];
        let bytes = serde_json::to_vec(&manifest("k1")).unwrap();
        let signature = sign(&bytes, &signer);
        assert_eq!(
            verify(&bytes, &signature, &trusted).unwrap().version,
            "1.2.3"
        );

        let mut changed = bytes.clone();
        let at = changed.iter().position(|b| *b == b'3').unwrap();
        changed[at] = b'4';
        assert!(matches!(
            verify(&changed, &signature, &trusted),
            Err(Error::Rejected(_))
        ));

        let other = sign(&bytes, &key(8));
        assert!(matches!(
            verify(&bytes, &other, &trusted),
            Err(Error::Rejected(_))
        ));
        let unknown = serde_json::to_vec(&manifest("k2")).unwrap();
        assert!(verify(&unknown, &sign(&unknown, &signer), &trusted).is_err());
        assert!(verify(&bytes, "zz", &trusted).is_err());

        let mut beta = manifest("k1");
        beta.channel = "beta".into();
        let beta = serde_json::to_vec(&beta).unwrap();
        assert!(verify(&beta, &sign(&beta, &signer), &trusted).is_err());
    }

    #[test]
    fn keys_parse_from_the_build_setting() {
        let public = crate::hex(key(7).verifying_key().as_bytes());
        let keys = parse_keys(&format!("k1:{public}, k2:{public}")).unwrap();
        assert_eq!(keys.len(), 2);
        assert!(parse_keys("k1").is_err());
        assert!(parse_keys("k1:00").is_err());
        assert!(parse_keys("").unwrap().is_empty());
        assert!(signing_key(&"07".repeat(32)).is_ok());
    }
}
