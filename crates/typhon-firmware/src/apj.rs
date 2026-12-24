//! `.apj` firmware files: JSON holding a base64-encoded, zlib-compressed image.

use crate::http::{Cached, Client, DownloadProgress};
use crate::manifest::{Firmware, Format};
use crate::{CancelToken, Error, Result};
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// Largest firmware file that is read.
pub const MAX_FILE: u64 = 96 * 1024 * 1024;
/// Largest decompressed internal or external flash image.
pub const MAX_IMAGE: u64 = 64 * 1024 * 1024;

/// A firmware file whose images have been unpacked and whose sizes have been checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apj {
    pub board_id: u32,
    pub board_revision: Option<u32>,
    /// Board name, such as "CubeOrange".
    pub summary: Option<String>,
    pub description: Option<String>,
    pub version: Option<String>,
    /// Start of the git commit the firmware was built from.
    pub git_identity: Option<String>,
    /// Image for internal flash. May be empty when everything lives in external flash.
    pub image: Vec<u8>,
    /// Image for external flash, empty when unused.
    pub extf_image: Vec<u8>,
    /// Internal flash available to firmware on the board it was built for.
    pub image_maxsize: Option<u64>,
    /// Whether the file says it carries a secure-boot signature.
    pub signed: bool,
}

#[derive(Deserialize)]
struct Raw {
    magic: Option<String>,
    board_id: Option<u32>,
    board_revision: Option<u32>,
    summary: Option<String>,
    description: Option<String>,
    version: Option<String>,
    git_identity: Option<String>,
    image: Option<String>,
    image_size: Option<u64>,
    image_maxsize: Option<u64>,
    extf_image: Option<String>,
    extf_image_size: Option<u64>,
    #[serde(default)]
    signed_firmware: bool,
}

fn unpack(what: &'static str, encoded: &str, declared: Option<u64>) -> Result<Vec<u8>> {
    if declared.is_some_and(|n| n > MAX_IMAGE) {
        return Err(Error::TooLarge {
            what: what.into(),
            limit: MAX_IMAGE,
        });
    }
    // One byte past the declared size is enough to notice an image that is too long.
    let limit = declared.unwrap_or(MAX_IMAGE);
    let base64 = base64::read::DecoderReader::new(encoded.as_bytes(), &STANDARD);
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(base64)
        .take(limit + 1)
        .read_to_end(&mut out)
        .map_err(|e| Error::parse(what, e))?;
    let actual = out.len() as u64;
    match declared {
        Some(expected) if expected != actual => Err(Error::SizeMismatch {
            what: what.into(),
            expected,
            actual,
        }),
        None if actual > MAX_IMAGE => Err(Error::TooLarge {
            what: what.into(),
            limit: MAX_IMAGE,
        }),
        _ => Ok(out),
    }
}

