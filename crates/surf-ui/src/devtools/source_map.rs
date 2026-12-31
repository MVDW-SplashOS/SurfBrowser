//! Source maps: which place of the files a script was made of each place of
//! the script comes from. Also what a script laid out anew is shown by: its
//! map is made here.

use gtk::glib;
use serde_json::Value;

/// Longer ones are not read.
pub(super) const MAX_MAP: usize = 128 << 20;

/// No file: the script's own.
const NOWHERE: u32 = u32::MAX;

/// A place in the script, and the place it was made from.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mapping {
    line: u32,
    column: u32,
    source: u32,
    from_line: u32,
    from_column: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Source {
    pub url: String,
    pub text: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct SourceMap {
    pub sources: Vec<Source>,
    /// In the script's order.
    mappings: Vec<Mapping>,
    /// The same (by number) in the order of the files' lines.
    by_source: Vec<u32>,
}

/// The numbers of a segment ("AAgBC").
fn numbers(segment: &str) -> Option<Vec<i64>> {
    let (mut found, mut value, mut shift) = (Vec::new(), 0i64, 0);
    for c in segment.bytes() {
        let digit = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as i64;
        if shift > 40 {
            return None;
        }
        value |= (digit & 31) << shift;
        if digit & 32 != 0 {
            shift += 5;
            continue;
        }
        found.push(if value & 1 == 1 { -(value >> 1) } else { value >> 1 });
        (value, shift) = (0, 0);
    }
    (shift == 0).then_some(found)
}

/// The address of a file named in the map at `base`.
fn resolved(base: &str, root: &str, name: &str) -> String {
    let name = match root {
        "" => name.to_string(),
        _ if name.contains("://") || name.starts_with('/') => name.to_string(),
        root => format!("{}/{name}", root.trim_end_matches('/')),
    };
    if name.contains("://") {
        return name;
    }
    let base = Some(base).filter(|b| !b.starts_with("data:"));
    glib::Uri::resolve_relative(base, &name, glib::UriFlags::NONE).map_or(name, |u| u.to_string())
}

impl SourceMap {
    /// Reads the map at `url` (of the script, when it is in the script).
    pub fn parse(text: &str, url: &str) -> Option<Self> {
        // (a line that keeps others from running it as a script)
        let text = if text.starts_with(")]}") { text.split_once('\n')?.1 } else { text };
        let v: Value = serde_json::from_str(text).ok()?;
        let mut map = Self::default();
        match v.get("sections").and_then(Value::as_array) {
            Some(sections) => {
                for section in sections {
                    let of = |key: &str| section["offset"][key].as_u64().unwrap_or(0) as u32;
                    map.read(&section["map"], url, of("line"), of("column"))?;
                }
            }
            None => map.read(&v, url, 0, 0)?,
        }
        map.finish();
        (!map.sources.is_empty()).then_some(map)
    }

    fn read(&mut self, v: &Value, url: &str, first_line: u32, first_column: u32) -> Option<()> {
        let before = self.sources.len() as i64;
        let root = v["sourceRoot"].as_str().unwrap_or("");
        let sources = v["sources"].as_array()?;
        for (n, name) in sources.iter().enumerate() {
            let text = v["sourcesContent"].get(n).and_then(Value::as_str).map(str::to_string);
            self.sources.push(Source { url: resolved(url, root, name.as_str().unwrap_or("(unnamed)")), text });
        }
        let (mut source, mut from_line, mut from_column) = (0i64, 0i64, 0i64);
        for (n, line) in v["mappings"].as_str()?.split(';').enumerate() {
            let mut column = 0;
            for segment in line.split(',').filter(|s| !s.is_empty()) {
                let of = numbers(segment)?;
                column += of.first()?;
                let there = of.len() >= 4;
                if there {
                    source += of[1];
                    from_line += of[2];
                    from_column += of[3];
                }
                let known = there && (0..sources.len() as i64).contains(&source);
                self.mappings.push(Mapping {
                    line: first_line + n as u32,
                    column: column.max(0) as u32 + if n == 0 { first_column } else { 0 },
                    source: if known { (before + source) as u32 } else { NOWHERE },
                    from_line: from_line.max(0) as u32,
                    from_column: from_column.max(0) as u32,
                });
            }
        }
        Some(())
    }

    fn finish(&mut self) {
        self.mappings.sort_by_key(|m| (m.line, m.column));
        self.by_source = (0..self.mappings.len() as u32).filter(|i| self.at(*i).source != NOWHERE).collect();
        let key = |m: &Mapping| (m.source, m.from_line, m.line, m.column);
        let mappings = &self.mappings;
        self.by_source.sort_by_key(|i| key(&mappings[*i as usize]));
    }

    fn at(&self, number: u32) -> &Mapping {
        &self.mappings[number as usize]
    }

    /// Where a place in the script comes from: the file's number, line and
    /// column.
    pub fn original(&self, line: u32, column: u32) -> Option<(usize, u32, u32)> {
        let after = self.mappings.partition_point(|m| (m.line, m.column) <= (line, column));
        // (none before it on its line: the first of the line)
        let m = after.checked_sub(1).map(|i| &self.mappings[i]).filter(|m| m.line == line);
        let m = m.or_else(|| self.mappings.get(after).filter(|m| m.line == line))?;
        (m.source != NOWHERE).then_some((m.source as usize, m.from_line, m.from_column))
    }

    /// Where a line of a file is in the script, or the next line of it that
    /// is there: that line, and the place in the script.
    pub fn generated(&self, source: usize, line: u32) -> Option<(u32, u32, u32)> {
        let at = self.by_source.partition_point(|i| {
            let m = self.at(*i);
            (m.source as usize, m.from_line) < (source, line)
        });
        let m = self.by_source.get(at).map(|i| self.at(*i)).filter(|m| m.source as usize == source)?;
        Some((m.from_line, m.line, m.column))
    }

    /// Of a script that has a line's worth of code on each line, `text`:
    /// where each line begins in the script.
    pub fn laid_out(url: String, text: String, lines: &[(u32, u32)]) -> Self {
        let mapping = |(n, (line, column)): (usize, &(u32, u32))| Mapping {
            line: *line,
            column: *column,
            source: 0,
            from_line: n as u32,
            from_column: 0,
        };
        let mut map = Self {
            sources: vec![Source { url, text: Some(text) }],
            mappings: lines.iter().enumerate().map(mapping).collect(),
            by_source: Vec::new(),
        };
        map.finish();
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_a_segment() {
        assert_eq!(numbers("AAAA"), Some(vec![0, 0, 0, 0]));
        assert_eq!(numbers("gBADC"), Some(vec![16, 0, -1, 1]));
        assert_eq!(numbers("g"), None);
        assert_eq!(numbers("A!"), None);
        assert_eq!(numbers("ggggggggggggggggggggA"), None);
    }

    #[test]
    fn places() {
        // a.ts: line 0 → 0:0, line 2 → 0:5; b.ts: line 1 → 1:0
        let text = r#"{"version": 3, "sources": ["a.ts", "b.ts"], "sourceRoot": "../src/",
            "sourcesContent": ["one\ntwo\nthree", null], "mappings": "AAAA,KAEA,C;ACDA"}"#;
        let map = SourceMap::parse(text, "https://a.example/js/app.js.map").unwrap();
        assert_eq!(map.sources[0].url, "https://a.example/src/a.ts");
        assert_eq!((map.sources[0].text.is_some(), &map.sources[1].text), (true, &None));
        assert_eq!(map.original(0, 4), Some((0, 0, 0)));
        assert_eq!(map.original(0, 5), Some((0, 2, 0)));
        assert_eq!(map.original(0, 9), None);
        assert_eq!(map.original(1, 30), Some((1, 1, 0)));
        assert_eq!(map.original(7, 0), None);
        // (line 1 has no code of its own)
        assert_eq!(map.generated(0, 1), Some((2, 0, 5)));
        assert_eq!(map.generated(1, 0), Some((1, 1, 0)));
        assert_eq!(map.generated(0, 3), None);
    }

    #[test]
    fn parts_and_what_is_none() {
        let part = r#"{"sources": ["webpack:///./x.js"], "mappings": "AAAA"}"#;
        let text = format!(
            r#")]}}'
            {{"sections": [{{"offset": {{"line": 0, "column": 3}}, "map": {part}}},
              {{"offset": {{"line": 4, "column": 0}}, "map": {part}}}]}}"#
        );
        let map = SourceMap::parse(&text, "https://a.example/m").unwrap();
        assert_eq!(map.sources.len(), 2);
        assert_eq!(map.sources[0].url, "webpack:///./x.js");
        assert_eq!(map.generated(0, 0), Some((0, 0, 3)));
        assert_eq!(map.generated(1, 0), Some((0, 4, 0)));
        for none in ["", "{}", r#"{"sources": [], "mappings": ""}"#, r#"{"sources": ["a"], "mappings": "!"}"#] {
            assert!(SourceMap::parse(none, "").is_none(), "{none}");
        }
    }
}
