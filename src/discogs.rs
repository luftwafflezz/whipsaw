//! Metadata from Discogs, which can only be searched by name.

use serde_json::Value;

use crate::config::Config;
use crate::http::Http;
use crate::metadata::{DiscMetadata, TrackMetadata};

pub const SEARCH_URL: &str = "https://api.discogs.com/database/search";

fn json(http: &dyn Http, url: &str, query: &[(&str, &str)]) -> Option<Value> {
    match http.get(url, query) {
        Ok(response) if response.status == 200 => serde_json::from_slice(&response.body).ok(),
        Ok(response) => {
            warning!("discogs: HTTP {}", response.status);
            None
        }
        Err(e) => {
            warning!("discogs: {e}");
            None
        }
    }
}

/// Look up the best match for a free-form search such as "artist - album".
pub fn search(http: &dyn Http, config: &Config, query: &str) -> Option<DiscMetadata> {
    if query.is_empty() {
        return None;
    }
    let Some(token) = config.credential("metadata:discogs", "token") else {
        warning!(
            "--search needs a Discogs token in the [metadata:discogs] section of the configuration file"
        );
        return None;
    };
    let found = json(http, SEARCH_URL, &[("q", query), ("type", "release"), ("token", &token)])?;
    let url = found["results"][0]["resource_url"].as_str()?;
    if !url.starts_with("https://api.discogs.com/") {
        return None;
    }
    Some(to_metadata(&json(http, url, &[("token", &token)])?))
}

fn texts(list: &Value, key: &str) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item[key].as_str())
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .collect()
}

fn to_metadata(release: &Value) -> DiscMetadata {
    let mut artist = texts(&release["artists"], "name").join(", ");
    if artist.is_empty() {
        artist = "Unknown Artist".to_string();
    }
    let title = release["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("Unknown Album");
    let mut metadata = DiscMetadata::basic(&artist, title);
    metadata.date = release["released"].as_str().filter(|d| !d.is_empty()).map(str::to_string);
    metadata.barcode = release["identifiers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"] == "Barcode")
        .find_map(|i| i["value"].as_str().filter(|v| !v.is_empty()))
        .map(str::to_string);
    metadata.catalog_numbers = texts(&release["labels"], "catno");
    for entry in release["tracklist"].as_array().into_iter().flatten() {
        // Headings and index tracks are listed too.
        if !matches!(entry["type_"].as_str(), None | Some("track")) {
            continue;
        }
        if let Some(title) = entry["title"].as_str().filter(|t| !t.is_empty()) {
            metadata.tracks.push(TrackMetadata {
                artist: artist.clone(),
                sort_name: artist.clone(),
                title: title.to_string(),
                ..TrackMetadata::default()
            });
        }
    }
    metadata
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::FakeHttp;

    const SEARCH: &str = "https://api.discogs.com/database/search?q=a%20-%20b&type=release&token=t";
    const RELEASE: &str = "https://api.discogs.com/releases/1";

    fn config() -> Config {
        Config::parse("x", "[metadata:discogs]\ntoken = t\n").unwrap()
    }

    #[test]
    fn finds_a_release() {
        let http = FakeHttp::new([
            (SEARCH.to_string(), 200, format!(r#"{{"results": [{{"resource_url": "{RELEASE}"}}]}}"#)),
            (
                format!("{RELEASE}?token=t"),
                200,
                r#"{"artists": [{"name": "Test Artist"}], "title": "Test Album", "released": "2001-02-03",
                    "identifiers": [{"type": "Matrix", "value": "x"}, {"type": "Barcode", "value": "123456789012"}],
                    "labels": [{"catno": "CAT-001"}],
                    "tracklist": [{"type_": "heading", "title": "Side A"}, {"type_": "track", "title": "Track One"},
                                  {"title": "Track Two"}]}"#
                    .to_string(),
            ),
        ]);
        let metadata = search(&http, &config(), "a - b").unwrap();
        assert_eq!(metadata.artist, "Test Artist");
        assert_eq!(metadata.title, "Test Album");
        assert_eq!(metadata.date.as_deref(), Some("2001-02-03"));
        assert_eq!(metadata.barcode.as_deref(), Some("123456789012"));
        assert_eq!(metadata.catalog_numbers, ["CAT-001"]);
        let titles: Vec<_> = metadata.tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["Track One", "Track Two"]);
    }

    #[test]
    fn finds_nothing() {
        let search_with =
            |status, body: &str| search(&FakeHttp::new([(SEARCH, status, body)]), &config(), "a - b");
        assert_eq!(search_with(200, r#"{"results": []}"#), None);
        assert_eq!(search_with(503, ""), None);
        assert_eq!(search_with(0, ""), None);
        assert_eq!(search_with(200, "not json"), None);
        // The token is only ever sent to Discogs.
        assert_eq!(search_with(200, r#"{"results": [{"resource_url": "https://evil.example/"}]}"#), None);
    }

    #[test]
    fn needs_a_query_and_a_token() {
        let http = FakeHttp::new([("", 200, "")]);
        assert_eq!(search(&http, &config(), ""), None);
        assert_eq!(search(&http, &Config::parse("x", "").unwrap(), "a - b"), None);
        assert!(http.requests.lock().unwrap().is_empty());
    }
}
