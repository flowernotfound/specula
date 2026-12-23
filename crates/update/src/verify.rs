//! Checks a downloaded file against a minisign signature.

use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use minisign_verify::{Error, PublicKey, Signature};

/// The public key that signs releases, in the format of a `minisign.pub` file.
pub const PUBLIC_KEY: &str = include_str!("../../../release/minisign.pub");

const CHUNK_BYTES: usize = 1 << 20;

#[derive(Debug)]
pub enum VerifyError {
    /// The file could not be read. The payload is the I/O error's message.
    Read(String),
    /// The public key is not a minisign public key. The payload is the parser's message.
    BadKey(String),
    /// The signature text is not a minisign signature of the supported kind. The payload is the
    /// parser's message.
    BadSignature(String),
    /// The signature was made by another key.
    OtherKey,
    /// The signature does not match the file.
    Mismatch,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::Read(message) => write!(f, "could not read the file: {message}"),
            VerifyError::BadKey(message) => write!(f, "the public key is unreadable: {message}"),
            VerifyError::BadSignature(message) => {
                write!(f, "the signature is unreadable: {message}")
            }
            VerifyError::OtherKey => write!(f, "the signature was made by another key"),
            VerifyError::Mismatch => write!(f, "the signature does not match the file"),
        }
    }
}

impl std::error::Error for VerifyError {}

/// Checks `file` against `signature` (the whole text of a `.minisig` file) with the release key.
pub fn verify(file: &Path, signature: &str) -> Result<(), VerifyError> {
    verify_with(PUBLIC_KEY, file, signature)
}

/// Like `verify`, with `public_key` in the format of a `minisign.pub` file. Only pre-hashed
/// Ed25519 signatures (what `minisign -S` writes by default) are accepted.
pub fn verify_with(public_key: &str, file: &Path, signature: &str) -> Result<(), VerifyError> {
    let key =
        PublicKey::decode(public_key).map_err(|error| VerifyError::BadKey(error.to_string()))?;
    let signature = Signature::decode(signature)
        .map_err(|error| VerifyError::BadSignature(error.to_string()))?;
    let mut verifier = key.verify_stream(&signature).map_err(classify)?;
    let mut file = File::open(file).map_err(|error| VerifyError::Read(error.to_string()))?;
    let mut chunk = vec![0u8; CHUNK_BYTES];
    loop {
        let read = file
            .read(&mut chunk)
            .map_err(|error| VerifyError::Read(error.to_string()))?;
        if read == 0 {
            break;
        }
        verifier.update(&chunk[..read]);
    }
    verifier.finalize().map_err(classify)
}

