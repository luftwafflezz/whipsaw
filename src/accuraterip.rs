//! Checking tracks against the AccurateRip database.

use crate::error::{Error, Result};
use crate::http::Http;
use crate::result::TrackResult;

pub const URL: &str = "http://www.accuraterip.com/accuraterip/";

/// One pressing of a disc, as submitted by other people. A database entry
/// holds one of these per known pressing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub disc_id1: String,
    pub disc_id2: String,
    pub cddb_disc_id: String,
    pub tracks: Vec<ResponseTrack>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResponseTrack {
    /// How many people got this checksum.
    pub confidence: u8,
    pub checksum: u32,
}

/// A checksum of ours that is in the database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub checksum: u32,
    pub confidence: u8,
}

/// AccurateRip checksums of a ripped track and what the database says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackStatus {
    /// Version 1 and 2 checksums of the audio.
    pub local: Option<(u32, u32)>,
    pub v1: Option<Match>,
    pub v2: Option<Match>,
    /// The most common checksum in the database.
    pub best: Option<Match>,
}

/// Parse a database entry.
pub fn parse(mut data: &[u8]) -> Result<Vec<Response>> {
    let bad = || Error::failed("the AccurateRip entry is damaged");
    let word = |bytes: &[u8]| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let mut responses = Vec::new();
    while let Some(&count) = data.first() {
        let size = 13 + usize::from(count) * 9;
        let entry = data.get(..size).ok_or_else(bad)?;
        responses.push(Response {
            disc_id1: format!("{:08x}", word(&entry[1..])),
            disc_id2: format!("{:08x}", word(&entry[5..])),
            cddb_disc_id: format!("{:08x}", word(&entry[9..])),
            tracks: entry[13..]
                .as_chunks::<9>()
                .0
                .iter()
                .map(|t| ResponseTrack { confidence: t[0], checksum: word(&t[1..]) })
                .collect(),
        });
        data = &data[size..];
    }
    Ok(responses)
}

/// Download the entry at `path`, as given by `Table::accuraterip_path()`.
pub fn fetch(http: &dyn Http, path: &str) -> Result<Vec<Response>> {
    let url = format!("{URL}{path}");
    debug!("downloading AccurateRip entry from {url}");
    let body = match http.get(&url, &[]) {
        Ok(response) if response.status == 200 => response.body,
        Ok(response) if response.status == 404 => return Err(Error::EntryNotFound),
        Ok(response) => {
            error!("error retrieving AccurateRip entry: HTTP {}", response.status);
            return Err(Error::EntryNotFound);
        }
        Err(e) => {
            error!("error retrieving AccurateRip entry: {e}");
            return Err(Error::EntryNotFound);
        }
    };
    let responses = parse(&body)?;
    if responses.is_empty() {
        return Err(Error::EntryNotFound);
    }
    Ok(responses)
}

/// Compare the tracks with the database entry and note the results on them.
///
/// Returns whether all tracks are accurate by the same checksum version.
pub fn verify(tracks: &mut [TrackResult], responses: &[Response]) -> bool {
    let mut tracks: Vec<_> = tracks.iter_mut().filter(|t| t.number != 0).collect();
    if tracks.is_empty() || responses.is_empty() {
        return false;
    }
    for (i, track) in tracks.iter_mut().enumerate() {
        let status = &mut track.accuraterip;
        for known in responses.iter().filter_map(|r| r.tracks.get(i)) {
            let found = Match { checksum: known.checksum, confidence: known.confidence };
            let improves = |old: Option<Match>| old.is_none_or(|old| found.confidence > old.confidence);
            if improves(status.best) {
                status.best = Some(found);
            }
            let Some((v1, v2)) = status.local else { continue };
            if known.checksum == v1 && improves(status.v1) {
                status.v1 = Some(found);
            }
            if known.checksum == v2 && improves(status.v2) {
                status.v2 = Some(found);
            }
        }
    }
    tracks.iter().all(|t| t.accuraterip.v1.is_some()) || tracks.iter().all(|t| t.accuraterip.v2.is_some())
}

