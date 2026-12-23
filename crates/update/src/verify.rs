//! Checks a downloaded file against a minisign signature.

use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use minisign_verify::{Error, PublicKey, Signature};

use crate::{PLATFORM, Version};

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
    /// The signature was made for another release or platform than the expected one.
    WrongRelease { expected: String, found: String },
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
            VerifyError::WrongRelease { expected, found } => write!(
                f,
                "the signature is for \"{found}\", not for \"{expected}\""
            ),
        }
    }
}

impl std::error::Error for VerifyError {}

/// The trusted comment that the release script writes for `version` on `PLATFORM`.
fn trusted_comment(version: Version) -> String {
    format!("specula {version} {PLATFORM}")
}

/// Checks `file` against `signature` (the whole text of a `.minisig` file) with the release key,
/// and that the signature's trusted comment names `version` on `PLATFORM`.
pub fn verify(file: &Path, signature: &str, version: Version) -> Result<(), VerifyError> {
    verify_with(PUBLIC_KEY, file, signature, &trusted_comment(version))
}

/// Like `verify`, with `public_key` in the format of a `minisign.pub` file and the exact trusted
/// comment the signature must carry. Only pre-hashed Ed25519 signatures (what `minisign -S` writes
/// by default) are accepted.
pub fn verify_with(
    public_key: &str,
    file: &Path,
    signature: &str,
    trusted_comment: &str,
) -> Result<(), VerifyError> {
    verify_in_chunks(public_key, file, signature, trusted_comment, CHUNK_BYTES)
}