fn classify(error: Error) -> VerifyError {
    match error {
        Error::UnexpectedKeyId => VerifyError::OtherKey,
        Error::InvalidSignature => VerifyError::Mismatch,
        other => VerifyError::BadSignature(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL_SIGNATURE: &str =
        include_str!("../tests/fixtures/Specula-0.1.0-aarch64.dmg.minisig");
    const TEST_KEY: &str = include_str!("../tests/fixtures/test.pub");
    const OTHER_KEY: &str = include_str!("../tests/fixtures/other.pub");
    const SIGNATURE: &str = include_str!("../tests/fixtures/payload.txt.minisig");
    const OTHER_SIGNATURE: &str = include_str!("../tests/fixtures/payload.txt.other.minisig");
    const LEGACY_SIGNATURE: &str = include_str!("../tests/fixtures/payload.txt.legacy.minisig");

    fn payload() -> &'static Path {
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/payload.txt"
        ))
    }

    fn changed_copy(dir: &tempfile::TempDir) -> std::path::PathBuf {
        let mut bytes = std::fs::read(payload()).unwrap();
        bytes[0] ^= 1;
        let path = dir.path().join("payload.txt");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    // Summary: `PUBLIC_KEY` is the key that signed v0.1.0: a signature of that release is read as
    // made by this key, so only the file differs.
    #[test]
    fn the_embedded_key_is_the_key_of_the_real_release() {
        // Act: Check a file that the real signature does not cover, with the embedded key and with
        // another key.
        let with_release_key = verify(payload(), REAL_SIGNATURE);
        let with_other_key = verify_with(TEST_KEY, payload(), REAL_SIGNATURE);

        // Assert: The embedded key accepts the key ID and fails on the content only; another key
        // fails on the key ID.
        assert!(
            matches!(with_release_key, Err(VerifyError::Mismatch)),
            "{with_release_key:?}"
        );
        assert!(
            matches!(with_other_key, Err(VerifyError::OtherKey)),
            "{with_other_key:?}"
        );
    }

    // Summary: `verify_with` accepts a file with its own signature.
    #[test]
    fn a_file_with_its_signature_passes() {
        // Act & Assert: The payload and its signature from the throw-away key.
        assert!(verify_with(TEST_KEY, payload(), SIGNATURE).is_ok());
    }

    // Summary: A file that differs by one byte, a signature from another key, a damaged signature
    // text, a legacy signature and a missing file are all rejected.
    #[test]
    fn everything_else_is_rejected() {
        // Arrange: A copy of the payload with the first byte changed.
        let dir = tempfile::TempDir::new().unwrap();
        let changed = changed_copy(&dir);

        // Act & Assert: One changed byte.
        let result = verify_with(TEST_KEY, &changed, SIGNATURE);
        assert!(matches!(result, Err(VerifyError::Mismatch)), "{result:?}");

        // Act & Assert: A signature made by another key.
        let result = verify_with(TEST_KEY, payload(), OTHER_SIGNATURE);
        assert!(matches!(result, Err(VerifyError::OtherKey)), "{result:?}");

        // Act & Assert: A key that is not the signer's.
        let result = verify_with(OTHER_KEY, payload(), SIGNATURE);
        assert!(matches!(result, Err(VerifyError::OtherKey)), "{result:?}");

        // Act & Assert: A changed trusted comment, which the global signature covers.
        let result = verify_with(
            TEST_KEY,
            payload(),
            &SIGNATURE.replace("trusted comment: test fixture", "trusted comment: other"),
        );
        assert!(matches!(result, Err(VerifyError::Mismatch)), "{result:?}");

        // Act & Assert: Damaged signature texts.
        for text in [
            "",
            "garbage",
            "a\nb\nc\nd",
            SIGNATURE
                .lines()
                .take(2)
                .collect::<Vec<_>>()
                .join("\n")
                .as_str(),
        ] {
            let result = verify_with(TEST_KEY, payload(), text);
            assert!(
                matches!(result, Err(VerifyError::BadSignature(_))),
                "{text:?}: {result:?}"
            );
        }

        // Act & Assert: A legacy (not pre-hashed) signature.
        let result = verify_with(TEST_KEY, payload(), LEGACY_SIGNATURE);
        assert!(
            matches!(result, Err(VerifyError::BadSignature(_))),
            "{result:?}"
        );

        // Act & Assert: A damaged key and a missing file.
        let result = verify_with("garbage", payload(), SIGNATURE);
        assert!(matches!(result, Err(VerifyError::BadKey(_))), "{result:?}");
        let result = verify_with(TEST_KEY, &dir.path().join("missing"), SIGNATURE);
        assert!(matches!(result, Err(VerifyError::Read(_))), "{result:?}");
    }

    // Summary: A file longer than one read chunk is verified over all of it.
    #[test]
    fn a_file_longer_than_a_chunk_is_read_to_the_end() {
        // Arrange: A file of more than two chunks, whose signature is not the payload's.
        let dir = tempfile::TempDir::new().unwrap();
        let big = dir.path().join("big");
        std::fs::write(&big, vec![7u8; CHUNK_BYTES * 2 + 5]).unwrap();

        // Act: Verify it against the payload's signature.
        let result = verify_with(TEST_KEY, &big, SIGNATURE);

        // Assert: It reads through and reports a mismatch, not a read error.
        assert!(matches!(result, Err(VerifyError::Mismatch)), "{result:?}");
    }
}
