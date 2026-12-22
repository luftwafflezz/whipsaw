//! Writes the YAML of the rip log.
//!
//! Logs are kept for years and read by other programs, so this produces
//! exactly what whipsaw's log has always looked like, quoting included.

use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Debug)]
pub enum Yaml {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Map(Vec<(String, Yaml)>),
}

impl From<&str> for Yaml {
    fn from(text: &str) -> Self {
        Yaml::Text(text.to_string())
    }
}

impl From<String> for Yaml {
    fn from(text: String) -> Self {
        Yaml::Text(text)
    }
}

impl From<bool> for Yaml {
    fn from(value: bool) -> Self {
        Yaml::Bool(value)
    }
}

impl From<i64> for Yaml {
    fn from(value: i64) -> Self {
        Yaml::Int(value)
    }
}

impl<T: Into<Yaml>> From<Option<T>> for Yaml {
    fn from(value: Option<T>) -> Self {
        value.map_or(Yaml::Null, Into::into)
    }
}

/// Text that would be read back as something other than text if it weren't
/// quoted: booleans, numbers, nulls, dates and the special keys.
static NOT_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)^(?:
        true|True|TRUE|false|False|FALSE
        |[-+]?[0-9][0-9_]*\.[0-9_]*(?:[eE][-+]?[0-9]+)?
        |[-+]?[0-9][0-9_]*[eE][-+]?[0-9]+
        |[-+]?\.[0-9_]+(?:[eE][-+][0-9]+)?
        |[-+]?\.(?:inf|Inf|INF)
        |\.(?:nan|NaN|NAN)
        |[-+]?0b[01_]+
        |[-+]?0o?[0-7_]+
        |[-+][0-9_]+|[0-9][0-9_]*
        |[-+]?0x[0-9a-fA-F_]+
        |<<|=|~|null|Null|NULL
        |[0-9]{4}-[0-9]{2}-[0-9]{2}
        |[0-9]{4}-[0-9][0-9]?-[0-9][0-9]?(?:[Tt]|[\ \t]+)[0-9][0-9]?:[0-9]{2}:[0-9]{2}(?:\.[0-9]*)?
         (?:[\ \t]*(?:Z|[-+][0-9][0-9]?(?::[0-9]{2})?))?
        )$",
    )
    .unwrap()
});

const BREAKS: [char; 4] = ['\n', '\u{85}', '\u{2028}', '\u{2029}'];

fn is_special(c: char) -> bool {
    !matches!(c, '\n' | ' '..='~' | '\u{85}' | '\u{a0}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
        || c == '\u{feff}'
}

/// Whether text can be written without quotes.
fn is_plain(text: &str) -> bool {
    let separates = |c: Option<char>| c.is_none_or(|c| "\0 \t\r\n\u{85}\u{2028}\u{2029}".contains(c));
    let chars: Vec<char> = text.chars().collect();
    let Some((&first, &last)) = chars.first().zip(chars.last()) else { return false };
    let next = |i: usize| chars.get(i + 1).copied();
    !(text.starts_with("---")
        || text.starts_with("...")
        || first == ' '
        || last == ' '
        || "#,[]{}&*!|>'\"%@`".contains(first)
        || ("?:-".contains(first) && separates(next(0)))
        || chars
            .iter()
            .enumerate()
            .skip(1)
            .any(|(i, &c)| (c == ':' && separates(next(i))) || (c == '#' && separates(Some(chars[i - 1]))))
        || chars.iter().any(|&c| BREAKS.contains(&c) || is_special(c))
        || NOT_TEXT.is_match(text))
}

fn double_quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\0' => out.push_str("\\0"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\x0b' => out.push_str("\\v"),
            '\x0c' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '\x1b' => out.push_str("\\e"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{85}' => out.push_str("\\N"),
            '\u{2028}' => out.push_str("\\L"),
            '\u{2029}' => out.push_str("\\P"),
            c if is_special(c) && c <= '\u{ff}' => out.push_str(&format!("\\x{:02X}", c as u32)),
            c if is_special(c) => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn scalar(text: &str) -> String {
    if is_plain(text) {
        text.to_string()
    } else if text.contains('\'') || text.chars().any(|c| BREAKS.contains(&c) || is_special(c)) {
        double_quoted(text)
    } else {
        format!("'{text}'")
    }
}

/// The shortest decimal that reads back as the same number, with an exponent
/// for numbers below 0.0001.
fn float(value: f64) -> String {
    if value != 0.0 && value.abs() < 1e-4 {
        let text = format!("{value:e}");
        let (mantissa, exponent) = text.split_once("e-").unwrap_or((&text, "0"));
        let point = if mantissa.contains('.') { "" } else { ".0" };
        format!("{mantissa}{point}e-{exponent:0>2}")
    } else {
        format!("{value:?}")
    }
}

fn write(out: &mut String, map: &[(String, Yaml)], indent: usize) {
    for (key, value) in map {
        out.push_str(&format!("{:indent$}{key}:", ""));
        match value {
            Yaml::Null => {}
            Yaml::Bool(value) => out.push_str(&format!(" {value}")),
            Yaml::Int(value) => out.push_str(&format!(" {value}")),
            Yaml::Float(value) => out.push_str(&format!(" {}", float(*value))),
            Yaml::Text(text) => out.push_str(&format!(" {}", scalar(text))),
            Yaml::Map(map) if map.is_empty() => out.push_str(" {}"),
            Yaml::Map(map) => {
                out.push('\n');
                write(out, map, indent + 2);
                continue;
            }
        }
        out.push('\n');
    }
}

pub fn dump(map: &[(String, Yaml)]) -> String {
    let mut out = String::new();
    write(&mut out, map, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_only_what_needs_it() {
        for plain in
            ["Abbey Road", "a:b", "a#b", "-x", "?x", "AC/DC", "Sigur Rós", "it's", "1999 (live)", "yes", "_1"]
        {
            assert_eq!(scalar(plain), plain);
        }
        for quoted in [
            "",
            "1999",
            "a: b",
            "a #b",
            "- x",
            "[x]",
            "!x",
            " x",
            "x ",
            "x:",
            "true",
            "~",
            "1e5",
            "2001-01-01",
            "0x1F",
        ] {
            assert_eq!(scalar(quoted), format!("'{quoted}'"));
        }
        assert_eq!(scalar("it's: x"), r#""it's: x""#);
        assert_eq!(scalar("a\nb\\"), r#""a\nb\\""#);
        assert_eq!(scalar("tab\there"), r#""tab\there""#);
        assert_eq!(scalar("\u{feff}x\u{81}"), r#""\uFEFFx\x81""#);
        assert_eq!(scalar("\"x\""), "'\"x\"'");
    }

    #[test]
    fn numbers() {
        assert_eq!(float(0.90036), "0.90036");
        assert_eq!(float(1.0), "1.0");
        assert_eq!(float(0.0), "0.0");
        assert_eq!(float(0.000031), "3.1e-05");
        assert_eq!(float(0.00003), "3.0e-05");
        assert_eq!(float(0.000122), "0.000122");
    }
}
