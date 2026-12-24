//! uBO's conditions in filter lists: `!#if env_firefox … !#else … !#endif`.
//!
//! The lists hold rules for one browser only next to those for another.
//! adblock-rust takes the conditions for comments and so every branch, also
//! those that uBO leaves out here: its lists are not tested like that, and
//! sites that look for content blockers (YouTube) may notice the difference.

/// What holds here: uBO's own answers in a desktop Chromium. All else, known
/// (`env_firefox`, `env_mobile`, `env_safari`, `env_mv3`, `ext_ubol`,
/// `cap_html_filtering`, `cap_ipaddress`…) or not, does not.
const TRUE: &[&str] = &["true", "ext_ublock", "env_chromium", "cap_user_stylesheet"];

fn token(t: &str) -> bool {
    let t = t.trim();
    match t.strip_prefix('!') {
        Some(rest) => !token(rest),
        None => TRUE.contains(&t),
    }
}

/// Names with `!`, `&&` and `||`, from left to right as uBO reads them (it
/// has no precedence), in parentheses or not.
fn holds(expression: &str) -> bool {
    let e = expression.trim();
    let e = e.strip_prefix('(').and_then(|e| e.strip_suffix(')')).unwrap_or(e);
    let mut rest = e;
    let mut result: Option<(bool, bool)> = None; // so far, and whether "and" follows
    loop {
        let next = [rest.find("&&"), rest.find("||")].into_iter().flatten().min();
        let value = token(&rest[..next.unwrap_or(rest.len())]);
        let value = match result {
            None => value,
            Some((so_far, true)) => so_far && value,
            Some((so_far, false)) => so_far || value,
        };
        let Some(at) = next else { return value };
        result = Some((value, rest[at..].starts_with("&&")));
        rest = &rest[at + 2..];
    }
}

/// `text` without the rules whose conditions do not hold.
pub fn apply(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // of each `!#if` around a line: whether its branch holds
    let mut around: Vec<bool> = Vec::new();
    for line in text.lines() {
        if let Some(directive) = line.trim_end().strip_prefix("!#") {
            if let Some(expression) = directive.strip_prefix("if ") {
                around.push(holds(expression));
            } else if directive == "else" {
                if let Some(branch) = around.last_mut() {
                    *branch = !*branch;
                }
            } else if directive == "endif" {
                around.pop();
            }
        } else if around.iter().all(|branch| *branch) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_holds() {
        for yes in [
            "env_chromium",
            "!env_firefox",
            "! env_mobile",
            "!cap_html_filtering",
            "(env_chromium)",
            "!unknown",
            "env_chromium && !env_mobile",
            "env_firefox || env_chromium",
            "env_firefox && env_mobile || env_chromium",
        ] {
            assert!(holds(yes), "{yes}");
        }
        for no in ["env_firefox", "!env_chromium", "ext_ubol", "env_safari", "unknown", "", "env_chromium && env_mv3"] {
            assert!(!holds(no), "{no}");
        }
    }

    #[test]
    fn branches() {
        let text = "a\n!#if env_firefox\nb\n!#if env_chromium\nc\n!#else\nd\n!#endif\n!#else\ne\n!#endif\n! note\nf";
        assert_eq!(apply(text), "a\ne\n! note\nf\n");
        // Windows' line ends, and ends that are missing or too many
        assert_eq!(apply("!#if env_mobile\r\na\r\n!#endif\r\nb\r\n"), "b\n");
        assert_eq!(apply("!#endif\n!#else\na\n!#if env_mobile\nb"), "a\n");
    }
}
