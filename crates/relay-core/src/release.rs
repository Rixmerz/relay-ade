//! Which release asset an update may install, and whether a download of it
//! is whole. The updater offers a release only once its asset for this
//! platform is fully uploaded, and touches the installed app only after the
//! downloaded file matches the size (and digest, when the release gives one)
//! GitHub reports for it.

use serde_json::Value;

/// One downloadable build of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub tag: String,
    pub url: String,
    /// Bytes, as GitHub reports them.
    pub size: u64,
    /// Lowercase hex SHA-256, when the release lists a digest.
    pub sha256: Option<String>,
}

/// The release's tag and its asset whose name ends with `suffix`. `Err`
/// carries the tag when the release has no usable asset for this platform:
/// none at all, one still uploading (CI attaches files one by one), or one
/// that is empty.
pub fn pick_asset(release: &Value, suffix: &str) -> Result<Asset, Option<String>> {
    let tag = release["tag_name"].as_str().ok_or(None)?.to_string();
    let found = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| {
            a["browser_download_url"]
                .as_str()
                .is_some_and(|u| u.ends_with(suffix))
        });
    let Some(a) = found else {
        return Err(Some(tag));
    };
    // `state` is "uploaded" once the file is complete; older replies omit it.
    let uploaded = a["state"].as_str().is_none_or(|s| s == "uploaded");
    let size = a["size"].as_u64().unwrap_or(0);
    if !uploaded || size == 0 {
        return Err(Some(tag));
    }
    let sha256 = a["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(str::to_ascii_lowercase);
    Ok(Asset {
        tag,
        url: a["browser_download_url"]
            .as_str()
            .unwrap_or_default()
            .into(),
        size,
        sha256,
    })
}

/// Whether a downloaded file is the asset: its length and its SHA-256. A
/// release without a digest, or a machine that cannot compute one (`sha256`
/// is `None`), is refused: the file would be installed unchecked.
pub fn check_download(asset: &Asset, len: u64, sha256: Option<&str>) -> Result<(), String> {
    if len != asset.size {
        return Err(format!(
            "the download of {} is incomplete ({len} of {} bytes); nothing was changed",
            asset.tag, asset.size
        ));
    }
    let Some(want) = asset.sha256.as_deref() else {
        return Err(format!(
            "{} has no published checksum to verify it with; nothing was changed",
            asset.tag
        ));
    };
    let Some(got) = sha256 else {
        return Err(format!(
            "neither sha256sum nor shasum runs here, so {} cannot be verified; nothing was changed",
            asset.tag
        ));
    };
    if !want.eq_ignore_ascii_case(got.trim()) {
        return Err(format!(
            "the download of {} does not match its published checksum; nothing was changed",
            asset.tag
        ));
    }
    Ok(())
}

/// The hex digest at the start of `sha256sum` or `shasum -a 256` output.
pub fn parse_sha256_output(out: &str) -> Option<String> {
    let hex = out.split_whitespace().next()?;
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| hex.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DMG: &str = "-arm64-macos.dmg";
    const SHA: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    #[test]
    fn picks_this_platforms_uploaded_asset() {
        let v = json!({"tag_name": "v0.3.0", "assets": [
            {"browser_download_url": "https://x/relay-v0.3.0-x86_64-linux.tar.gz", "state": "uploaded", "size": 10},
            {"browser_download_url": "https://x/relay-v0.3.0-arm64-macos.dmg", "state": "uploaded", "size": 42,
             "digest": format!("sha256:{}", SHA.to_uppercase())}
        ]});
        let a = pick_asset(&v, DMG).unwrap();
        assert_eq!(a.tag, "v0.3.0");
        assert!(a.url.ends_with(DMG));
        assert_eq!(a.size, 42);
        assert_eq!(a.sha256.as_deref(), Some(SHA));
    }

    #[test]
    fn a_release_still_being_built_is_not_offered() {
        let none = json!({"tag_name": "v0.3.0", "assets": []});
        assert_eq!(pick_asset(&none, DMG), Err(Some("v0.3.0".into())));
        let other = json!({"tag_name": "v0.3.0", "assets": [
            {"browser_download_url": "https://x/relay-v0.3.0-x86_64-linux.tar.gz", "state": "uploaded", "size": 10}
        ]});
        assert!(
            pick_asset(&other, DMG).is_err(),
            "only the Linux build is up"
        );
        let uploading = json!({"tag_name": "v0.3.0", "assets": [
            {"browser_download_url": "https://x/relay-v0.3.0-arm64-macos.dmg", "state": "open", "size": 42}
        ]});
        assert!(pick_asset(&uploading, DMG).is_err());
        let empty = json!({"tag_name": "v0.3.0", "assets": [
            {"browser_download_url": "https://x/relay-v0.3.0-arm64-macos.dmg", "state": "uploaded", "size": 0}
        ]});
        assert!(pick_asset(&empty, DMG).is_err());
        assert_eq!(pick_asset(&json!({}), DMG), Err(None));
    }

    #[test]
    fn a_download_must_match_size_and_digest() {
        let mut a = Asset {
            tag: "v0.3.0".into(),
            url: "u".into(),
            size: 42,
            sha256: Some(SHA.into()),
        };
        assert!(check_download(&a, 42, Some(SHA)).is_ok());
        assert!(check_download(&a, 41, Some(SHA)).is_err(), "truncated");
        assert!(check_download(&a, 42, Some(&"0".repeat(64))).is_err());
        // Nothing is installed unchecked: no tool to hash with, no digest.
        assert!(check_download(&a, 42, None).is_err());
        a.sha256 = None;
        assert!(check_download(&a, 42, Some(SHA)).is_err());
    }

    #[test]
    fn reads_the_digest_from_either_tool() {
        let line = format!("{SHA}  /tmp/relay.dmg\n");
        assert_eq!(parse_sha256_output(&line).as_deref(), Some(SHA));
        assert_eq!(parse_sha256_output("shasum: no such file"), None);
        assert_eq!(parse_sha256_output(""), None);
    }
}
