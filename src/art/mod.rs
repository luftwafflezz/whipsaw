//! Cover art: finding it, cleaning it up and saving it.

mod image;
mod providers;

use std::path::{Path, PathBuf};

pub use self::image::{normalize, Picture};
use crate::config::Config;
use crate::error::{Error, Result};
use crate::http::Http;
use crate::metadata::DiscMetadata;

/// Fetch cover art for a release, asking each configured source in turn.
/// Also returns the name of the source that had it.
pub fn fetch(http: &dyn Http, config: &Config, metadata: &DiscMetadata) -> Result<Option<(Picture, String)>> {
    for name in config.art_chain()? {
        let found = match providers::fetch(&name, http, config, metadata) {
            Ok(found) => found,
            Err(e) => {
                warning!("{name}: {e}, trying next provider");
                continue;
            }
        };
        let Some(data) = found else { continue };
        let picture = match normalize(&data, config.art_max_dimension(), &config.art_format()) {
            Ok(picture) => picture,
            Err(e) => {
                warning!("{name}: fetched data is not a usable image ({e}), trying next provider");
                continue;
            }
        };
        info!("cover art found via {name}");
        return Ok(Some((picture, name)));
    }
    Ok(None)
}

/// Save the picture as `cover.jpg` or `cover.png`. A complete file appears at
/// once or not at all.
pub fn save(picture: &Picture, directory: &Path) -> Result<PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let path = directory.join(format!("cover.{}", picture.extension()));
    let fail = |e: std::io::Error| Error::failed(format!("{}: {e}", path.display()));
    let mut file =
        tempfile::Builder::new().prefix(".cover.").suffix(".tmp").tempfile_in(directory).map_err(fail)?;
    file.write_all(&picture.data).map_err(fail)?;
    file.as_file().set_permissions(std::fs::Permissions::from_mode(0o644)).map_err(fail)?;
    file.persist(&path).map_err(|e| fail(e.error))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::FakeHttp;

    const COVER: &[u8] = include_bytes!("../../tests/fixtures/76df3287-6cda-33eb-8e9a-044b5e15ffdd.jpg");
    const RELEASE: &str = "https://coverartarchive.org/release/r-1/front-1200";
    const GROUP: &str = "https://coverartarchive.org/release-group/g-1/front-1200";

    fn metadata() -> DiscMetadata {
        DiscMetadata {
            mbid: Some("r-1".into()),
            mbid_release_group: Some("g-1".into()),
            ..DiscMetadata::default()
        }
    }

    #[test]
    fn takes_the_first_usable_picture() {
        let config = Config::parse("x", "").unwrap();
        let junk: &[u8] = b"junk";
        for (status, body, source) in
            [(200, COVER, "caa_release"), (200, junk, "caa_release_group"), (0, junk, "caa_release_group")]
        {
            let http = FakeHttp::new([(RELEASE, status, body), (GROUP, 200, COVER)]);
            let (picture, found) = fetch(&http, &config, &metadata()).unwrap().unwrap();
            assert_eq!(found, source);
            assert_eq!((picture.width, picture.height), (494, 500));
        }
        let http = FakeHttp::new([("", 200, "")]);
        assert!(fetch(&http, &config, &metadata()).unwrap().is_none());
    }

    #[test]
    fn saves_only_the_picture() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let picture = normalize(COVER, 1200, "jpeg").unwrap();
        let path = save(&picture, directory.path()).unwrap();
        assert_eq!(path, directory.path().join("cover.jpg"));
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o644);
        assert_eq!(std::fs::read(&path).unwrap(), picture.data);
    }
}
