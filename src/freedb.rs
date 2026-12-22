//! Metadata from gnudb.org, which carries on the FreeDB (CDDB) database.

use std::sync::LazyLock;

use regex::Regex;

use crate::http::Http;
use crate::metadata::DiscMetadata;
use crate::table::CddbValues;

pub const URL: &str = "http://gnudb.gnudb.org/~cddb/cddb.cgi";

static MATCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\S+) ([0-9a-fA-F]{8}) (.+)").unwrap());

fn command(http: &dyn Http, command: &str) -> Result<Vec<String>, String> {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let host = host.split_whitespace().next().unwrap_or("localhost");
    let hello = format!("user {host} whipsaw {}", crate::VERSION);
    let response = http.post(URL, &[("cmd", command), ("hello", &hello), ("proto", "6")])?;
    if response.status != 200 {
        return Err(format!("HTTP {}", response.status));
    }
    Ok(String::from_utf8_lossy(&response.body).lines().map(str::to_string).collect())
}

/// Lines up to the lone `.` that ends a list.
fn body(lines: &[String]) -> impl Iterator<Item = &str> {
    lines.iter().skip(1).map(String::as_str).take_while(|line| !line.starts_with('.'))
}

fn query(http: &dyn Http, disc: &CddbValues) -> Result<Option<String>, String> {
    let offsets: Vec<String> = disc.offsets.iter().map(i64::to_string).collect();
    let lines = command(
        http,
        &format!(
            "cddb query {} {} {} {}",
            disc.disc_id(),
            offsets.len(),
            offsets.join(" "),
            disc.playable_seconds
        ),
    )?;
    let status = lines.first().ok_or("empty response")?;
    let (code, rest) = status.split_once(' ').unwrap_or((status, ""));
    let matches: Vec<&str> = match code {
        "200" => vec![rest],
        "210" | "211" => body(&lines).collect(),
        "202" => return Ok(None),
        _ => return Err(status.clone()),
    };
    for line in matches {
        let m = MATCH.captures(line).ok_or("invalid query result")?;
        let entry = command(http, &format!("cddb read {} {}", &m[1], &m[2]))?;
        // Long titles are spread over several lines.
        let title: String = body(&entry).filter_map(|line| line.strip_prefix("DTITLE=")).collect();
        if !title.is_empty() {
            return Ok(Some(title));
        }
    }
    Ok(None)
}

/// Artist and title of a disc. FreeDB has track titles too, but nothing says
/// which artist they belong to, so they aren't used.
pub fn lookup(http: &dyn Http, disc: &CddbValues) -> Option<DiscMetadata> {
    let title = query(http, disc).unwrap_or_else(|e| {
        warning!("CDDB error: {e}");
        None
    })?;
    // The convention is "Artist / Album".
    let (artist, title) = title.split_once(" / ").unwrap_or(("Unknown Artist", &title));
    Some(DiscMetadata::basic(artist.trim(), title.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Response;

    struct Server(&'static str, &'static str);

    impl Http for Server {
        fn get(&self, _: &str, _: &[(&str, &str)]) -> Result<Response, String> {
            unreachable!()
        }

        fn post(&self, _: &str, form: &[(&str, &str)]) -> Result<Response, String> {
            let body = match form[0].1 {
                "cddb query 06021002 2 150 1000 530" => self.0,
                "cddb read rock 06021002" => self.1,
                other => panic!("unexpected command {other}"),
            };
            Ok(Response { status: 200, body: body.into() })
        }
    }

    fn look(query: &'static str, read: &'static str) -> Option<(String, String)> {
        let disc = CddbValues { offsets: vec![150, 1000], total_seconds: 528, playable_seconds: 530 };
        lookup(&Server(query, read), &disc).map(|m| (m.artist, m.title))
    }

    #[test]
    fn finds_artist_and_title() {
        let expected = Some(("The Artist".to_string(), "The Album".to_string()));
        let entry = "210 OK\r\n# xmcd\r\nDTITLE=The Artist / Th\r\nDTITLE=e Album\r\nTTITLE0=x\r\n.\r\n";
        assert_eq!(look("200 rock 06021002 The Artist / The Album\r\n", entry), expected);
        assert_eq!(look("210 Found\r\nrock 06021002 The Artist / The Album\r\n.\r\n", entry), expected);
        assert_eq!(
            look("200 rock 06021002 X\r\n", "210 OK\r\nDTITLE=JustATitle\r\n.\r\n"),
            Some(("Unknown Artist".to_string(), "JustATitle".to_string()))
        );
    }

    #[test]
    fn finds_nothing() {
        assert_eq!(look("202 No match\r\n", ""), None);
        assert_eq!(look("500 Broken\r\n", ""), None);
        assert_eq!(look("", ""), None);
        assert_eq!(look("200 nonsense\r\n", ""), None);
    }
}