fn verify_in_chunks(
    public_key: &str,
    file: &Path,
    signature: &str,
    trusted_comment: &str,
    chunk_bytes: usize,
) -> Result<(), VerifyError> {
    let key =
        PublicKey::decode(public_key).map_err(|error| VerifyError::BadKey(error.to_string()))?;
    let signature = Signature::decode(signature)
        .map_err(|error| VerifyError::BadSignature(error.to_string()))?;
    if signature.trusted_comment() != trusted_comment {
        return Err(VerifyError::WrongRelease {
            expected: trusted_comment.to_owned(),
            found: signature.trusted_comment().to_owned(),
        });
    }
    let mut verifier = key.verify_stream(&signature).map_err(classify)?;
    let mut file = File::open(file).map_err(|error| VerifyError::Read(error.to_string()))?;
    let mut chunk = vec![0u8; chunk_bytes];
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
    const FIXTURE_COMMENT: &str = "test fixture";
    const LEGACY_SIGNATURE: &str = include_str!("../tests/fixtures/payload.txt.legacy.minisig");

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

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
        let with_release_key = verify(payload(), REAL_SIGNATURE, version("0.1.0"));
        let with_other_key = verify_with(
            TEST_KEY,
            payload(),
            REAL_SIGNATURE,
            "specula 0.1.0 darwin-aarch64",
        );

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
        assert!(verify_with(TEST_KEY, payload(), SIGNATURE, FIXTURE_COMMENT).is_ok());
    }

    // Summary: A file that differs by one byte, a signature or a public key of another key, a
    // changed trusted comment, a damaged signature text, a legacy signature, a damaged public key
    // and a missing file are all rejected, each with its own error.
    #[test]
    fn everything_else_is_rejected() {
        // Arrange: A copy of the payload with the first byte changed.
        let dir = tempfile::TempDir::new().unwrap();
        let changed = changed_copy(&dir);

        // Act & Assert: One changed byte.
        let result = verify_with(TEST_KEY, &changed, SIGNATURE, FIXTURE_COMMENT);
        assert!(matches!(result, Err(VerifyError::Mismatch)), "{result:?}");

        // Act & Assert: A signature made by another key.
        let result = verify_with(TEST_KEY, payload(), OTHER_SIGNATURE, FIXTURE_COMMENT);
        assert!(matches!(result, Err(VerifyError::OtherKey)), "{result:?}");

        // Act & Assert: A key that is not the signer's.
        let result = verify_with(OTHER_KEY, payload(), SIGNATURE, FIXTURE_COMMENT);
        assert!(matches!(result, Err(VerifyError::OtherKey)), "{result:?}");

        // Act & Assert: A changed trusted comment that is the expected one, which the global
        // signature covers.
        let result = verify_with(
            TEST_KEY,
            payload(),
            &SIGNATURE.replace("trusted comment: test fixture", "trusted comment: other"),
            "other",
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
            let result = verify_with(TEST_KEY, payload(), text, FIXTURE_COMMENT);
            assert!(
                matches!(result, Err(VerifyError::BadSignature(_))),
                "{text:?}: {result:?}"
            );
        }

        // Act & Assert: A legacy (not pre-hashed) signature.
        let result = verify_with(TEST_KEY, payload(), LEGACY_SIGNATURE, FIXTURE_COMMENT);
        assert!(
            matches!(result, Err(VerifyError::BadSignature(_))),
            "{result:?}"
        );

        // Act & Assert: A damaged key and a missing file.
        let result = verify_with("garbage", payload(), SIGNATURE, FIXTURE_COMMENT);
        assert!(matches!(result, Err(VerifyError::BadKey(_))), "{result:?}");
        let result = verify_with(
            TEST_KEY,
            &dir.path().join("missing"),
            SIGNATURE,
            FIXTURE_COMMENT,
        );
        assert!(matches!(result, Err(VerifyError::Read(_))), "{result:?}");
    }

    // Summary: A valid signature is accepted only for the release and platform in its trusted
    // comment.
    #[test]
    fn a_signature_of_another_release_or_platform_is_rejected() {
        // Act: Check the real v0.1.0 signature as the signature of 0.1.0 and of 0.2.0, and the
        // throw-away one as the signature of other trusted comments.
        let same_release = verify(payload(), REAL_SIGNATURE, version("0.1.0"));
        let newer_release = verify(payload(), REAL_SIGNATURE, version("0.2.0"));
        let other_platform = verify_with(
            TEST_KEY,
            payload(),
            SIGNATURE,
            "specula 0.1.0 darwin-x86_64",
        );
        let prefix_only = verify_with(TEST_KEY, payload(), SIGNATURE, "test");

        // Assert: The matching comment gets as far as the content, which the real signature does
        // not cover; every other comment is a wrong release naming both comments.
        assert!(
            matches!(same_release, Err(VerifyError::Mismatch)),
            "{same_release:?}"
        );
        assert!(
            matches!(
                &newer_release,
                Err(VerifyError::WrongRelease { expected, found })
                    if expected == "specula 0.2.0 darwin-aarch64"
                        && found == "specula 0.1.0 darwin-aarch64"
            ),
            "{newer_release:?}"
        );
        assert!(
            matches!(
                &other_platform,
                Err(VerifyError::WrongRelease { found, .. }) if found == FIXTURE_COMMENT
            ),
            "{other_platform:?}"
        );
        assert!(
            matches!(prefix_only, Err(VerifyError::WrongRelease { .. })),
            "{prefix_only:?}"
        );
    }

    // Summary: A file that spans several read chunks is verified over all of its bytes.
    #[test]
    fn a_file_over_several_chunks_is_read_to_the_end() {
        // Arrange: The payload, and a copy whose last byte differs.
        let dir = tempfile::TempDir::new().unwrap();
        let mut bytes = std::fs::read(payload()).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        let changed_last = dir.path().join("changed-last");
        std::fs::write(&changed_last, bytes).unwrap();

        // Act: Verify each in chunks of 5 bytes, so that the payload takes several reads.
        let whole = verify_in_chunks(TEST_KEY, payload(), SIGNATURE, FIXTURE_COMMENT, 5);
        let changed = verify_in_chunks(TEST_KEY, &changed_last, SIGNATURE, FIXTURE_COMMENT, 5);

        // Assert: The payload passes, and the change in the last chunk is a mismatch.
        assert!(whole.is_ok(), "{whole:?}");
        assert!(matches!(changed, Err(VerifyError::Mismatch)), "{changed:?}");
    }
}
