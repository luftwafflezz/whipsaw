//! Runs the whole program with stand-ins for the drive and the internet.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use whipsaw::{accuraterip, audio, toc};

const FRAME: usize = 2352;
/// First frame of each track, starting with the audio hidden before track 1,
/// and of the lead-out.
const STARTS: [usize; 6] = [0, 90, 390, 690, 990, 1140];
const DRIVE_OFFSET: i64 = 6;

const TOC: &str = r#"CD_DA

CATALOG "0123456789012"

// Track 1
TRACK AUDIO
NO COPY
NO PRE_EMPHASIS
TWO_CHANNEL_AUDIO
ISRC "USAB19900001"
FILE "data.wav" 0 00:05:15
START 00:01:15

// Track 2
TRACK AUDIO
NO COPY
PRE_EMPHASIS
TWO_CHANNEL_AUDIO
FILE "data.wav" 00:05:15 00:03:60

// Track 3
TRACK AUDIO
NO COPY
NO PRE_EMPHASIS
TWO_CHANNEL_AUDIO
FILE "data.wav" 00:09:00 00:04:15
START 00:00:15

// Track 4
TRACK AUDIO
NO COPY
NO PRE_EMPHASIS
TWO_CHANNEL_AUDIO
FILE "data.wav" 00:13:15 00:02:00
"#;

type Pages = Arc<Mutex<HashMap<String, (u16, Vec<u8>)>>>;

/// A web server that is also the proxy for everything else.
struct Web {
    address: String,
    pages: Pages,
}

impl Web {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let pages = Pages::default();
        let served = Arc::clone(&pages);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let pages = Arc::clone(&served);
                std::thread::spawn(move || serve(&stream, &pages));
            }
        });
        Web { address, pages }
    }

    fn page(&self, url: &str, status: u16, body: impl Into<Vec<u8>>) {
        self.pages.lock().unwrap().insert(url.to_string(), (status, body.into()));
    }
}

fn serve(mut stream: &TcpStream, pages: &Pages) -> Option<()> {
    let mut reader = BufReader::new(stream);
    let mut tunnel = None;
    loop {
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            if line.trim().is_empty() {
                break;
            }
            head.push(line.trim().to_string());
        }
        let header = |name: &str| {
            head.iter().find_map(|l| l.to_lowercase().strip_prefix(name).map(|v| v.trim().to_string()))
        };
        let mut words = head.first()?.split(' ');
        let (method, target) = (words.next()?, words.next()?);
        if method == "CONNECT" {
            tunnel = target.strip_suffix(":80").map(str::to_string);
            let answer = if tunnel.is_some() { "200 OK" } else { "403 No" };
            write!(stream, "HTTP/1.1 {answer}\r\n\r\n").ok()?;
            tunnel.as_ref()?;
            continue;
        }
        let length = header("content-length:").and_then(|l| l.parse().ok()).unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        let url = match &tunnel {
            Some(host) => format!("http://{host}{target}"),
            None => target.to_string(),
        };
        let page = pages.lock().unwrap().get(&url).cloned();
        let (status, body) = page.unwrap_or((404, Vec::new()));
        write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n", body.len()).ok()?;
        stream.write_all(&body).ok()?;
    }
}

struct Setup {
    directory: tempfile::TempDir,
    web: Web,
    samples: Vec<u8>,
}

impl Setup {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let web = Web::start();
        // A melody that never repeats, so that a shifted read differs.
        let samples: Vec<u8> = (0..STARTS[5] * FRAME / 4)
            .flat_map(|i| {
                let t = i as f64 / 44100.0;
                let left = (t * (2000.0 + 60.0 * t)).sin() * 9000.0;
                let right = (t * (3100.0 + 40.0 * t)).sin() * 7000.0;
                [left as i16, right as i16]
            })
            .flat_map(i16::to_le_bytes)
            .collect();
        for name in ["disc", "home/.config/whipsaw", "music", "tmp"] {
            std::fs::create_dir_all(directory.path().join(name)).unwrap();
        }
        let setup = Setup { directory, web, samples };
        setup.disc("audio", &setup.samples);
        setup.disc("disc.toc", TOC);
        setup.disc("offset", DRIVE_OFFSET.to_string());
        setup.disc("starts", STARTS.map(|s| s.to_string()).join("\n"));
        setup.configure("");
        setup
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn disc(&self, name: &str, contents: impl AsRef<[u8]>) {
        std::fs::write(self.path("disc").join(name), contents).unwrap();
    }

