//! Passwords from a CSV file, as Firefox, Chrome, Bitwarden and others
//! export them.

use super::store::Login;

/// The rows of a CSV file (quoted fields may hold commas, quotes as "" and
/// line breaks).
fn rows(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\r' if !quoted && chars.peek() == Some(&'\n') => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// The sign-ins of an export, and how many rows had none for a website.
pub fn read(text: &str) -> Result<(Vec<Login>, usize), String> {
    let mut rows = rows(text).into_iter();
    let header: Vec<String> = rows.next().unwrap_or_default().iter().map(|h| h.trim().to_lowercase()).collect();
    let column = |names: &[&str]| names.iter().find_map(|n| header.iter().position(|h| h == n));
    let url = column(&["url", "login_uri", "website", "origin", "web site"]);
    let user = column(&["username", "login_username", "user name", "login", "user"]);
    let password = column(&["password", "login_password"]);
    let (Some(url), Some(password)) = (url, password) else {
        return Err("The file has no “url” and “password” columns.".into());
    };
    let (mut logins, mut skipped) = (Vec::new(), 0);
    for row in rows.filter(|r| r.iter().any(|f| !f.is_empty())) {
        let cell = |i: usize| row.get(i).map(String::as_str).unwrap_or_default();
        match super::origin_of(cell(url)).filter(|_| !cell(password).is_empty()) {
            Some(origin) => logins.push(Login {
                origin,
                username: user.map(cell).unwrap_or_default().to_string(),
                password: cell(password).to_string(),
            }),
            None => skipped += 1,
        }
    }
    Ok((logins, skipped))
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_exports() {
        let chrome =
            "name,url,username,password,note\nEx,https://example.com/login,me,\"a,\"\"b\",\nApp,android://x@y/,me,z,\n";
        let (l, skipped) = super::read(chrome).unwrap();
        assert_eq!((l.len(), skipped), (1, 1));
        assert_eq!(
            (l[0].origin.as_str(), l[0].username.as_str(), l[0].password.as_str()),
            ("https://example.com", "me", "a,\"b")
        );
        let firefox = "\"url\",\"username\",\"password\",\"httpRealm\"\r\n\"https://a.org:8443\",\"u\",\"p\",\"\"\r\n";
        let (l, _) = super::read(firefox).unwrap();
        assert_eq!((l[0].origin.as_str(), l[0].password.as_str()), ("https://a.org:8443", "p"));
        assert!(super::read("a,b\n1,2\n").is_err());
    }

    #[test]
    fn a_last_line_without_an_end() {
        let (l, _) = super::read("url,username,password\nhttps://a.example/,me,x").unwrap();
        assert_eq!(l[0].password, "x");
        let (l, _) = super::read("url,username,password\nhttps://a.example/,me,").unwrap();
        assert!(l.iter().all(|l| l.password.is_empty()));
    }
}
