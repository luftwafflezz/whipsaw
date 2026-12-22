//! Metadata from MusicBrainz.

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::http::Http;
use crate::metadata::{DiscMetadata, TrackMetadata};

const PERFORMANCE: &str = "a3005666-a872-32c3-ad06-98af558e99b0";
const COMPOSER: &str = "d59d99ea-23d4-4a80-b066-edca32ee158f";
/// Instruments, vocals and unspecified performers.
const PERFORMERS: [&str; 3] = [
    "59054b12-01ac-43ee-a618-285fd397e461",
    "0fdbe3c6-7700-4a31-ae54-b53f06ae1cfa",
    "628a9658-f54c-4142-b0c0-95f031b544da",
];

const DISC_INCLUDES: &str = "artists+recordings+release-groups";
const RELEASE_INCLUDES: &str = "artists+artist-credits+recordings+discids+labels+recording-level-rels+\
                                work-rels+release-groups+work-level-rels+artist-rels";
const ATTEMPTS: u32 = 4;

pub struct MusicBrainz<'a> {
    pub http: &'a dyn Http,
    /// `scheme://host` of the server.
    pub server: String,
    /// Save every response to a JSON file in the current directory.
    pub record: bool,
}

/// Turn a MusicBrainz XML document into JSON: `<x-list>` becomes an array,
/// text-only elements become strings, the rest becomes objects.
fn parse_xml(xml: &str) -> std::result::Result<Value, String> {
    struct Node {
        name: String,
        attributes: Map<String, Value>,
        children: Vec<(String, Value)>,
        text: String,
    }

    fn open(start: &BytesStart<'_>) -> std::result::Result<Node, String> {
        let mut attributes = Map::new();
        for attribute in start.attributes() {
            let attribute = attribute.map_err(|e| e.to_string())?;
            let key = attribute.key.local_name().as_ref().to_string();
            let value = attribute
                .normalized_value(quick_xml::XmlVersion::Explicit1_0)
                .map_err(|e| e.to_string())?
                .into_owned();
            attributes.insert(key, value.into());
        }
        let name = start.local_name().as_ref().to_string();
        Ok(Node { name, attributes, children: Vec::new(), text: String::new() })
    }

    fn close(node: Node) -> (String, Value) {
        let Node { name, mut attributes, children, text } = node;
        if name == "artist-credit" {
            // Names alternate with the text that joins them.
            let mut credit = Vec::new();
            for (_, mut child) in children {
                let join = child.as_object_mut().and_then(|c| c.shift_remove("joinphrase"));
                credit.push(child);
                credit.extend(join);
            }
            return (name, credit.into());
        }
        if name == "relation-list" {
            let kind = attributes.get("target-type").and_then(Value::as_str).unwrap_or_default();
            return (format!("{kind}-{name}"), children.into_iter().map(|(_, v)| v).collect());
        }
        if name.ends_with("-list") {
            return (name, children.into_iter().map(|(_, v)| v).collect());
        }
        if children.is_empty() && (!text.is_empty() || attributes.is_empty()) {
            return (name, text.into());
        }
        attributes.extend(children);
        (name, attributes.into())
    }

    let mut reader = Reader::from_str(xml);
    let mut stack =
        vec![Node { name: String::new(), attributes: Map::new(), children: Vec::new(), text: String::new() }];
    loop {
        let event = reader.read_event().map_err(|e| e.to_string())?;
        let finished = match event {
            Event::Start(start) => {
                stack.push(open(&start)?);
                None
            }
            Event::Empty(start) => Some(close(open(&start)?)),
            Event::End(_) => stack.pop().map(close),
            Event::Text(text) => {
                stack.last_mut().ok_or("unbalanced XML")?.text.push_str(&text.xml10_content());
                None
            }
            Event::GeneralRef(reference) => {
                let resolved = match reference.resolve_char_ref().map_err(|e| e.to_string())? {
                    Some(c) => c.to_string(),
                    None => quick_xml::escape::resolve_predefined_entity(&reference.xml10_content())
                        .unwrap_or_default()
                        .to_string(),
                };
                stack.last_mut().ok_or("unbalanced XML")?.text.push_str(&resolved);
                None
            }
            Event::Eof => break,
            _ => None,
        };
        if let Some(child) = finished {
            stack.last_mut().ok_or("unbalanced XML")?.children.push(child);
        }
    }
    let root = stack.pop().filter(|_| stack.is_empty()).ok_or("truncated XML")?;
    let document = root.children.into_iter().next().ok_or("empty document")?;
    Ok(document.1)
}