impl Apj {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "firmware file";
        let raw: Raw = serde_json::from_slice(bytes).map_err(|e| Error::parse(WHAT, e))?;
        if let Some(magic) = raw
            .magic
            .as_deref()
            .filter(|m| !matches!(*m, "APJFWv1" | "PX4FWv1"))
        {
            return Err(Error::parse(WHAT, format!("unknown format {magic:?}")));
        }
        let board_id = raw
            .board_id
            .ok_or_else(|| Error::parse(WHAT, "no board_id"))?;
        let image = unpack(
            "firmware image",
            raw.image.as_deref().unwrap_or_default(),
            raw.image_size,
        )
        .or_else(|e| {
            if raw.image.is_none() && raw.image_size == Some(0) {
                Ok(Vec::new())
            } else {
                Err(e)
            }
        })?;
        let extf_image = match &raw.extf_image {
            Some(encoded) => unpack("external flash image", encoded, raw.extf_image_size)?,
            None if raw.extf_image_size.unwrap_or(0) > 0 => {
                return Err(Error::parse(WHAT, "external flash image is missing"));
            }
            None => Vec::new(),
        };
        if image.is_empty() && extf_image.is_empty() {
            return Err(Error::parse(WHAT, "it contains no firmware"));
        }
        if let Some(max) = raw
            .image_maxsize
            .filter(|&m| m > 0 && (image.len() as u64) > m)
        {
            return Err(Error::TooLarge {
                what: "firmware image".into(),
                limit: max,
            });
        }
        Ok(Self {
            board_id,
            board_revision: raw.board_revision,
            summary: raw.summary,
            description: raw.description,
            version: raw.version,
            git_identity: raw.git_identity.filter(|s| !s.is_empty()),
            image,
            extf_image,
            image_maxsize: raw.image_maxsize,
            signed: raw.signed_firmware,
        })
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE {
            return Err(Error::TooLarge {
                what: "firmware file".into(),
                limit: MAX_FILE,
            });
        }
        Self::parse(&bytes)
    }

    /// Check this file against what the manifest published for it.
    ///
    /// ArduPilot publishes no cryptographic checksum. What can be compared is the image size, the board
    /// and the git commit; the zlib checksum inside the file catches damage in transit.
    pub fn check_against(&self, firmware: &Firmware) -> Result<()> {
        if let Some(expected) = firmware.image_size {
            let actual = self.image.len() as u64;
            if expected != actual {
                return Err(Error::SizeMismatch {
                    what: "firmware image".into(),
                    expected,
                    actual,
                });
            }
        }
        if let Some(expected) = firmware.board_id.filter(|&id| id != self.board_id) {
            return Err(Error::Mismatch {
                what: "board id",
                expected: expected.to_string(),
                actual: self.board_id.to_string(),
            });
        }
        if let Some(git) = &self.git_identity {
            let n = git.len().min(firmware.git_sha.len());
            if !firmware.git_sha.is_empty()
                && git.as_bytes()[..n] != firmware.git_sha.as_bytes()[..n]
            {
                return Err(Error::Mismatch {
                    what: "git commit",
                    expected: firmware.git_sha.clone(),
                    actual: git.clone(),
                });
            }
        }
        Ok(())
    }

    /// Download a firmware from the manifest and verify it. A copy already in the cache is used if the
    /// server says it is unchanged or cannot be reached; [`Cached`] tells which.
    pub fn download(
        client: &Client,
        firmware: &Firmware,
        progress: DownloadProgress,
        cancel: &CancelToken,
    ) -> Result<(Self, Cached)> {
        if !matches!(firmware.format, Format::Apj | Format::Px4) {
            return Err(Error::parse(
                "firmware",
                format!("{} files cannot be uploaded", firmware.format),
            ));
        }
        let cached = client.fetch(&firmware.url, Duration::ZERO, MAX_FILE, progress, cancel)?;
        let checked =
            Self::open(&cached.path).and_then(|apj| apj.check_against(firmware).map(|()| apj));
        match checked {
            Ok(apj) => Ok((apj, cached)),
            Err(e) => {
                client.forget(&firmware.url);
                Err(e)
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::Engine;
    use std::io::Write;

    pub(crate) fn pack(data: &[u8]) -> String {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(data).unwrap();
        STANDARD.encode(z.finish().unwrap())
    }

    fn json(image: &[u8], size: u64) -> serde_json::Value {
        serde_json::json!({"magic": "APJFWv1", "board_id": 140, "board_revision": 0, "summary": "CubeOrange",
            "git_identity": "d9c5097c", "image": pack(image), "image_size": size,
            "extf_image": pack(b""), "extf_image_size": 0, "image_maxsize": 1_966_080})
    }

    fn parse(v: &serde_json::Value) -> Result<Apj> {
        Apj::parse(v.to_string().as_bytes())
    }

    #[test]
    fn parses_and_checks_sizes() {
        let apj = parse(&json(b"12345678", 8)).unwrap();
        assert_eq!(
            (apj.board_id, apj.image.as_slice(), apj.extf_image.len()),
            (140, &b"12345678"[..], 0)
        );
        for wrong in [7, 9, 0] {
            assert!(
                matches!(
                    parse(&json(b"12345678", wrong)),
                    Err(Error::SizeMismatch { .. })
                ),
                "{wrong}"
            );
        }
        assert!(matches!(
            parse(&json(b"12345678", u64::MAX)),
            Err(Error::TooLarge { .. })
        ));
    }

    #[test]
    fn external_flash() {
        let mut v = json(b"", 0);
        assert!(parse(&v).is_err(), "nothing to flash");
        v["extf_image"] = pack(b"external").into();
        assert!(parse(&v).is_err());
        v["extf_image_size"] = 8.into();
        assert_eq!(parse(&v).unwrap().extf_image, b"external");
        v.as_object_mut().unwrap().remove("extf_image");
        assert!(parse(&v).is_err());
    }

    #[test]
    fn decompression_is_bounded() {
        // 80 MB of zeros packs into a small file; the declared size stops it early.
        let bomb = vec![0u8; 80 << 20];
        assert!(matches!(
            parse(&json(&bomb, 1000)),
            Err(Error::SizeMismatch { actual: 1001, .. })
        ));
        let mut v = json(&bomb, 0);
        v.as_object_mut().unwrap().remove("image_size");
        assert!(matches!(parse(&v), Err(Error::TooLarge { .. })));
    }

    #[test]
    fn hostile_files() {
        for text in [
            "",
            "[]",
            "{}",
            "{\"board_id\":-1}",
            "{\"board_id\":9,\"image\":\"%%%\",\"image_size\":4}",
        ] {
            assert!(Apj::parse(text.as_bytes()).is_err(), "{text}");
        }
        let mut v = json(b"12345678", 8);
        v["magic"] = "ZIP".into();
        assert!(parse(&v).is_err());
        let mut v = json(b"12345678", 8);
        let cut = v["image"].as_str().unwrap()[..8].to_string();
        v["image"] = cut.into();
        assert!(parse(&v).is_err());
    }
}
