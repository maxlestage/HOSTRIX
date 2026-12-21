//! OpenPGP signatures of the lists of checksums: when a source signs the
//! `SHASUMS256.txt` of a release (Node.js does), the list is trusted only if
//! one of the keys of its publishers, kept in this repository
//! (`keys/node/`, from `nodejs/release-keys`), signed it; the archive is then
//! checked against it as usual. A signature that does not verify stops the
//! installation before anything is downloaded.

use std::io::Cursor;
use std::sync::Arc;

use hostrix_core::error::{HostrixError, HostrixResult};
use pgp::composed::{Deserializable, DetachedSignature, SignedPublicKey};
use pgp::types::KeyDetails as _;

/// The keys of the publishers of a runtime.
#[derive(Debug, Clone)]
pub struct Keyring {
    name: String,
    keys: Arc<Vec<SignedPublicKey>>,
}

/// The keys of the Node.js releasers (`keys/node/`, from the repository
/// `nodejs/release-keys`).
const NODE_KEYS: &[&str] = &[
    include_str!("../keys/node/108F52B48DB57BB0CC439B2997B01419BD92F80A.asc"),
    include_str!("../keys/node/114F43EE0176B71C7BC219DD50A3051F888C628D.asc"),
    include_str!("../keys/node/141F07595B7B3FFE74309A937405533BE57C7D57.asc"),
    include_str!("../keys/node/1C050899334244A8AF75E53792EF661D867B9DFA.asc"),
    include_str!("../keys/node/4ED778F539E3634C779C87C6D7062848A1AB005C.asc"),
    include_str!("../keys/node/56730D5401028683275BD23C23EFEFE93C4CFFFE.asc"),
    include_str!("../keys/node/5BE8A3F6C8A5C01D106C0AD820B1A390B168D356.asc"),
    include_str!("../keys/node/61FC681DFB92A079F1685E77973F295594EC4689.asc"),
    include_str!("../keys/node/655F3B5C1FB3FA8D1A0CA6BDE4A7D232B936D2FD.asc"),
    include_str!("../keys/node/71DCFD284A79C3B38668286BC97EC7A07EDE3FC1.asc"),
    include_str!("../keys/node/74F12602B6F1C4E913FAA37AD3A89613643B6201.asc"),
    include_str!("../keys/node/77984A986EBC2AA786BC0F66B01FBB92821C587A.asc"),
    include_str!("../keys/node/7937DFD2AB06298B2293C3187D33FF9D0246406D.asc"),
    include_str!("../keys/node/890C08DB8579162FEE0DF9DB8BEAB4DFCF555EF4.asc"),
    include_str!("../keys/node/8FCCA13FEF1D0C2E91008E09770F7A9A5AE15600.asc"),
    include_str!("../keys/node/93C7E9E91B49E432C2F75674B0A78B0A6C481CF6.asc"),
    include_str!("../keys/node/94AE36675C464D64BAFA68DD7434390BDBE9B9C5.asc"),
    include_str!("../keys/node/9554F04D7259F04124DE6B476D5A82AC7E37093B.asc"),
    include_str!("../keys/node/A363A499291CBBC940DD62E41F10027AF002F8B0.asc"),
    include_str!("../keys/node/A48C2BEE680E841632CD4E44F07496B3EB3C1762.asc"),
    include_str!("../keys/node/B9AE9905FFD7803F25714661B63B535A4C206CA9.asc"),
    include_str!("../keys/node/B9E2F5981AA6E0CD28160D9FF13993A75599653C.asc"),
    include_str!("../keys/node/C0D6248439F1D5604AAFFB4021D900FFDB233756.asc"),
    include_str!("../keys/node/C4F0DFFF4E8C1A8236409D08E73BC641CC11F4C8.asc"),
    include_str!("../keys/node/C82FA3AE1CBEDC6BE46B9360C43CEC45C17AB93C.asc"),
    include_str!("../keys/node/CC68F5A3106FF448322E48ED27F5E38D5B0A215F.asc"),
    include_str!("../keys/node/DD792F5973C6DE52C432CBDAC77ABFA00DDBF2B7.asc"),
    include_str!("../keys/node/DD8F2338BAE7501E3DD5AC78C273792F7D83545D.asc"),
    include_str!("../keys/node/F97B429D4DB00B9643F6A4C645D265CD0412B8B5.asc"),
    include_str!("../keys/node/FD3A5288F042B6850C66B31F09FE44734EB7990E.asc"),
];

