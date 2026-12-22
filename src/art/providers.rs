use serde_json::Value;

use crate::config::Config;
use crate::discogs;
use crate::http::Http;
use crate::metadata::DiscMetadata;

const ITUNES_URL: &str = "https://itunes.apple.com/search";
const FANART_URL: &str = "https://webservice.fanart.tv/v3/music/albums";
const LASTFM_URL: &str = "https://ws.audioscrobbler.com/2.0/";

/// `Ok(None)`: this source has nothing. `Err`: it couldn't answer right now.
type Found = Result<Option<Vec<u8>>, String>;

/// Ask one source, by its name in the configuration file.
pub fn fetch(name: &str, http: &dyn Http, config: &Config, metadata: &DiscMetadata) -> Found {
    match name {
        "caa_release" => archive(http, config, "release", metadata.mbid.as_deref()),
        "caa_release_group" => archive(http, config, "release-group", metadata.mbid_release_group.as_deref()),
        "itunes" => itunes(http, metadata),
        "fanarttv" => fanarttv(http, config, metadata),
        "discogs" => discogs(http, config, metadata),
        "lastfm" => lastfm(http, config, metadata),
        _ => {
            warning!("unknown cover art provider '{name}' in config, skipping");
            Ok(None)
        }
    }
}

fn page(http: &dyn Http, url: &str, query: &[(&str, &str)]) -> Found {
    let response = http.get(url, query)?;
    match response.status {
        200 => Ok(Some(response.body).filter(|body| !body.is_empty())),
        status if status >= 500 => Err(format!("HTTP {status}")),
        status => {
            debug!("{url}: HTTP {status}, no result");
            Ok(None)
        }
    }
}

fn json(http: &dyn Http, url: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    let body = page(http, url, query)?;
    Ok(body.and_then(|body| serde_json::from_slice(&body).ok()).unwrap_or(Value::Null))
}

fn image(http: &dyn Http, url: Option<&str>) -> Found {
    match url.filter(|url| !url.is_empty()) {
        Some(url) => page(http, url, &[]),
        None => Ok(None),
    }
}

/// The Cover Art Archive, which goes by MusicBrainz ID.
fn archive(http: &dyn Http, config: &Config, kind: &str, id: Option<&str>) -> Found {
    let Some(id) = id else { return Ok(None) };
    // It has thumbnails of these sizes; take the one to shrink least from.
    let size = match config.art_max_dimension() {
        0 => "",
        1..=250 => "-250",
        251..=500 => "-500",
        501..=1200 => "-1200",
        _ => "",
    };
    page(http, &format!("https://coverartarchive.org/{kind}/{id}/front{size}"), &[])
}

fn itunes(http: &dyn Http, metadata: &DiscMetadata) -> Found {
    if metadata.artist.is_empty() || metadata.release_title.is_empty() {
        return Ok(None);
    }
    let term = format!("{} {}", metadata.artist, metadata.release_title);
    let found = json(http, ITUNES_URL, &[("term", &term), ("entity", "album"), ("limit", "5")])?;
    let url = found["results"][0]["artworkUrl100"].as_str().map(|u| u.replace("100x100bb", "1200x1200bb"));
    image(http, url.as_deref())
}

fn fanarttv(http: &dyn Http, config: &Config, metadata: &DiscMetadata) -> Found {
    let (Some(key), Some(id)) = (config.credential("art:fanarttv", "api_key"), &metadata.mbid_release_group)
    else {
        return Ok(None);
    };
    let found = json(http, &format!("{FANART_URL}/{id}"), &[("api_key", &key)])?;
    image(http, found["albums"][id]["albumcover"][0]["url"].as_str())
}

fn discogs(http: &dyn Http, config: &Config, metadata: &DiscMetadata) -> Found {
    let Some(token) = config.credential("art:discogs", "token") else { return Ok(None) };
    let search =
        match (metadata.barcode.as_deref().filter(|b| !b.is_empty()), metadata.catalog_numbers.first()) {
            (Some(barcode), _) => ("barcode", barcode),
            (None, Some(number)) => ("catno", number.as_str()),
            (None, None) => return Ok(None),
        };
    let found = json(http, discogs::SEARCH_URL, &[search, ("type", "release"), ("token", &token)])?;
    let first = &found["results"][0];
    let cover = first["cover_image"].as_str().filter(|u| !u.is_empty());
    image(http, cover.or(first["thumb"].as_str()))
}