    fn configure(&self, text: &str) {
        let text = format!("[musicbrainz]\nserver = http://{}\n{text}", self.web.address);
        std::fs::write(self.path("home/.config/whipsaw/whipsaw.conf"), text).unwrap();
    }

    fn track(&self, number: usize) -> &[u8] {
        &self.samples[STARTS[number] * FRAME..STARTS[number + 1] * FRAME]
    }

    /// Make the lookup services know this disc.
    fn publish(&self) {
        let table = toc::parse(TOC).unwrap();
        let id = table.musicbrainz_disc_id();
        self.web.page(
            &format!("/ws/2/discid/{id}?inc=artists+recordings+release-groups"),
            200,
            format!(r#"<metadata><disc id="{id}"><release-list count="1"><release id="{RELEASE}"/></release-list></disc></metadata>"#),
        );
        let tracks: String = ["One", "Two: Too", "Drei", "Vier"]
            .iter()
            .enumerate()
            .map(|(i, title)| {
                format!(
                    r#"<track id="t{i}"><recording id="r{i}"><title>{title}</title><length>4000</length>
                       <artist-credit><name-credit><artist id="a"><name>The Artist</name>
                       <sort-name>Artist, The</sort-name></artist></name-credit></artist-credit></recording></track>"#
                )
            })
            .collect();
        self.web.page(
            &format!(
                "/ws/2/release/{RELEASE}?inc=artists+artist-credits+recordings+discids+labels+\
                 recording-level-rels+work-rels+release-groups+work-level-rels+artist-rels"
            ),
            200,
            format!(
                r#"<metadata><release id="{RELEASE}"><title>The Album</title><date>1999-01-02</date>
                   <artist-credit><name-credit><artist id="a"><name>The Artist</name>
                   <sort-name>Artist, The</sort-name></artist></name-credit></artist-credit>
                   <release-group id="g" type="Album"/><medium-list count="1"><medium><position>1</position>
                   <disc-list count="1"><disc id="{id}"/></disc-list>
                   <track-list count="4">{tracks}</track-list></medium></medium-list></release></metadata>"#
            ),
        );
        let mut entry = vec![4; 1];
        entry.extend([0; 12]);
        for number in 1..=4 {
            let (_, v2) = audio::accuraterip_checksums(self.track(number), number, 4);
            entry.push(20 + number as u8);
            entry.extend(v2.to_le_bytes());
            entry.extend([0; 4]);
        }
        self.web.page(&format!("{}{}", accuraterip::URL, table.accuraterip_path()), 200, entry);
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let stand_ins = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/stand-ins");
        let mut command = Command::new(env!("CARGO_BIN_EXE_whipsaw"));
        command
            .args(arguments)
            .current_dir(self.path("music"))
            .env_clear()
            .env("PATH", format!("{stand_ins}:{}", std::env::var("PATH").unwrap()))
            .env("HOME", self.path("home"))
            .env("TMPDIR", self.path("tmp"))
            .env("FAKE_DISC", self.path("disc"))
            .env("ALL_PROXY", format!("http://{}", self.web.address))
            .env("NO_PROXY", "127.0.0.1")
            .stdin(Stdio::null());
        command
    }

    fn run(&self, arguments: &[&str]) -> (i32, String, String) {
        let Output { status, stdout, stderr } = self.command(arguments).output().unwrap();
        let (stdout, stderr) = (String::from_utf8(stdout).unwrap(), String::from_utf8(stderr).unwrap());
        assert!(files(&self.path("tmp")).is_empty(), "temporary files left\n{stderr}");
        (status.code().unwrap(), stdout, stderr)
    }

    fn rip(&self, arguments: &[&str]) -> (i32, String, String) {
        self.run(&[&["-c", "false", "-e", "never", "cd", "-d", "/dev/null", "rip"], arguments].concat())
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path("music").join(name)).unwrap()
    }
}

const RELEASE: &str = "11111111-2222-3333-4444-555555555555";