fn text(value: &Value) -> Option<String> {
    value.as_str().filter(|t| !t.is_empty()).map(str::to_string)
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

/// Join a credit's names, or whatever `part` picks, with its join phrases.
fn credit(credit: &Value, part: impl Fn(&Value) -> Option<&str>) -> String {
    list(credit).filter_map(|item| item.as_str().or_else(|| part(item))).collect()
}

fn credit_name(value: &Value) -> String {
    credit(value, |item| item["name"].as_str().or(item["artist"]["name"].as_str()))
}

fn credit_sort_name(value: &Value) -> String {
    credit(value, |item| item["artist"]["sort-name"].as_str())
}

fn credit_ids(value: &Value) -> Vec<String> {
    list(value).filter_map(|item| text(&item["artist"]["id"])).collect()
}

fn sorted(items: impl Iterator<Item = String>) -> Vec<String> {
    items.collect::<std::collections::BTreeSet<_>>().into_iter().collect()
}

fn track_metadata(track: &Value) -> TrackMetadata {
    let recording = &track["recording"];
    let artists =
        if track["artist-credit"].is_array() { &track["artist-credit"] } else { &recording["artist-credit"] };
    let works: Vec<&Value> = list(&recording["work-relation-list"])
        .filter(|r| r["type-id"] == PERFORMANCE)
        .map(|r| &r["work"])
        .collect();
    let title = text(&track["title"]).or(text(&recording["title"])).unwrap_or_default();
    let duration = recording["length"].as_str().and_then(|l| l.parse().ok()).filter(|&l| l > 0);
    if duration.is_none() {
        warning!("track '{title}' does not have duration");
    }
    TrackMetadata {
        artist: credit_name(artists),
        sort_name: credit_sort_name(artists),
        title,
        duration,
        mbid: text(&track["id"]),
        mbid_recording: text(&recording["id"]),
        mbid_artists: credit_ids(artists),
        mbid_works: sorted(works.iter().filter_map(|w| text(&w["id"]))),
        composers: sorted(
            works
                .iter()
                .flat_map(|w| list(&w["artist-relation-list"]))
                .filter(|r| r["type-id"] == COMPOSER)
                .filter_map(|r| text(&r["artist"]["name"])),
        ),
        performers: sorted(
            list(&recording["artist-relation-list"])
                .filter(|r| PERFORMERS.iter().any(|id| r["type-id"] == *id))
                .filter_map(|r| text(&r["artist"]["name"])),
        ),
    }
}

/// Metadata of the disc of `release` that has the given disc ID, or of its
/// first disc.
pub fn release_metadata(
    release: &Value,
    disc_id: Option<&str>,
    country: Option<&str>,
) -> Option<DiscMetadata> {
    let id = text(&release["id"])?;
    if let (Some(wanted), Some(actual)) = (country, release["country"].as_str()) {
        if wanted != actual {
            warning!("'{id}' was not released in {wanted}");
            return None;
        }
    }
    let title = text(&release["title"]).unwrap_or_default();
    let artists = &release["artist-credit"];
    let artist = credit_name(artists);
    let date = text(&release["date"]);
    if date.is_none() {
        warning!("release with ID '{id}' ({artist} - {title}) does not have a date");
    }
    let mut countries: Vec<String> =
        list(&release["release-event-list"]).filter_map(|e| text(&e["area"]["name"])).collect();
    if !release["release-event-list"].is_array() {
        countries.extend(text(&release["country"]));
    }
    let mut catalog_numbers = Vec::new();
    for number in list(&release["label-info-list"]).filter_map(|l| text(&l["catalog-number"])) {
        if !catalog_numbers.contains(&number) {
            catalog_numbers.push(number);
        }
    }
    let disambiguation = text(&release["disambiguation"]);

    let mediums: Vec<&Value> = list(&release["medium-list"]).collect();
    let medium = match disc_id {
        Some(wanted) => mediums.iter().find(|m| list(&m["disc-list"]).any(|d| d["id"] == wanted)),
        None => mediums.first(),
    };
    let Some(medium) = medium else {
        warning!("release '{id}' has no matching disc");
        return None;
    };
    let disc_number = medium["position"].as_str().and_then(|p| p.parse().ok()).unwrap_or(1);
    let medium_title = text(&medium["title"]);
    let mut release_title = title.clone();
    if let Some(comment) = &disambiguation {
        release_title.push_str(&format!(" ({comment})"));
    }
    if mediums.len() > 1 {
        release_title.push_str(&format!(" (Disc {disc_number} of {})", mediums.len()));
    }
    if let Some(title) = &medium_title {
        release_title.push_str(&format!(": {title}"));
    }
    let tracks: Vec<_> = list(&medium["track-list"]).map(track_metadata).collect();

    Some(DiscMetadata {
        artist,
        sort_name: credit_sort_name(artists),
        title,
        release_title,
        disambiguation,
        release_type: text(&release["release-group"]["type"]),
        date,
        medium_title,
        disc_number: Some(disc_number),
        disc_total: Some(mediums.len()),
        countries,
        catalog_numbers,
        barcode: text(&release["barcode"]),
        url: Some(format!("https://musicbrainz.org/release/{id}")),
        mbid: Some(id),
        mbid_release_group: text(&release["release-group"]["id"]),
        mbid_artists: credit_ids(artists),
        duration: tracks.iter().map(|t| t.duration).sum::<Option<i64>>().unwrap_or(0),
        tracks,
    })
}

impl MusicBrainz<'_> {
    /// Request an entity; `None` when MusicBrainz doesn't have it.
    fn request(&self, entity: &str, id: &str, includes: &str) -> Result<Option<Value>> {
        let url = format!("{}/ws/2/{entity}/{id}?inc={includes}", self.server);
        let mut problem = String::new();
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                warning!("MusicBrainz: {problem}, trying again");
                std::thread::sleep(std::time::Duration::from_secs(if cfg!(test) { 0 } else { 5 }));
            }
            let response = self
                .http
                .get(&url, &[])
                .map_err(|e| Error::failed(format!("MusicBrainz: network error: {e}")))?;
            match response.status {
                200 => {
                    return parse_xml(&String::from_utf8_lossy(&response.body))
                        .map(Some)
                        .map_err(|e| Error::failed(format!("MusicBrainz sent a bad response: {e}")))
                }
                400 | 404 => return Ok(None),
                status => problem = format!("HTTP {status}"),
            }
        }
        Err(Error::failed(format!("MusicBrainz: {problem}")))
    }

    fn save(&self, kind: &str, id: &str, response: &Value) -> Result<()> {
        if self.record {
            let name = format!("whipsaw.{kind}.{id}.json");
            std::fs::write(&name, response.to_string())?;
            info!("wrote {kind} {id} to {name}");
        }
        Ok(())
    }

    /// Look up a release by its ID.
    pub fn release(
        &self,
        id: &str,
        disc_id: Option<&str>,
        country: Option<&str>,
    ) -> Result<Option<DiscMetadata>> {
        let Some(response) = self.request("release", id, RELEASE_INCLUDES)? else { return Ok(None) };
        self.save("release", id, &response)?;
        Ok(release_metadata(&response["release"], disc_id, country))
    }

    /// Look up all releases of a disc.
    pub fn releases_of_disc(&self, disc_id: &str, country: Option<&str>) -> Result<Vec<DiscMetadata>> {
        let Some(response) = self.request("discid", disc_id, DISC_INCLUDES)? else { return Ok(Vec::new()) };
        self.save("releases", disc_id, &response)?;
        // Discs that only have a stub, without a release, count as unknown.
        let mut releases = Vec::new();
        for release in list(&response["disc"]["release-list"]) {
            let id = release["id"].as_str().unwrap_or_default();
            releases.extend(self.release(id, Some(disc_id), country)?);
        }
        Ok(releases)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::FakeHttp;

    fn fixture(id: &str, disc_id: Option<&str>) -> DiscMetadata {
        let path = format!("{}/tests/fixtures/whipsaw.release.{id}.json", env!("CARGO_MANIFEST_DIR"));
        let response: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        release_metadata(&response["release"], disc_id, None).unwrap()
    }

    #[test]
    fn release_without_date() {
        let klf = fixture("c56ff16e-1d81-47de-926f-ba22891bd2bd", Some("b.yqPuCBdsV5hrzDvYrw52iK_jE-"));
        assert_eq!(klf.date, None);
        assert_eq!(klf.tracks[0].title, "Brownsville Turnaround");
    }

    #[test]
    fn composers_and_performers() {
        let disc = fixture("410f99f8-a876-3416-bd8e-42233a00a477", Some("bIOeHwHT0aZJiENIYjAmoNxCPuA-"));
        assert_eq!(disc.tracks[0].composers, ["Hal Fredericks", "Michael Kamen"]);
        assert_eq!(disc.tracks[0].performers, ["Lenny Kravitz", "Slash"]);
    }

    #[test]
    fn various_artists() {
        let disc = fixture("a76714e0-32b1-4ed4-b28e-f86d99642193", Some("f7XO36a7n1LCCskkCiulReWbwZA-"));
        assert_eq!(disc.artist, "Various Artists");
        assert_eq!(disc.date.as_deref(), Some("2001-10-15"));
        assert_eq!(disc.mbid_artists, ["89ad4ac3-39f7-470e-963a-56509c546377"]);
        assert_eq!(disc.tracks.len(), 18);
        let track = &disc.tracks[15];
        assert_eq!(track.artist, "Tom Jones & Stereophonics");
        assert_eq!(track.sort_name, "Jones, Tom & Stereophonics");
        assert_eq!(
            track.mbid_artists,
            ["57c6f649-6cde-48a7-8114-2a200247601a", "0bfba3d3-6a04-4779-bb0a-df07df5b0558"]
        );
    }

    #[test]
    fn joined_artists() {
        let disc = fixture("e32ae79a-336e-4d33-945c-8c5e8206dbd3", Some("xAq8L4ELMW14.6wI6tt7QAcxiDI-"));
        assert_eq!(disc.artist, "Isobel Campbell & Mark Lanegan");
        assert_eq!(disc.sort_name, "Campbell, Isobel & Lanegan, Mark");
        assert_eq!(disc.tracks.len(), 12);
        assert_eq!(disc.tracks[11].artist, "Isobel Campbell & Mark Lanegan");

        let disc = fixture("61c6fd9b-18f8-4a45-963a-ba3c5d990cae", Some("u0aKVpO.59JBy6eQRX2vYcoqQZ0-"));
        assert_eq!(disc.artist, "Mala");
        assert_eq!(disc.tracks[5].artist, "Mala feat. Dreiser & Sexto Sentido");
        assert_eq!(disc.tracks[5].mbid_artists.len(), 3);

        let disc = fixture("f484a9fc-db21-4106-9408-bcd105c90047", Some("X2c2IQ5vUy5x6Jh7Xi_DGHtA1X8-"));
        assert_eq!(disc.artist, "Nena & Kim Wilde");
        assert_eq!(disc.tracks.len(), 4);
        assert_eq!(disc.tracks[0].mbid.as_deref(), Some("1cc96e78-28ed-3820-b0b6-614c35b121ac"));
        assert_eq!(disc.tracks[1].mbid_recording.as_deref(), Some("5f19758e-7421-4c71-a599-9a9575d8e1b0"));
    }

    #[test]
    fn unknown_artist() {
        let disc = fixture("8478d4da-0cda-4e46-ae8c-1eeacfa5cf37", Some("RhrwgVb0hZNkabQCw1dZIhdbMFg-"));
        assert_eq!(disc.artist, "CunninLynguists");
        assert_eq!(disc.tracks.len(), 30);
        assert_eq!(disc.tracks[7].artist, "???");
        assert_eq!(disc.tracks[7].sort_name, "[unknown]");
        assert_eq!(disc.tracks[8].artist, "CunninLynguists feat. Tonedeff");
    }

    #[test]
    fn release_group_without_type() {
        let disc = fixture("d8e6153a-2c47-4804-9d73-0aac1081c3b1", Some("xu338_M8WukSRi0J.KTlDoflB8Y-"));
        assert_eq!(disc.release_type, None);
    }

    #[test]
    fn everything_else() {
        let disc = fixture("6109ceed-7e21-490b-b5ad-3a66b4e4cfbb", Some("cHW1Uutl_kyWNaLJsLmTGTe4rnE-"));
        assert_eq!(disc.release_title, "The Other Side");
        assert_eq!(disc.release_type.as_deref(), Some("Album"));
        assert_eq!(disc.date.as_deref(), Some("2015"));
        assert_eq!(disc.catalog_numbers, ["[none]"]);
        assert_eq!(disc.barcode.as_deref(), Some("700261430249"));
        assert_eq!(disc.mbid_release_group.as_deref(), Some("99850b41-a06e-4fb8-992c-75c191a77803"));
        assert_eq!(
            disc.url.as_deref(),
            Some("https://musicbrainz.org/release/6109ceed-7e21-490b-b5ad-3a66b4e4cfbb")
        );
        assert_eq!(disc.tracks.len(), 16);
        assert_eq!(disc.tracks[0].title, "Waiting for the Hurricane");
        assert_eq!(disc.tracks[0].duration, Some(176320));
    }

    const RELEASE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<metadata xmlns="http://musicbrainz.org/ns/mmd-2.0#"><release id="r-1"><title>Rock &amp; Roll&#x2019;s</title>
<artist-credit><name-credit joinphrase=" &amp; "><artist id="a-1" type="Person"><name>One</name><sort-name>One, X</sort-name></artist></name-credit>
<name-credit><name>Deux</name><artist id="a-2"><name>Two</name><sort-name>Two</sort-name></artist></name-credit></artist-credit>
<release-group type="Album" type-id="t" id="rg-1"><title>x</title><primary-type id="p">Album</primary-type></release-group>
<date>1999</date><country>US</country>
<release-event-list count="1"><release-event><date>1999</date><area id="x"><name>United States</name></area></release-event></release-event-list>
<label-info-list count="2"><label-info><catalog-number>C1</catalog-number></label-info><label-info><catalog-number>C1</catalog-number></label-info></label-info-list>
<medium-list count="2"><medium><position>1</position><disc-list count="0"/><track-list count="0"/></medium>
<medium><title>Live</title><position>2</position><disc-list count="1"><disc id="disc-1"><sectors>1</sectors></disc></disc-list>
<track-list count="1" offset="0"><track id="t-1"><position>1</position><recording id="rec-1"><title>Song</title><length>1000</length>
<artist-credit><name-credit><artist id="a-1"><name>One</name><sort-name>One, X</sort-name></artist></name-credit></artist-credit>
<relation-list target-type="work"><relation type="performance" type-id="a3005666-a872-32c3-ad06-98af558e99b0"><target>w-1</target><work id="w-1"><title>Song</title>
<relation-list target-type="artist"><relation type="composer" type-id="d59d99ea-23d4-4a80-b066-edca32ee158f"><artist id="a-3"><name>Writer</name></artist></relation></relation-list></work></relation></relation-list>
</recording></track></track-list></medium></medium-list></release></metadata>"#;

    fn server() -> (String, String) {
        (
            format!("http://mb/ws/2/discid/disc-1?inc={DISC_INCLUDES}"),
            format!("http://mb/ws/2/release/r-1?inc={RELEASE_INCLUDES}"),
        )
    }

    fn look(http: &FakeHttp, country: Option<&str>) -> Result<Vec<DiscMetadata>> {
        MusicBrainz { http, server: "http://mb".into(), record: false }.releases_of_disc("disc-1", country)
    }

    #[test]
    fn looks_up_a_disc() {
        let (disc, release) = server();
        let found =
            "<metadata><disc id=\"disc-1\"><release-list count=\"1\"><release id=\"r-1\"><title>x</title>\
                     </release></release-list></disc></metadata>";
        let http = FakeHttp::new([(disc, 200, found), (release, 200, RELEASE_XML)]);
        let releases = look(&http, Some("US")).unwrap();
        assert_eq!(releases.len(), 1);
        let disc = &releases[0];
        assert_eq!(disc.artist, "One & Deux");
        assert_eq!(disc.sort_name, "One, X & Two");
        assert_eq!(disc.mbid_artists, ["a-1", "a-2"]);
        assert_eq!(disc.release_title, "Rock & Roll’s (Disc 2 of 2): Live");
        assert_eq!(disc.release_type.as_deref(), Some("Album"));
        assert_eq!(disc.countries, ["United States"]);
        assert_eq!(disc.catalog_numbers, ["C1"]);
        assert_eq!(disc.duration, 1000);
        assert_eq!(disc.tracks[0].mbid_works, ["w-1"]);
        assert_eq!(disc.tracks[0].composers, ["Writer"]);
        assert!(look(&http, Some("GB")).unwrap().is_empty());
    }

    #[test]
    fn unknown_discs_and_failures() {
        let (disc, _) = server();
        let with = |status, body: &str| look(&FakeHttp::new([(disc.clone(), status, body)]), None);
        assert!(with(404, "").unwrap().is_empty());
        assert!(with(200, "<metadata><cdstub id=\"disc-1\"><title>x</title></cdstub></metadata>")
            .unwrap()
            .is_empty());
        assert!(with(503, "").is_err());
        assert!(with(0, "").is_err());
        assert!(with(200, "<metadata><disc>").is_err());
    }
}
