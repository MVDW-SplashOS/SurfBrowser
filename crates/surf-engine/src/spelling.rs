//! Spell checking: Chromium's own (Hunspell) in text fields. It downloads a
//! language's dictionary from Google once, the first time it is needed, and
//! keeps it in the profile. Off in Tor windows, which ask nobody for
//! anything the page did not.

use std::cell::RefCell;

use cef::*;

/// The languages there are dictionaries for (spellcheck_common.cc).
const LANGUAGES: &[&str] = &[
    "af", "bg", "ca", "cs", "cy", "da", "de", "el", "en-AU", "en-CA", "en-GB", "en-US", "es", "et", "fa", "fo", "fr",
    "gl", "he", "hi", "hr", "hu", "hy", "id", "it", "ko", "lt", "lv", "nb", "nl", "pl", "pt-BR", "pt-PT", "ro", "ru",
    "sh", "sk", "sl", "sq", "sr", "sv", "ta", "tg", "tr", "uk", "vi",
];

thread_local! {
    /// The languages to check; none: off.
    static CHECKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The dictionary for a language as the system or the user names it
/// (`nl_NL.UTF-8`, `en-gb`, `pt`).
fn dictionary(name: &str) -> Option<&'static str> {
    let name = name.split(['.', '@']).next()?.trim().replace('_', "-").to_lowercase();
    let find = |n: &str| LANGUAGES.iter().find(|l| l.eq_ignore_ascii_case(n)).copied();
    let language = name.split('-').next()?;
    find(&name).or_else(|| find(language)).or(match language {
        "en" => Some("en-US"),
        "pt" => Some("pt-BR"),
        "no" | "nn" => Some("nb"),
        _ => None,
    })
}

/// The dictionaries for a list of languages, each once.
pub fn spelling_languages<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for d in names.into_iter().filter_map(dictionary) {
        if !found.iter().any(|f| f == d) {
            found.push(d.to_string());
        }
    }
    found
}

/// Checks these languages (from [`spelling_languages`]) in normal and
/// private pages; none: no spell checking.
pub fn set_spelling(languages: Vec<String>) {
    if CHECKED.with_borrow(|c| *c == languages) && !languages.is_empty() {
        return;
    }
    log::info!("spell checking: {}", if languages.is_empty() { "off".into() } else { languages.join(", ") });
    CHECKED.set(languages);
    crate::runtime::when_ready(|| {
        let contexts = [request_context_get_global_context(), crate::client::open_private_context()];
        contexts.iter().flatten().for_each(apply);
    });
}

/// The setting for a session's pages.
pub(crate) fn apply(context: &RequestContext) {
    CHECKED.with_borrow(|languages| set(context, languages));
}

pub(crate) fn turn_off(context: &RequestContext) {
    set(context, &[]);
}

fn set(context: &RequestContext, languages: &[String]) {
    if let Some(mut list) = list_value_create() {
        for (i, l) in languages.iter().enumerate() {
            list.set_string(i, Some(&l.as_str().into()));
        }
        let value = value_create().inspect(|v| {
            v.set_list(Some(&mut list));
        });
        crate::client::set_preference(context, "spellcheck.dictionaries", value);
    }
    let on = value_create().inspect(|v| {
        v.set_bool(!languages.is_empty() as _);
    });
    crate::client::set_preference(context, "browser.enable_spellchecking", on);
}

#[cfg(test)]
mod tests {
    use super::spelling_languages;

    #[test]
    fn languages() {
        assert_eq!(spelling_languages(["nl_NL.UTF-8", "nl_NL", "nl", "C"]), ["nl"]);
        assert_eq!(spelling_languages(["en_GB", "en"]), ["en-GB", "en-US"]);
        assert_eq!(spelling_languages(["de_AT@euro", "pt", "nn_NO", "xx"]), ["de", "pt-BR", "nb"]);
    }
}