/// All files below a directory, sorted.
fn files(directory: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut directories = vec![directory.to_path_buf()];
    while let Some(current) = directories.pop() {
        for entry in std::fs::read_dir(current).unwrap().map(|e| e.unwrap().path()) {
            if entry.is_dir() {
                directories.push(entry);
            } else {
                found.push(entry.strip_prefix(directory).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    found.sort();
    found
}

#[test]
fn rips_a_known_disc() {
    let setup = Setup::new();
    setup.publish();
    let (code, stdout, stderr) = setup.rip(&["-o", "6"]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");

    let album = "album/The Artist - The Album";
    let track = |name: &str| format!("{album}/{name}.flac");
    assert_eq!(
        files(&setup.path("music")),
        [
            track("00. The Artist - Hidden Track One Audio"),
            track("01. The Artist - One"),
            track("02. The Artist - Two: Too"),
            track("03. The Artist - Drei"),
            track("04. The Artist - Vier"),
            format!("{album}/The Artist - The Album.cue"),
            format!("{album}/The Artist - The Album.log"),
            format!("{album}/The Artist - The Album.m3u"),
            format!("{album}/The Artist - The Album.toc"),
        ]
    );
    for (number, name) in
        ["00. The Artist - Hidden Track One Audio", "01. The Artist - One"].iter().enumerate()
    {
        let file = setup.path("music").join(track(name));
        assert!(whipsaw::ffmpeg::decode(&file).unwrap() == setup.track(number), "track {number} differs");
    }
    assert!(stdout.contains("track  4: rip accurate     (max confidence     24)"), "{stdout}");

    let cue = setup.read(&format!("{album}/The Artist - The Album.cue"));
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        cue,
        format!(
            r#"REM DISCID 12000E04
REM COMMENT "whipsaw {version}"
CATALOG 0123456789012
FILE "00. The Artist - Hidden Track One Audio.flac" WAVE
  TRACK 01 AUDIO
    ISRC USAB19900001
    INDEX 00 00:00:00
FILE "01. The Artist - One.flac" WAVE
    INDEX 01 00:00:00
FILE "02. The Artist - Two: Too.flac" WAVE
  TRACK 02 AUDIO
    FLAGS PRE
    INDEX 01 00:00:00
  TRACK 03 AUDIO
    INDEX 00 00:03:60
FILE "03. The Artist - Drei.flac" WAVE
    INDEX 01 00:00:00
FILE "04. The Artist - Vier.flac" WAVE
  TRACK 04 AUDIO
    INDEX 01 00:00:00
"#
        )
    );
    let log = setup.read(&format!("{album}/The Artist - The Album.log"));
    for expected in [
        "  Read offset correction: 6\n",
        "  Output format: flac\n\nCD metadata:\n",
        "    Title: The Album\n",
        "  Metadata source: musicbrainz\n",
        "    Filename: 'album/The Artist - The Album/02. The Artist - Two: Too.flac'\n",
        "    Pre-emphasis: true\n",
        "    Pre-gap length: 00:00:15\n",
        "      Result: Found, exact match\n      Confidence: 21\n",
        "  AccurateRip summary: All tracks accurately ripped\n  Health status: No errors occurred\n",
    ] {
        assert!(log.contains(expected), "no {expected:?} in {log}");
    }
    let playlist = setup.read(&format!("{album}/The Artist - The Album.m3u"));
    assert!(playlist.starts_with("#EXTM3U\n#EXTINF:1,00. The Artist - Hidden Track One Audio.flac\n00. "));

    // What was written can be verified.
    let sheet = format!("{album}/The Artist - The Album.cue");
    let (code, stdout, stderr) = setup.run(&["image", "verify", &sheet]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.contains("track  1: rip accurate"), "{stdout}");

    // A finished rip is left alone.
    let (code, _, stderr) = setup.rip(&["-o", "6"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("output directory album/The Artist - The Album is a finished rip"), "{stderr}");
}

#[test]
fn unknown_discs_need_permission() {
    let setup = Setup::new();
    let (code, _, stderr) = setup.rip(&["-o", "6"]);
    assert_eq!(code, 255);
    assert!(stderr.contains("--unknown argument not passed"), "{stderr}");
    assert!(files(&setup.path("music")).is_empty());

    setup.disc("cdr", "");
    let (code, _, stderr) = setup.rip(&["-o", "6", "-U"]);
    assert_eq!(code, 255);
    assert!(stderr.contains("--cdr not passed"), "{stderr}");
    assert_eq!(
        setup.rip(&["-o", "6", "-U", "--cdr", "--track-template", "%t", "--disc-template", "disc"]).0,
        0
    );
    assert!(setup.read("disc.log").contains("  CD-R detected: true\n"));
}

#[test]
fn tries_again_and_discards_silence() {
    let setup = Setup::new();
    let mut silent = setup.samples.clone();
    silent[..STARTS[1] * FRAME].fill(0);
    setup.disc("audio", &silent);
    setup.disc("noise-2", "a\n");
    setup.configure(
        "[encoding]\nformat = opus\n[whipsaw.cd.rip]\ntrack_template = %t\ndisc_template = disc\n",
    );
    let (code, _, stderr) = setup.rip(&["-o", "6", "-U"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("HTOA discarded, contains digital silence"), "{stderr}");
    assert!(stderr.contains("ripping track 2 of 4 (try 2): 02.opus"), "{stderr}");
    assert_eq!(
        files(&setup.path("music")),
        ["01.opus", "02.opus", "03.opus", "04.opus", "disc.cue", "disc.log", "disc.m3u", "disc.toc"]
    );
    assert!(setup
        .read("disc.cue")
        .contains("FILE \"01.opus\" WAVE\n  TRACK 01 AUDIO\n    ISRC USAB19900001\n    PREGAP 00:01:15\n"));
}

#[test]
fn keeps_going_when_told_to() {
    let setup = Setup::new();
    let names = ["-o", "6", "-U", "-r", "2", "--track-template", "%t", "--disc-template", "disc"];
    setup.disc("noise-2", "a\nb\nc\nd\n");
    let (code, _, stderr) = setup.rip(&names);
    assert_eq!(code, 1);
    assert!(stderr.contains("track can't be ripped. Rip attempts number is equal to 2"), "{stderr}");
    assert_eq!(files(&setup.path("music")), ["00.flac", "01.flac", "disc.toc"]);

    setup.disc("noise-2", "a\nb\nc\nd\n");
    let (code, _, stderr) = setup.rip(&[&names[..], &["-k"]].concat());
    assert_eq!(code, 5, "{stderr}");
    let log = setup.read("disc.log");
    assert!(log.contains("    Filename: 02.flac\n"), "{log}");
    assert!(log.contains("    Status: Track not ripped (skipped)\n"), "{log}");
    assert!(log.contains("  Health status: Some tracks were not ripped (skipped)\n"), "{log}");
    assert!(!setup.read("disc.m3u").contains("02.flac"));
}

#[test]
fn finds_the_read_offset() {
    let setup = Setup::new();
    let find = ["-c", "false", "offset", "find", "-d", "/dev/null", "-o", "-12,+5:7"];
    let (code, _, stderr) = setup.run(&find);
    assert_eq!(code, 0);
    assert!(stderr.contains("AccurateRip entry not found"), "{stderr}");

    setup.publish();
    let (code, stdout, stderr) = setup.run(&find);
    assert_eq!(code, 0);
    assert!(stdout.contains("Read offset of device is: 6."), "{stdout}\n{stderr}");
    assert!(stderr.contains("trying read offset 5...") && !stderr.contains("trying read offset 7..."));
}

#[test]
fn shows_what_databases_say() {
    let setup = Setup::new();
    setup.publish();
    let (code, stdout, _) = setup.run(&["mblookup", RELEASE]);
    assert_eq!(code, 0);
    assert!(stdout.contains("    Title:     The Album\n"), "{stdout}");
    assert!(stdout.contains("      Track  2: The Artist - Two: Too\n"), "{stdout}");

    let url = format!("{}{}", accuraterip::URL, toc::parse(TOC).unwrap().accuraterip_path());
    let (code, stdout, _) = setup.run(&["accurip", "show", &url]);
    assert_eq!(code, 0);
    assert!(stdout.contains(": [{'confidence': 21, 'response': 1}]\nTrack 2:\n"), "{stdout}");
}

#[test]
fn cleans_up_when_interrupted() {
    let setup = Setup::new();
    setup.disc("slow", "");
    let mut child = setup
        .command(&["-c", "false", "cd", "-d", "/dev/null", "rip", "-o", "6", "-U"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let reading = || files(&setup.path("tmp")).iter().any(|f| f.ends_with("track.wav"));
    for _ in 0..200 {
        if reading() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(reading());
    // SAFETY: the child hasn't been waited for, so its ID is still its own.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    assert_eq!(child.wait().unwrap().code(), Some(2));
    assert!(files(&setup.path("tmp")).is_empty());
}

#[test]
fn says_which_program_is_missing() {
    let setup = Setup::new();
    let output = setup
        .command(&["-c", "false", "cd", "-d", "/dev/null", "rip", "-o", "6", "-U"])
        .env("PATH", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(255));
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing dependency \"ffmpeg\""));
}
