//! The bookmarks file every browser exports and imports (Netscape's HTML).

/// Title, address and folder ("" is the bookmarks bar).
pub type Entry = (String, String, String);

/// The value of `name` in a tag ("A HREF=\"…\" ADD_DATE=…").
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before = lower[..at].chars().next_back();
        let Some(value) = tag[from..].trim_start().strip_prefix('=') else { continue };
        if !before.is_some_and(|c| c.is_whitespace()) {
            continue;
        }
        let value = value.trim_start();
        let value = match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].split(q).next(),
            _ => value.split_whitespace().next(),
        };
        return value.map(unescape);
    }
    None
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // (an entity is short; a lone & stays)
        let end = rest.char_indices().take(10).find(|(_, c)| *c == ';').map(|(i, _)| i);
        let c = end.and_then(|end| match &rest[1..end] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            n => {
                let n = n.strip_prefix('#')?;
                let code = match n.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => n.parse().ok()?,
                };
                char::from_u32(code).filter(|c| *c != '\0')
            }
        });
        match (c, end) {
            (Some(c), Some(end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The bookmarks in a file. Surf has one level of folders: deeper ones go
/// into the top one they are in, as when importing from a browser.
pub fn read(html: &str) -> Vec<Entry> {
    struct Level {
        name: String,
        bar: bool,
    }
    let mut found = Vec::new();
    let mut levels: Vec<Level> = Vec::new();
    // the heading before a list names it
    let mut heading: Option<Level> = None;
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |(_, r)| r);
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        let name = tag.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
        // the text up to the tag that ends it
        let text = || unescape(rest.split('<').next().unwrap_or_default()).trim().to_string();
        match name.as_str() {
            "h3" => {
                let bar = attribute(tag, "personal_toolbar_folder").is_some_and(|v| v.eq_ignore_ascii_case("true"));
                heading = Some(Level { name: text(), bar });
            }
            "dl" => levels.push(heading.take().unwrap_or(Level { name: String::new(), bar: false })),
            "/dl" => {
                levels.pop();
            }
            "a" => {
                let Some(url) = attribute(tag, "href").map(|u| u.trim().to_string()) else { continue };
                // (Firefox's live searches and scripts are no pages)
                let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase()).unwrap_or_default();
                if !matches!(scheme.as_str(), "http" | "https" | "ftp" | "file" | "about") {
                    continue;
                }
                let below_bar = levels.iter().position(|l| l.bar).map_or(0, |i| i + 1);
                let folder = levels[below_bar..].iter().map(|l| l.name.trim()).find(|n| !n.is_empty());
                let title = text();
                found.push((
                    if title.is_empty() { url.clone() } else { title },
                    url,
                    folder.unwrap_or_default().to_string(),
                ));
            }
            _ => {}
        }
    }
    found
}

/// The file with these bookmarks; `folders` in their order.
pub fn write(folders: &[String], items: &[Entry]) -> String {
    let mut out = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
         <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
         <TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n    \
         <DT><H3 PERSONAL_TOOLBAR_FOLDER=\"true\">Bookmarks Bar</H3>\n    <DL><p>\n",
    );
    let list = |folder: &str, indent: &str| -> String {
        items
            .iter()
            .filter(|(_, _, f)| f == folder)
            .map(|(title, url, _)| format!("{indent}<DT><A HREF=\"{}\">{}</A>\n", escape(url), escape(title)))
            .collect()
    };
    for f in folders {
        out += &format!("        <DT><H3>{}</H3>\n        <DL><p>\n", escape(f));
        out += &list(f, "            ");
        out += "        </DL><p>\n";
    }
    out += &list("", "        ");
    out + "    </DL><p>\n</DL><p>\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(t: &str, u: &str, f: &str) -> Entry {
        (t.into(), u.into(), f.into())
    }

    #[test]
    fn reads_chrome() {
        let html = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<!-- This is <a href="https://no.example/">generated</a> -->
<H1>Bookmarks</H1>
<DL><p>
    <DT><H3 ADD_DATE="1" PERSONAL_TOOLBAR_FOLDER="true">Bookmarks bar</H3>
    <DL><p>
        <DT><A HREF="https://a.example/?x=1&amp;y=2" ICON="data:image/png;base64,AA=">A &amp; B &#39;c&#x27;</A>
        <DT><H3>News</H3>
        <DL><p>
            <DT><H3>Deep</H3>
            <DL><p><DT><A href='https://b.example/'>B</A></DL><p>
        </DL><p>
        <DT><A HREF="javascript:alert(1)">Script</A>
        <DT><A HREF="https://c.example/"></A>
    </DL><p>
    <DT><H3>Menu</H3>
    <DL><p><DT><A HREF="https://d.example/">D</A></DL><p>
    <DT><A HREF="https://e.example/">R&D; é</A>
</DL><p>"#;
        assert_eq!(
            read(html),
            [
                entry("A & B 'c'", "https://a.example/?x=1&y=2", ""),
                entry("B", "https://b.example/", "News"),
                entry("https://c.example/", "https://c.example/", ""),
                entry("D", "https://d.example/", "Menu"),
                entry("R&D; é", "https://e.example/", ""),
            ]
        );
        assert!(read("no <bookmarks").is_empty());
        assert!(read("<A HREF=\"https://x.example/\">x").len() == 1);
    }

    #[test]
    fn reads_its_own() {
        let items =
            [entry("<b> \"q\" & é", "https://a.example/?a=1&b=\"2\"", "R & D"), entry("B", "https://b.example/", "")];
        assert_eq!(read(&write(&["R & D".into(), "Empty".into()], &items)), items);
    }

    #[test]
    fn odd_attributes() {
        assert_eq!(attribute("A data-href=\"no\" HREF=yes X", "href").as_deref(), Some("yes"));
        assert_eq!(attribute("A HREF", "href"), None);
        assert_eq!(unescape("a&apos;b&nbsp;c &lt;&gt;&quot; &#0; &new;"), "a'b c <>\" &#0; &new;");
    }
}
