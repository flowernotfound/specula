//! Reads the release manifest `latest.json`, compares versions, and keeps the marker of an
//! installed update (independent of GPUI).

use std::fmt;

use serde_json::Value;

mod install;
mod marker;
mod verify;

pub use install::{InstallError, can_install_into, install};
pub use marker::{Updated, read_updated_marker, updated_marker_path, write_updated_marker};
pub use verify::{PUBLIC_KEY, VerifyError, verify, verify_with};

pub const MANIFEST_URL: &str =
    "https://github.com/flowernotfound/specula/releases/latest/download/latest.json";
pub const PLATFORM: &str = "darwin-aarch64";

/// A version of the form `MAJOR.MINOR.PATCH`, ordered as numbers.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    /// Reads exactly three dot-separated numbers. A surrounding space, a `v` prefix, a
    /// pre-release suffix and a missing part give `None`.
    pub fn parse(text: &str) -> Option<Version> {
        let mut parts = text.split('.').map(|part| {
            let digits = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
            digits.then(|| part.parse::<u64>().ok()).flatten()
        });
        let version = Version {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Release {
    pub version: Version,
    pub notes_url: String,
    pub download_url: String,
    pub signature: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ManifestError {
    /// The body is not valid JSON. The payload is the parser's message.
    Json(String),
    /// The field is absent, or has the wrong type: not a string, or for `platforms` not an object.
    MissingField(&'static str),
    /// The URL field does not start with `https://`. The payload is the field name.
    NotHttps(&'static str),
    /// The `version` field is not of the form `MAJOR.MINOR.PATCH`. The payload is its text.
    BadVersion(String),
    /// The manifest has no entry for `PLATFORM`.
    NoPlatform,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Json(message) => write!(f, "the manifest is not valid JSON: {message}"),
            ManifestError::MissingField(field) => {
                write!(f, "the manifest has no \"{field}\" field")
            }
            ManifestError::NotHttps(field) => {
                write!(f, "the manifest \"{field}\" is not an https:// URL")
            }
            ManifestError::BadVersion(text) => {
                write!(f, "the manifest has an unreadable version \"{text}\"")
            }
            ManifestError::NoPlatform => write!(f, "the manifest has no entry for {PLATFORM}"),
        }
    }
}

impl std::error::Error for ManifestError {}

fn string_field(object: &Value, field: &'static str) -> Result<String, ManifestError> {
    object
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(ManifestError::MissingField(field))
}

fn https_field(object: &Value, field: &'static str) -> Result<String, ManifestError> {
    let url = string_field(object, field)?;
    url.starts_with("https://")
        .then_some(url)
        .ok_or(ManifestError::NotHttps(field))
}

/// Builds the `Release` for `PLATFORM` from the body of `latest.json`.
pub fn parse_manifest(json: &[u8]) -> Result<Release, ManifestError> {
    let manifest: Value =
        serde_json::from_slice(json).map_err(|error| ManifestError::Json(error.to_string()))?;
    let version_text = string_field(&manifest, "version")?;
    let version = Version::parse(&version_text).ok_or(ManifestError::BadVersion(version_text))?;
    let notes_url = https_field(&manifest, "notes_url")?;
    let platforms = manifest
        .get("platforms")
        .filter(|platforms| platforms.is_object())
        .ok_or(ManifestError::MissingField("platforms"))?;
    let platform = platforms.get(PLATFORM).ok_or(ManifestError::NoPlatform)?;
    Ok(Release {
        version,
        notes_url,
        download_url: https_field(platform, "url")?,
        signature: string_field(platform, "signature")?,
    })
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Check {
    UpToDate,
    Available(Release),
}

/// `Available` only when `latest` is newer than `current`.
pub fn compare(current: Version, latest: Release) -> Check {
    if latest.version > current {
        Check::Available(latest)
    } else {
        Check::UpToDate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL_MANIFEST: &[u8] = include_bytes!("../tests/fixtures/latest.json");

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn manifest(version: &str, platform: &str) -> String {
        format!(
            r#"{{"version":"{version}","notes_url":"https://example.test/notes","platforms":{{"{platform}":{{"url":"https://example.test/a.dmg","signature":"sig"}}}}}}"#
        )
    }

    fn release(text: &str) -> Release {
        Release {
            version: version(text),
            notes_url: "notes".to_owned(),
            download_url: "download".to_owned(),
            signature: "signature".to_owned(),
        }
    }

    // Summary: `Version::parse` reads only `MAJOR.MINOR.PATCH` and rejects everything else.
    #[test]
    fn parse_reads_only_three_numbers() {
        // Act & Assert: A plain version is read and shown back unchanged.
        assert_eq!(version("1.2.3").to_string(), "1.2.3");
        assert_eq!(version("0.10.0").to_string(), "0.10.0");

        // Act & Assert: Anything else is `None`.
        for text in [
            "v1.2.3",
            "1.2",
            "1.2.3-rc1",
            "",
            " 1.2.3",
            "1.2.3 ",
            "1.2.3.4",
            "1.2.x",
            "1..3",
            "+1.2.3",
            "-1.2.3",
            "1.2.3\n",
            "99999999999999999999.0.0",
        ] {
            assert_eq!(Version::parse(text), None, "{text:?}");
        }
    }

    // Summary: Versions are compared as numbers, not as text.
    #[test]
    fn versions_compare_as_numbers() {
        // Act & Assert: A longer number is greater even when it sorts first as text.
        assert!(version("0.10.0") > version("0.9.0"));
        assert!(version("1.0.0") > version("0.99.99"));
        assert!(version("0.0.10") > version("0.0.9"));
        assert!(version("1.2.3") == version("1.2.3"));
    }

    // Summary: The real `latest.json` of the first release becomes a `Release`.
    #[test]
    fn parse_manifest_reads_the_real_manifest() {
        // Act: Parse the manifest that the release job wrote for v0.1.0.
        let release = parse_manifest(REAL_MANIFEST).unwrap();

        // Assert: Every field comes from the entry of the platform.
        assert_eq!(release.version, version("0.1.0"));
        assert_eq!(
            release.notes_url,
            "https://github.com/flowernotfound/specula/releases/tag/v0.1.0"
        );
        assert_eq!(
            release.download_url,
            "https://github.com/flowernotfound/specula/releases/download/v0.1.0/Specula-0.1.0-aarch64.dmg"
        );
        assert!(release.signature.starts_with(
            "untrusted comment: signature from minisign secret key\nRUTUkeXJJz/8fxs9"
        ));
        assert!(release.signature.ends_with("\n"));
    }

    // Summary: `parse_manifest` returns the matching error for each defect of the manifest.
    #[test]
    fn parse_manifest_reports_each_defect() {
        // Arrange: Build manifests that each lack one thing.
        let no_notes = r#"{"version":"1.0.0","platforms":{}}"#;
        let no_platforms = r#"{"version":"1.0.0","notes_url":"https://n.test"}"#;
        let no_url = r#"{"version":"1.0.0","notes_url":"https://n.test","platforms":{"darwin-aarch64":{"signature":"s"}}}"#;
        let no_signature = r#"{"version":"1.0.0","notes_url":"https://n.test","platforms":{"darwin-aarch64":{"url":"https://u.test"}}}"#;
        let no_version = r#"{"notes_url":"https://n.test","platforms":{}}"#;

        // Act & Assert: Each manifest gives its own error.
        assert_eq!(
            parse_manifest(no_version.as_bytes()),
            Err(ManifestError::MissingField("version"))
        );
        assert_eq!(
            parse_manifest(no_notes.as_bytes()),
            Err(ManifestError::MissingField("notes_url"))
        );
        assert_eq!(
            parse_manifest(no_platforms.as_bytes()),
            Err(ManifestError::MissingField("platforms"))
        );
        assert_eq!(
            parse_manifest(no_url.as_bytes()),
            Err(ManifestError::MissingField("url"))
        );
        assert_eq!(
            parse_manifest(no_signature.as_bytes()),
            Err(ManifestError::MissingField("signature"))
        );
        assert_eq!(
            parse_manifest(manifest("1.0.0", "linux-x86_64").as_bytes()),
            Err(ManifestError::NoPlatform)
        );
        assert_eq!(
            parse_manifest(manifest("v1.0.0", PLATFORM).as_bytes()),
            Err(ManifestError::BadVersion("v1.0.0".to_owned()))
        );
        assert!(matches!(
            parse_manifest(b"<html>"),
            Err(ManifestError::Json(_))
        ));
        assert!(matches!(parse_manifest(b""), Err(ManifestError::Json(_))));
    }

    // Summary: `parse_manifest` accepts only `https://` URLs for the notes and the download.
    #[test]
    fn parse_manifest_requires_https_urls() {
        // Arrange: Build a manifest from a notes URL and a download URL.
        let with_urls = |notes: &str, url: &str| {
            format!(
                r#"{{"version":"1.0.0","notes_url":"{notes}","platforms":{{"darwin-aarch64":{{"url":"{url}","signature":"s"}}}}}}"#
            )
        };
        let https = "https://example.test/x";

        // Act & Assert: Other schemes are rejected for each field.
        for bad in [
            "http://example.test/x",
            "file:///Applications/Calculator.app",
            "x-custom-scheme://run",
            "HTTPS://example.test/x",
            " https://example.test/x",
            "",
        ] {
            assert_eq!(
                parse_manifest(with_urls(bad, https).as_bytes()),
                Err(ManifestError::NotHttps("notes_url")),
                "{bad:?}"
            );
            assert_eq!(
                parse_manifest(with_urls(https, bad).as_bytes()),
                Err(ManifestError::NotHttps("url")),
                "{bad:?}"
            );
        }

        // Act & Assert: An `https://` URL is accepted.
        assert!(parse_manifest(with_urls(https, https).as_bytes()).is_ok());
    }

    // Summary: A release is available only when it is newer than the current version.
    #[test]
    fn compare_marks_only_newer_releases_as_available() {
        // Act & Assert: Newer is available, same and older are up to date.
        assert_eq!(
            compare(version("0.0.9"), release("0.1.0")),
            Check::Available(release("0.1.0"))
        );
        assert_eq!(compare(version("0.1.0"), release("0.1.0")), Check::UpToDate);
        assert_eq!(compare(version("0.2.0"), release("0.1.0")), Check::UpToDate);
        assert_eq!(
            compare(version("0.9.0"), release("0.10.0")),
            Check::Available(release("0.10.0"))
        );
    }
}