/// One line per track on how it compares with the database.
pub fn report(tracks: &[TrackResult]) -> String {
    let mut out = String::new();
    for track in tracks {
        let number = track.number;
        let status = &track.accuraterip;
        let line = match status.local {
            _ if number == 0 => "track  0: unknown          (not tracked)".to_string(),
            None => format!("track {number:2}: unknown          (error)"),
            Some((v1, v2)) => {
                let matches: Vec<Match> = [status.v1, status.v2].into_iter().flatten().collect();
                let verdict = if matches.is_empty() { "rip NOT accurate" } else { "rip accurate" };
                let confidence = matches.iter().map(|m| m.confidence).max();
                let confidence = match (status.best, confidence) {
                    (None, _) => "(not found)".to_string(),
                    (Some(best), Some(ours)) if ours < best.confidence => {
                        format!("(confidence {ours:3} of {:3})", best.confidence)
                    }
                    (Some(best), _) => format!("(max confidence    {:3})", best.confidence),
                };
                let database = match status.best {
                    None => "notfound".to_string(),
                    Some(best) if matches.is_empty() => format!("{:08x}", best.checksum),
                    Some(_) => {
                        let checksums: Vec<_> =
                            matches.iter().map(|m| format!("{:08x}", m.checksum)).collect();
                        checksums.join(", ")
                    }
                };
                format!("track {number:2}: {verdict:<16} {confidence:<23} v1 [{v1:08x}], v2 [{v2:08x}], DB [{database}]")
            }
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::FakeHttp;

    const PATH: &str = "c/1/2/dBAR-002-0000f21c-00027ef8-05021002.bin";
    const ENTRY: &[u8] = include_bytes!("../tests/fixtures/dBAR-002-0000f21c-00027ef8-05021002.bin");

    fn tracks(checksums: [Option<(u32, u32)>; 2]) -> Vec<TrackResult> {
        checksums
            .into_iter()
            .enumerate()
            .map(|(i, local)| TrackResult {
                number: i + 1,
                accuraterip: TrackStatus { local, ..TrackStatus::default() },
                ..TrackResult::default()
            })
            .collect()
    }

    const GOOD: [Option<(u32, u32)>; 2] = [Some((0x284fc705, 0xdc77f9ab)), Some((0x9cc1f32e, 0xdd97d2c3))];

    #[test]
    fn parses_entries() {
        let http = FakeHttp::new([(format!("{URL}{PATH}"), 200, ENTRY.to_vec())]);
        let responses = fetch(&http, PATH).unwrap();
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0].disc_id1, "0000f21c");
        assert_eq!(responses[0].disc_id2, "00027ef8");
        assert_eq!(responses[1].cddb_disc_id, "05021002");
        assert_eq!(responses[0].tracks[0], ResponseTrack { confidence: 12, checksum: 0x284fc705 });
        assert_eq!(responses[0].tracks[1], ResponseTrack { confidence: 20, checksum: 0x9cc1f32e });
        assert_eq!(responses[1].tracks[0], ResponseTrack { confidence: 7, checksum: 0xdc77f9ab });
        assert_eq!(responses[1].tracks[1], ResponseTrack { confidence: 7, checksum: 0xdd97d2c3 });
    }

    #[test]
    fn missing_and_damaged_entries() {
        assert!(matches!(fetch(&FakeHttp::new([("", 200, "")]), PATH), Err(Error::EntryNotFound)));
        assert!(matches!(parse(&ENTRY[..ENTRY.len() - 1]), Err(Error::Failed(_))));
    }

    #[test]
    fn verifies_tracks() {
        let responses = parse(ENTRY).unwrap();
        let mut good = tracks(GOOD);
        good.insert(0, TrackResult::default());
        assert!(verify(&mut good, &responses));
        assert_eq!(
            good[1].accuraterip,
            TrackStatus {
                local: GOOD[0],
                v1: Some(Match { checksum: 0x284fc705, confidence: 12 }),
                v2: Some(Match { checksum: 0xdc77f9ab, confidence: 7 }),
                best: Some(Match { checksum: 0x284fc705, confidence: 12 }),
            }
        );
        assert!(verify(&mut tracks(GOOD), &responses[..1]));
        assert!(verify(&mut tracks(GOOD), &responses[1..]));
        assert!(!verify(&mut tracks([Some((0xdeadbeef, 0x76543210)); 2]), &responses));
        assert!(!verify(&mut tracks([GOOD[0], None]), &responses));
        assert!(!verify(&mut tracks(GOOD), &[]));
        assert!(!verify(&mut [], &responses));
    }

    #[test]
    fn reports_results() {
        let found = |checksum, confidence| Some(Match { checksum, confidence });
        let (v1, v2) = (found(0x284fc705, 12), found(0xdc77f9ab, 4));
        let line = |number, local, v1, v2, best| {
            let accuraterip = TrackStatus { local, v1, v2, best };
            report(&[TrackResult { number, accuraterip, ..TrackResult::default() }])
        };
        let tail = "v1 [284fc705], v2 [dc77f9ab], DB";
        assert_eq!(line(1, None, None, None, None), "track  1: unknown          (error)\n");
        assert_eq!(line(0, None, None, None, None), "track  0: unknown          (not tracked)\n");
        assert_eq!(
            line(1, GOOD[0], None, None, None),
            format!("track  1: rip NOT accurate (not found)             {tail} [notfound]\n")
        );
        assert_eq!(
            line(1, GOOD[0], None, None, found(0xdeadbeef, 9)),
            format!("track  1: rip NOT accurate (max confidence      9) {tail} [deadbeef]\n")
        );
        assert_eq!(
            line(1, GOOD[0], v1, None, v1),
            format!("track  1: rip accurate     (max confidence     12) {tail} [284fc705]\n")
        );
        assert_eq!(
            line(1, GOOD[0], None, v2, v1),
            format!("track  1: rip accurate     (confidence   4 of  12) {tail} [dc77f9ab]\n")
        );
        assert_eq!(
            line(1, GOOD[0], v1, v2, found(0x284fc705, 66)),
            format!("track  1: rip accurate     (confidence  12 of  66) {tail} [284fc705, dc77f9ab]\n")
        );
    }
}
