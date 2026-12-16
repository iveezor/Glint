//! The origin, package name, required signature algorithm and verification
//! key are compiled in. A feed can supply only a version and file identity.
use data_encoding::HEXLOWER;
use serde::Deserialize;
use windows::Win32::Security::Cryptography::*;

pub const MAX_METADATA: usize = 4096;
const MAX_PACKAGE: usize = 64 * 1024 * 1024;
const PUBLIC: &str = include_str!("public-key.hex");
const DOMAIN: &str = "Glint/iveezor/Glint/windows-x64/v1";

#[derive(Clone, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: String,
    pub commit: String,
    pub size: usize,
    pub sha256: String,
    signature: String,
}

type Version = (u8, u8, u16);
fn version(text: &str) -> Option<Version> {
    let mut parts = text.split('.');
    let v: Version = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    (format!("{}.{}.{}", v.0, v.1, v.2) == text).then_some(v)
}

fn decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != 2 * N {
        return None;
    }
    HEXLOWER.decode(text.as_bytes()).ok()?.try_into().ok()
}

fn hash(bytes: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0; 32];
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut out)
            .ok()
            .ok()?;
    }
    Some(out)
}

fn verify(public: &[u8; 64], digest: &[u8; 32], signature: &[u8; 64]) -> bool {
    // BCRYPT_ECCPUBLIC_BLOB = ECS1, little-endian coordinate length,
    // then X and Y in big-endian order. P1363 signature is big-endian r || s.
    let mut blob = [0u8; 72];
    blob[..8].copy_from_slice(b"ECS1\x20\0\0\0");
    blob[8..].copy_from_slice(public);
    unsafe {
        let mut key = BCRYPT_KEY_HANDLE::default();
        if BCryptImportKeyPair(
            BCRYPT_ECDSA_P256_ALG_HANDLE,
            None,
            BCRYPT_ECCPUBLIC_BLOB,
            &mut key,
            &blob,
            0,
        )
        .is_err()
        {
            return false;
        }
        let status = BCryptVerifySignature(key, None, digest, signature, BCRYPT_FLAGS(0));
        let _ = BCryptDestroyKey(key);
        status.is_ok()
    }
}
impl Manifest {
    pub fn read(bytes: &[u8]) -> Option<Self> {
        Self::signed(bytes, PUBLIC.trim())
    }
    fn signed(bytes: &[u8], public: &str) -> Option<Self> {
        if bytes.len() > MAX_METADATA {
            return None;
        }
        let m: Self = serde_json::from_slice(bytes).ok()?;
        version(&m.version)?;
        decode::<20>(&m.commit)?;
        decode::<32>(&m.sha256)?;
        if !(1..=MAX_PACKAGE).contains(&m.size) {
            return None;
        }
        let message = format!(
            "{DOMAIN}\n{}\n{}\n{}\n{}\n",
            m.version, m.commit, m.size, m.sha256
        );
        let valid = verify(
            &decode(public)?,
            &hash(message.as_bytes())?,
            &decode(&m.signature)?,
        );
        valid.then_some(m)
    }
    pub fn newer(&self) -> bool {
        match (version(&self.version), version(env!("CARGO_PKG_VERSION"))) {
            (Some(remote), Some(local)) => remote > local,
            _ => false,
        }
    }
    pub fn matches(&self, data: &[u8]) -> bool {
        self.size == data.len() && hash(data).is_some_and(|h| HEXLOWER.encode(&h) == self.sha256)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    // Independent, disposable key. Its private part was never retained.
    const TEST_KEY:&str="302d33b31aca791a43d6a95213b8b9820ec90d740e873aa99bdd8336ac943d9828da5309bc377001feb0a9e49aa902d68260923f0fc6e894da2e9af90231dacf";
    const VECTOR: &str = r#"{"version":"0.13.7","commit":"0123456789abcdef0123456789abcdef01234567","size":21,"sha256":"43ff92242549a22654c23047e42029ec8a878cba849f9af67cbf4a87204be856","signature":"441f1821a74be7a0b36842fff4946ec7c3fd5f341078a5594860e1d5ff0bc4493b76223ea477c33c38aaf0ca434d809cf75f82090c0167125d1f99b12c5f84cd"}"#;
    #[test]
    fn verifies_cross_language_signature_and_file_identity() {
        let m = Manifest::signed(VECTOR.as_bytes(), TEST_KEY).unwrap();
        assert!(m.matches(b"Glint QA test content"));
        assert!(!m.matches(b"Glint QA test contenT"));
        assert!(!m.matches(b"Glint QA test content!"));
        assert!(Manifest::read(VECTOR.as_bytes()).is_none());
        assert!(decode::<64>(PUBLIC.trim()).is_some());
    }
    #[test]
    fn rejects_tampering_unknown_fields_and_malformed_versions() {
        for (old, new) in [
            ("0.13.7", "0.13.8"),
            ("012345", "212345"),
            ("21,", "22,"),
            ("43ff", "43fe"),
            ("441f", "341f"),
            ("{", r#"{"url":"a","#),
            ("{", r#"{"version":"0.13.7","#),
        ] {
            assert!(
                Manifest::signed(VECTOR.replacen(old, new, 1).as_bytes(), TEST_KEY).is_none(),
                "{old} changed"
            );
        }
        for bad in [
            "0.1",
            "1.2.3.4",
            "256.0.0",
            "1.0.65536",
            "0.1.+3",
            "0.1.02",
            "1.0.0\n",
            "1.0.0-rc1",
        ] {
            assert!(version(bad).is_none(), "{bad}");
        }
        assert!(version("0.13.10") > version("0.13.9"));
        assert!(version("0.14.0") > version("0.13.65535"));
        assert!(Manifest::read(&[0; MAX_METADATA + 1]).is_none());
    }
}