impl Keyring {
    /// The keys in `armored` (ASCII-armored public keys), for `name`. A key
    /// that cannot be read, or whose own signatures do not hold, is left out.
    pub fn from_armored(name: &str, armored: &[&str]) -> HostrixResult<Self> {
        let keys: Vec<SignedPublicKey> = armored
            .iter()
            .filter_map(|text| SignedPublicKey::from_armor_single(Cursor::new(text)).ok())
            .map(|(key, _)| key)
            .filter(|key| key.verify_bindings().is_ok())
            .collect();
        if keys.is_empty() {
            return Err(HostrixError::invalid(format!("no usable key for {name}")));
        }
        Ok(Keyring {
            name: name.to_owned(),
            keys: Arc::new(keys),
        })
    }

    /// The keys of the Node.js releasers.
    pub fn node() -> HostrixResult<Self> {
        Keyring::from_armored("Node.js", NODE_KEYS)
    }

    /// How many keys it holds.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether it holds no key.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Checks that `signature` (binary or armored, detached) signs `content`
    /// with one of the keys, or one of their sub-keys: the fingerprint of the
    /// key that signed.
    pub fn verify(&self, content: &[u8], signature: &[u8]) -> HostrixResult<String> {
        let refused = |why: String| {
            HostrixError::invalid(format!("the signature of {} is refused: {why}", self.name))
        };
        let signature = if signature.starts_with(b"-----BEGIN") {
            DetachedSignature::from_armor_single(Cursor::new(signature)).map(|(s, _)| s)
        } else {
            DetachedSignature::from_bytes(Cursor::new(signature))
        }
        .map_err(|e| refused(format!("it cannot be read ({e})")))?;
        for key in self.keys.iter() {
            if signature.verify(key, content).is_ok() {
                return Ok(key.fingerprint().to_string());
            }
            for sub in &key.public_subkeys {
                if signature.verify(sub, content).is_ok() {
                    return Ok(sub.fingerprint().to_string());
                }
            }
        }
        Err(refused(
            "none of the keys of its publishers signed it".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUMS: &[u8] = include_bytes!("../testdata/node-v22.12.0-SHASUMS256.txt");
    const SIG: &[u8] = include_bytes!("../testdata/node-v22.12.0-SHASUMS256.txt.sig");

    #[test]
    fn the_keys_of_the_node_releasers_are_read() {
        let keyring = Keyring::node().unwrap();
        assert!(keyring.len() >= 20, "{}", keyring.len());
    }

    #[test]
    fn a_real_list_signed_by_a_releaser_is_accepted() {
        let keyring = Keyring::node().unwrap();
        let signer = keyring.verify(SUMS, SIG).unwrap();
        assert_eq!(signer.len(), 40, "{signer}");
    }

    #[test]
    fn a_changed_list_or_a_foreign_key_is_refused() {
        let keyring = Keyring::node().unwrap();
        let mut changed = SUMS.to_vec();
        changed[0] = if changed[0] == b'0' { b'1' } else { b'0' };
        let error = keyring.verify(&changed, SIG).unwrap_err();
        assert!(error.to_string().contains("none of the keys"), "{error}");
        let garbage = keyring.verify(SUMS, b"not a signature").unwrap_err();
        assert!(garbage.to_string().contains("cannot be read"), "{garbage}");
        // Only the key of another releaser: refused.
        let one = Keyring::from_armored("Node.js", &NODE_KEYS[..1]).unwrap();
        let signer = keyring.verify(SUMS, SIG).unwrap();
        if !one.keys.iter().any(|k| {
            k.fingerprint().to_string() == signer
                || k.public_subkeys
                    .iter()
                    .any(|s| s.fingerprint().to_string() == signer)
        }) {
            assert!(one.verify(SUMS, SIG).is_err());
        }
    }
}
