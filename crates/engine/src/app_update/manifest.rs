//! `latest.json`, which says what the newest version is, and its signature.

use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;

use super::{AppUpdate, UpdateError};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    /// Three numbers, as in "0.1.0".
    pub version: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub notes: String,
    /// The name of the zip in the release.
    pub asset: String,
    pub size: u64,
    /// In lower case.
    pub sha256: String,
}

impl From<Manifest> for AppUpdate {
    fn from(manifest: Manifest) -> AppUpdate {
        AppUpdate {
            version: manifest.version,
            notes: manifest.notes,
        }
    }
}

/// Reads a manifest only after its signature was found right. `key` and `signature` are the
/// contents of minisign's files, and `present` is the version that is running.
pub fn verify(
    manifest: &[u8],
    signature: &str,
    key: &str,
    present: &str,
) -> Result<Manifest, UpdateError> {
    let key = PublicKey::decode(key.trim()).map_err(|_| UpdateError::Key)?;
    let signature = Signature::decode(signature).map_err(|_| UpdateError::Signature)?;
    key.verify(manifest, &signature, false)
        .map_err(|_| UpdateError::Signature)?;

    let unreadable = UpdateError::Manifest("the description of the update cannot be read");
    let Ok(mut found) = serde_json::from_slice::<Manifest>(manifest) else {
        return Err(unreadable);
    };
    let (Some(new), Some(present)) = (numbers(&found.version), numbers(present)) else {
        return Err(unreadable);
    };
    if new <= present {
        return Err(UpdateError::NotNewer);
    }
    // Both become parts of an address or of a file name.
    found.sha256.make_ascii_lowercase();
    let hex = found.sha256.len() == 64 && found.sha256.bytes().all(|b| b.is_ascii_hexdigit());
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    if !hex || found.asset.is_empty() || !found.asset.bytes().all(plain) {
        return Err(unreadable);
    }
    Ok(found)
}

fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Option<Vec<u32>> = version.split('.').map(|part| part.parse().ok()).collect();
    parts?.try_into().ok()
}