fn lastfm(http: &dyn Http, config: &Config, metadata: &DiscMetadata) -> Found {
    // Its terms restrict what the images may be used for, so having a key
    // isn't enough: this one has to be switched on.
    let enabled = config.get_bool("art:lastfm", "enabled").map_err(|e| e.to_string())? == Some(true);
    let Some(key) = config.credential("art:lastfm", "api_key").filter(|_| enabled) else { return Ok(None) };
    if metadata.artist.is_empty() || metadata.release_title.is_empty() {
        return Ok(None);
    }
    let query = [
        ("method", "album.getinfo"),
        ("artist", metadata.artist.as_str()),
        ("album", metadata.release_title.as_str()),
        ("api_key", key.as_str()),
        ("format", "json"),
    ];
    let found = json(http, LASTFM_URL, &query)?;
    let images = found["album"]["image"].as_array().cloned().unwrap_or_default();
    let url = ["mega", "extralarge", "large", "medium", "small"].iter().find_map(|size| {
        images.iter().find(|i| i["size"] == *size)?["#text"].as_str().filter(|url| !url.is_empty())
    });
    image(http, url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::FakeHttp;

    fn config(text: &str) -> Config {
        Config::parse("x", text).unwrap()
    }

    fn named() -> DiscMetadata {
        DiscMetadata::basic("A", "T")
    }

    fn requests(http: &FakeHttp) -> Vec<String> {
        http.requests.lock().unwrap().clone()
    }

    #[test]
    fn cover_art_archive() {
        let metadata = DiscMetadata { mbid: Some("abc".into()), ..named() };
        let url = "https://coverartarchive.org/release/abc/front-1200";
        let get =
            |status| fetch("caa_release", &FakeHttp::new([(url, status, "img")]), &config(""), &metadata);
        assert_eq!(get(200), Ok(Some(b"img".to_vec())));
        assert_eq!(get(404), Ok(None));
        assert!(get(503).is_err());
        assert!(get(0).is_err());

        let http = FakeHttp::new([("", 200, "")]);
        assert_eq!(fetch("caa_release_group", &http, &config(""), &metadata), Ok(None));
        assert!(requests(&http).is_empty());
        // Only a few sizes exist.
        fetch("caa_release", &http, &config("[cover_art]\nmax_dimension = 800\n"), &metadata).unwrap();
        assert_eq!(requests(&http), [url]);
    }

    #[test]
    fn itunes_asks_for_a_large_image() {
        let http = FakeHttp::new([
            (
                "https://itunes.apple.com/search?term=A%20T&entity=album&limit=5",
                200,
                r#"{"results": [{"artworkUrl100": "https://x/100x100bb.jpg"}]}"#,
            ),
            ("https://x/1200x1200bb.jpg", 200, "img"),
        ]);
        assert_eq!(fetch("itunes", &http, &config(""), &named()), Ok(Some(b"img".to_vec())));
        assert_eq!(fetch("itunes", &http, &config(""), &DiscMetadata::default()), Ok(None));
    }

    #[test]
    fn fanarttv_needs_a_key() {
        let metadata = DiscMetadata { mbid_release_group: Some("rg-1".into()), ..named() };
        let http = FakeHttp::new([
            (
                "https://webservice.fanart.tv/v3/music/albums/rg-1?api_key=k",
                200,
                r#"{"albums": {"rg-1": {"albumcover": [{"url": "https://x/cover.jpg"}]}}}"#,
            ),
            ("https://x/cover.jpg", 200, "img"),
        ]);
        assert_eq!(fetch("fanarttv", &http, &config(""), &metadata), Ok(None));
        assert!(requests(&http).is_empty());
        let config = config("[art:fanarttv]\napi_key = k\n");
        assert_eq!(fetch("fanarttv", &http, &config, &metadata), Ok(Some(b"img".to_vec())));
        assert_eq!(fetch("fanarttv", &http, &config, &named()), Ok(None));
    }

    #[test]
    fn discogs_searches_by_barcode_then_catalog_number() {
        let http = FakeHttp::new([
            (
                "https://api.discogs.com/database/search?barcode=123&type=release&token=t",
                200,
                r#"{"results": [{"cover_image": "https://x/cover.jpg"}]}"#,
            ),
            ("https://x/cover.jpg", 200, "img"),
        ]);
        let config = config("[art:discogs]\ntoken = t\n");
        let numbered = DiscMetadata { catalog_numbers: vec!["CAT-1".into()], ..named() };
        let barcoded = DiscMetadata { barcode: Some("123".into()), ..numbered.clone() };
        assert_eq!(fetch("discogs", &http, &config, &barcoded), Ok(Some(b"img".to_vec())));
        assert_eq!(fetch("discogs", &http, &config, &numbered), Ok(None));
        assert!(requests(&http).last().unwrap().contains("catno=CAT-1"));
        assert_eq!(fetch("discogs", &http, &config, &named()), Ok(None));
    }

    #[test]
    fn lastfm_is_opt_in_and_takes_the_largest_image() {
        let http = FakeHttp::new([
            (
                "https://ws.audioscrobbler.com/2.0/?method=album.getinfo&artist=A&album=T&api_key=k&format=json",
                200,
                r##"{"album": {"image": [{"size": "small", "#text": "https://x/s.jpg"},
                     {"size": "large", "#text": "https://x/l.jpg"}, {"size": "mega", "#text": ""}]}}"##,
            ),
            ("https://x/l.jpg", 200, "img"),
        ]);
        let get = |text: &str| fetch("lastfm", &http, &config(text), &named());
        assert_eq!(get("[art:lastfm]\napi_key = k\n"), Ok(None));
        assert_eq!(get("[art:lastfm]\nenabled = true\n"), Ok(None));
        assert!(requests(&http).is_empty());
        assert_eq!(get("[art:lastfm]\nenabled = true\napi_key = k\n"), Ok(Some(b"img".to_vec())));
    }

    #[test]
    fn unknown_names_are_skipped() {
        assert_eq!(fetch("nope", &FakeHttp::new([("", 200, "")]), &config(""), &named()), Ok(None));
    }
}
