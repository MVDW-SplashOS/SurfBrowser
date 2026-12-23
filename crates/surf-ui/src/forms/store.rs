//! Addresses (a file in the profile) and payment cards (the keyring; a file
//! only this user can read where there is none, as for passwords). The
//! card functions block: off the main thread.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::keyring::{self, Item};

const SCHEMA: &str = "com.splashos.Surf.Card";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Address {
    pub name: String,
    pub organization: String,
    /// Street and house number; more lines for the rest.
    pub street: String,
    pub postcode: String,
    pub city: String,
    pub state: String,
    /// ISO 3166 (`NL`).
    pub country: String,
    pub email: String,
    pub phone: String,
}

/// Codes and names.
pub fn countries() -> Vec<(&'static str, &'static str)> {
    let lines = include_str!("../../../../data/countries.tsv").lines().filter(|l| !l.starts_with('#'));
    let mut all: Vec<_> = lines.filter_map(|l| l.split_once('\t')).collect();
    all.sort_by_key(|(_, name)| *name);
    all
}

fn country_code(text: &str) -> String {
    let found = countries().into_iter().find(|(c, n)| c.eq_ignore_ascii_case(text) || n.eq_ignore_ascii_case(text));
    found.map(|(c, _)| c.to_string()).unwrap_or_default()
}

/// `Keizersgracht 12 a` → (`Keizersgracht`, `12`, `a`); also `12 Main St`.
fn split_street(line: &str) -> (String, String, String) {
    let line = line.trim();
    let digit = |w: &str| w.starts_with(|c: char| c.is_ascii_digit());
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.len() > 1 && digit(words[0]) {
        return (words[1..].join(" "), words[0].trim_end_matches(',').into(), String::new());
    }
    // the last number that has a street before it ("Plein 1945 3")
    let Some(i) = (1..words.len()).rev().find(|i| digit(words[*i])) else {
        return (line.into(), String::new(), String::new());
    };
    let end = words[i].find(|c: char| !c.is_ascii_digit()).unwrap_or(words[i].len());
    let (number, rest) = words[i].split_at(end);
    let mut addition = vec![rest.trim_start_matches('-')];
    addition.extend(&words[i + 1..]);
    addition.retain(|w| !w.is_empty());
    (words[..i].join(" ").trim_end_matches(',').into(), number.into(), addition.join(" "))
}

/// Given name, `van der`, family name.
fn split_name(name: &str) -> (String, String, String) {
    let words: Vec<&str> = name.split_whitespace().collect();
    let Some((given, rest)) = words.split_first() else { return Default::default() };
    let small = |w: &&&str| w.chars().all(|c| c.is_lowercase() || c == '\'');
    let prefix = rest.iter().take_while(small).count().min(rest.len().saturating_sub(1));
    (given.to_string(), rest[..prefix].join(" "), rest[prefix..].join(" "))
}

impl Address {
    /// What to show it as: two lines.
    pub fn lines(&self) -> (String, String) {
        let join = |parts: &[&str], with: &str| {
            parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(with)
        };
        let city = join(&[&self.postcode, &self.city], " ");
        let place = join(&[&self.street.replace('\n', ", "), &city], ", ");
        let first = [&self.name, &self.organization, &self.email].into_iter().find(|t| !t.is_empty());
        (first.cloned().unwrap_or_else(|| "No name".into()), place)
    }

    /// By the names of form fields (surf-engine's forms.rs).
    pub fn values(&self) -> BTreeMap<String, String> {
        let mut lines = self.street.lines().map(str::trim);
        let first = lines.next().unwrap_or_default();
        let second = lines.collect::<Vec<_>>().join(", ");
        let (street, number, addition) = split_street(first);
        let (given, prefix, family) = split_name(&self.name);
        let one_line = if second.is_empty() { first.to_string() } else { format!("{first}, {second}") };
        let all = [
            ("name", self.name.clone()),
            ("given-name", given),
            ("additional-name", prefix),
            ("family-name", family),
            ("organization", self.organization.clone()),
            ("street-address", self.street.clone()),
            ("one-line", one_line),
            ("address-line1", first.to_string()),
            ("address-line2", second),
            ("street", street),
            ("house-number", number),
            ("house-addition", addition),
            ("postal-code", self.postcode.clone()),
            ("address-level2", self.city.clone()),
            ("address-level1", self.state.clone()),
            ("country", self.country.clone()),
            ("email", self.email.clone()),
            ("tel", self.phone.clone()),
            ("tel-national", self.phone.clone()),
        ];
        all.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.to_string(), v)).collect()
    }

    /// From a form that was sent.
    pub fn from_values(v: &BTreeMap<String, String>) -> Self {
        let get = |k: &str| v.get(k).map(|t| t.trim().to_string()).unwrap_or_default();
        let join = |keys: &[&str], with: &str| {
            keys.iter().map(|k| get(k)).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(with)
        };
        let or = |a: String, b: String| if a.is_empty() { b } else { a };
        let first = join(&["address-line1", "house-number", "house-addition"], " ");
        let second = get("address-line2");
        let lines = if second.is_empty() { first } else { format!("{first}\n{second}") };
        Address {
            name: or(get("name"), join(&["given-name", "additional-name", "family-name"], " ")),
            organization: get("organization"),
            street: or(get("street-address"), lines),
            postcode: get("postal-code"),
            city: get("address-level2"),
            state: get("address-level1"),
            country: country_code(&or(get("country"), get("country-name"))),
            email: get("email"),
            phone: or(get("tel"), get("tel-national")),
        }
    }

    /// Whether it is `other` (written differently, or with less of it).
    pub fn same_place(&self, other: &Address) -> bool {
        let bare = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
        let same = |a: &str, b: &str| bare(a) == bare(b) || a.is_empty() || b.is_empty();
        same(&self.name, &other.name) && same(&self.street, &other.street) && same(&self.postcode, &other.postcode)
    }
}

fn address_file() -> PathBuf {
    crate::profiles::data_dir().join("addresses.json")
}

pub fn addresses() -> Vec<Address> {
    read(&address_file()).unwrap_or_else(|e| {
        log::warn!("addresses: {e}");
        Vec::new()
    })
}

pub fn save_addresses(all: &[Address]) -> Result<(), String> {
    write(&address_file(), all)
}

fn read<T: for<'a> Deserialize<'a>>(path: &Path) -> Result<Vec<T>, String> {
    match std::fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn write<T: Serialize>(path: &Path, all: &[T]) -> Result<(), String> {
    crate::passwords::store::write_private(path, all)
}

// ---- cards -----------------------------------------------------------------

/// A card without its number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub holder: String,
    pub last4: String,
    /// `04`, `2028`
    pub month: String,
    pub year: String,
    pub brand: &'static str,
    place: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewCard {
    pub holder: String,
    pub number: String,
    pub month: String,
    pub year: String,
}

#[derive(Clone, Debug, Default)]
pub struct Cards {
    pub cards: Vec<Card>,
    pub locked: bool,
    pub in_file: bool,
}

pub fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// Whether it can be a card's number (its last digit checks the others).
pub fn valid_number(number: &str) -> bool {
    let sum: u32 = number
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, b)| match (b - b'0') as u32 {
            d if i % 2 == 0 => d,
            d if d > 4 => d * 2 - 9,
            d => d * 2,
        })
        .sum();
    (12..=19).contains(&number.len()) && sum.is_multiple_of(10) && number.bytes().any(|b| b != b'0')
}

pub fn brand(number: &str) -> &'static str {
    let n = |len: usize| number.get(..len).and_then(|t| t.parse::<u32>().ok()).unwrap_or(0);
    match (n(1), n(2), n(4)) {
        (4, ..) => "Visa",
        (_, 51..=55, _) | (_, _, 2221..=2720) => "Mastercard",
        (_, 34 | 37, _) => "American Express",
        (_, 50 | 56..=59 | 67, _) | (_, _, 6304) => "Maestro",
        (_, 36 | 38 | 39, _) | (_, _, 3000..=3059) => "Diners Club",
        (_, 65, _) | (_, _, 6011) => "Discover",
        (_, _, 3528..=3589) => "JCB",
        (_, 62, _) => "UnionPay",
        _ => "Card",
    }
}

/// `4/28`, `04 / 2028` → (`04`, `2028`)
pub fn expiry(text: &str) -> Option<(String, String)> {
    let mut parts = text.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty());
    let (mut month, mut year) = match (parts.next()?, parts.next()) {
        (a, Some(b)) => (a, b),
        (a, None) if a.len() == 4 || a.len() == 6 => a.split_at(2),
        _ => return None,
    };
    // a month field's 2028-04
    if month.len() == 4 {
        std::mem::swap(&mut month, &mut year);
    }
    let m: u32 = month.parse().ok().filter(|m| (1..=12).contains(m))?;
    let y: u32 = year.parse().ok()?;
    let y = if year.len() == 2 { 2000 + y } else { y };
    (2000..2100).contains(&y).then(|| (format!("{m:02}"), y.to_string()))
}

impl NewCard {
    pub fn from_values(v: &BTreeMap<String, String>) -> Option<Self> {
        let get = |k: &str| v.get(k).cloned().unwrap_or_default();
        let number = digits(&get("cc-number"));
        let (month, year) =
            expiry(&get("cc-exp")).or_else(|| expiry(&format!("{}/{}", get("cc-exp-month"), get("cc-exp-year"))))?;
        valid_number(&number).then(|| NewCard { holder: get("cc-name").trim().to_string(), number, month, year })
    }

    fn public(&self, place: Option<String>) -> Card {
        Card {
            holder: self.holder.clone(),
            last4: self.number[self.number.len().saturating_sub(4)..].to_string(),
            month: self.month.clone(),
            year: self.year.clone(),
            brand: brand(&self.number),
            place,
        }
    }
}

impl Card {
    pub fn title(&self) -> String {
        format!("{} •••• {}", self.brand, self.last4)
    }

    pub fn expires(&self) -> String {
        format!("{}/{}", self.month, self.year.get(2..).unwrap_or_default())
    }

    pub fn same(&self, other: &NewCard) -> bool {
        other.number.ends_with(&self.last4) && brand(&other.number) == self.brand
    }

    /// For the form: by field name.
    pub fn values(&self, number: &str) -> BTreeMap<String, String> {
        let all = [
            ("cc-name", self.holder.as_str()),
            ("cc-number", number),
            ("cc-exp-month", &self.month),
            ("cc-exp-year", &self.year),
        ];
        all.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }
}

fn card_file() -> PathBuf {
    crate::profiles::data_dir().join("cards.json")
}

fn store_in(k: &keyring::Keyring, card: &NewCard) -> Result<(), String> {
    let c = card.public(None);
    // the same card saved again replaces the old one
    let (expires, label) = (format!("{}/{}", c.month, c.year), format!("{} (Surf)", c.title()));
    let mut attributes = vec![
        ("xdg:schema", SCHEMA),
        ("last4", c.last4.as_str()),
        ("brand", c.brand),
        ("holder", c.holder.as_str()),
        ("expires", expires.as_str()),
    ];
    attributes.extend(crate::profiles::keyring_attribute());
    k.store(&label, &attributes, &card.number)
}

const BRANDS: [&str; 9] =
    ["Visa", "Mastercard", "American Express", "Maestro", "Diners Club", "Discover", "JCB", "UnionPay", "Card"];

/// The cards there are; `unlock`: ask to open a closed keyring.
pub fn cards(unlock: bool) -> Result<Cards, String> {
    let path = card_file();
    let found = keyring::with(|k| {
        // saved while there was no keyring
        let moved: Vec<NewCard> = read(&path)?;
        if !moved.is_empty() {
            moved.iter().try_for_each(|c| store_in(k, c))?;
            write::<NewCard>(&path, &[])?;
        }
        let found = k.search(&crate::profiles::keyring_search(SCHEMA))?;
        let (mut items, mut locked) = (found.open, found.locked);
        if unlock && !locked.is_empty() {
            let opened = k.unlock(locked.clone())?;
            locked.retain(|i| !opened.contains(i));
            items.extend(opened);
        }
        let cards = items.iter().filter_map(|item| {
            let mut a = k.attributes(item).ok().filter(crate::profiles::owns)?;
            let mut take = |key: &str| a.remove(key).unwrap_or_default();
            let (month, year) = expiry(&take("expires"))?;
            let name = take("brand");
            Some(Card {
                holder: take("holder"),
                last4: take("last4"),
                month,
                year,
                brand: BRANDS.into_iter().find(|b| *b == name).unwrap_or("Card"),
                place: Some(item.as_str().to_string()),
            })
        });
        Ok(Cards { cards: cards.collect(), locked: !locked.is_empty(), in_file: false })
    });
    let mut found = match found {
        Err(e) if keyring::missing(&e) => {
            let cards = read::<NewCard>(&path)?.iter().map(|c| c.public(None)).collect();
            Cards { cards, locked: false, in_file: true }
        }
        other => other?,
    };
    found.cards.sort_by_cached_key(Card::title);
    Ok(found)
}

pub fn number(card: &Card) -> Result<String, String> {
    let Some(place) = &card.place else {
        let all = read::<NewCard>(&card_file())?;
        return all
            .into_iter()
            .find(|c| c.public(None) == *card)
            .map(|c| c.number)
            .ok_or("it is no longer saved".into());
    };
    keyring::with(|k| {
        let item = Item::try_from(place.clone()).map_err(|e| e.to_string())?;
        let secret = k.unlock(vec![item]).and_then(|open| k.secrets(open))?;
        let secret = secret.into_iter().next().ok_or("the keyring was not opened")?;
        String::from_utf8(secret).map_err(|e| e.to_string())
    })
}

/// Saves a card, in place of `old`.
pub fn save_card(card: &NewCard, old: Option<&Card>) -> Result<(), String> {
    let saved = match keyring::with(|k| store_in(k, card)) {
        Err(e) if keyring::missing(&e) => {
            let mut all = read::<NewCard>(&card_file())?;
            all.retain(|c| c.number != card.number && Some(&c.public(None)) != old);
            all.push(card.clone());
            return write(&card_file(), &all);
        }
        other => other,
    };
    saved?;
    // the keyring replaces an item with the same attributes; another is the old one
    let new = card.public(None);
    match old {
        Some(old) if Card { place: None, ..old.clone() } != new => delete_cards(std::slice::from_ref(old)),
        _ => Ok(()),
    }
}

pub fn delete_cards(cards: &[Card]) -> Result<(), String> {
    if cards.iter().any(|c| c.place.is_none()) {
        let mut all = read::<NewCard>(&card_file())?;
        all.retain(|c| !cards.contains(&c.public(None)));
        return write(&card_file(), &all);
    }
    if cards.is_empty() {
        return Ok(());
    }
    keyring::with(|k| {
        cards.iter().filter_map(|c| Item::try_from(c.place.clone()?).ok()).try_for_each(|item| k.delete(&item))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(v: &[(&str, &str)]) -> BTreeMap<String, String> {
        v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn streets_and_names() {
        let s = |t: &str| {
            let (a, b, c) = split_street(t);
            format!("{a}|{b}|{c}")
        };
        assert_eq!(s("Keizersgracht 12 a"), "Keizersgracht|12|a");
        assert_eq!(s("Keizersgracht 12-3"), "Keizersgracht|12|3");
        assert_eq!(s("Plein 1945 3B"), "Plein 1945|3|B");
        assert_eq!(s("221B Baker Street"), "Baker Street|221B|");
        assert_eq!(s("Dorpsplein"), "Dorpsplein||");
        let n = |t: &str| {
            let (a, b, c) = split_name(t);
            format!("{a}|{b}|{c}")
        };
        assert_eq!(n("Anna van der Berg"), "Anna|van der|Berg");
        assert_eq!(n("Anna Maria Smit"), "Anna||Maria Smit");
        assert_eq!(n("Anna"), "Anna||");
        assert_eq!(n(""), "||");
    }

    #[test]
    fn addresses_from_forms() {
        let a = Address::from_values(&map(&[
            ("given-name", "Anna"),
            ("additional-name", "van der"),
            ("family-name", "Berg"),
            ("address-line1", "Keizersgracht"),
            ("house-number", "12"),
            ("house-addition", "a"),
            ("postal-code", "1015 CX"),
            ("address-level2", "Amsterdam"),
            ("country", "Netherlands"),
        ]));
        assert_eq!(
            (a.name.as_str(), a.street.as_str(), a.country.as_str()),
            ("Anna van der Berg", "Keizersgracht 12 a", "NL")
        );
        assert_eq!(a.lines().1, "Keizersgracht 12 a, 1015 CX Amsterdam");
        let v = a.values();
        assert_eq!(
            (v["street"].as_str(), v["house-number"].as_str(), v["house-addition"].as_str()),
            ("Keizersgracht", "12", "a")
        );
        let typed =
            Address { name: "anna van der berg".into(), street: "Keizersgracht 12a".into(), ..Default::default() };
        assert!(a.same_place(&typed));
        assert!(!a.same_place(&Address { street: "Damrak 1".into(), ..typed }));
    }

    #[test]
    fn card_numbers() {
        assert!(valid_number("4242424242424242") && valid_number("378282246310005"));
        assert!(!valid_number("4242424242424241") && !valid_number("0000000000000000") && !valid_number("42"));
        assert_eq!(brand("5555555555554444"), "Mastercard");
        assert_eq!(brand("378282246310005"), "American Express");
        let both = |m: &str, y: &str| Some((m.to_string(), y.to_string()));
        assert_eq!(expiry("4/28"), both("04", "2028"));
        assert_eq!(expiry("04 / 2028"), both("04", "2028"));
        assert_eq!(expiry("2028-04"), both("04", "2028"));
        assert_eq!(expiry("0428"), both("04", "2028"));
        assert_eq!((expiry("13/28"), expiry(""), expiry("/")), (None, None, None));
        let v = map(&[("cc-number", "4242 4242 4242 4242"), ("cc-exp-month", "4"), ("cc-exp-year", "2028")]);
        let card = NewCard::from_values(&v).unwrap().public(None);
        assert_eq!((card.title().as_str(), card.expires().as_str()), ("Visa •••• 4242", "04/28"));
    }

    /// Run in a session with a Secret Service of its own.
    #[test]
    #[ignore]
    fn cards_in_the_keyring() {
        let new =
            NewCard { holder: "A".into(), number: "4242424242424242".into(), month: "04".into(), year: "2028".into() };
        save_card(&new, None).unwrap();
        let first = cards(true).unwrap();
        assert!(!first.in_file && first.cards.len() == 1);
        assert_eq!(number(&first.cards[0]).unwrap(), new.number);
        save_card(&NewCard { year: "2030".into(), ..new }, Some(&first.cards[0])).unwrap();
        let again = cards(true).unwrap().cards;
        assert_eq!((again.len(), again[0].year.as_str()), (1, "2030"));
        delete_cards(&again).unwrap();
        assert!(cards(true).unwrap().cards.is_empty());
    }

    #[test]
    fn every_brand() {
        for (number, name) in [
            ("4", "Visa"),
            ("2221", "Mastercard"),
            ("34", "American Express"),
            ("5018", "Maestro"),
            ("6304", "Maestro"),
            ("3000", "Diners Club"),
            ("36", "Diners Club"),
            ("6011", "Discover"),
            ("65", "Discover"),
            ("3530", "JCB"),
            ("62", "UnionPay"),
            ("9", "Card"),
        ] {
            assert_eq!(brand(&format!("{number:0<16}")), name, "{number}");
        }
        assert_eq!(expiry("1/2/3"), None);
    }

    #[test]
    fn cards_and_addresses_without_a_keyring() {
        let card = |number: &str| NewCard {
            holder: "Ann".into(),
            number: number.into(),
            month: "04".into(),
            year: "2030".into(),
        };
        let (visa, master) = (card("4242424242424242"), card("5555555555554444"));
        save_card(&visa, None).unwrap();
        let old = cards(false).unwrap();
        assert!(old.in_file && old.cards[0].same(&visa) && !old.cards[0].same(&master));
        assert_eq!(number(&old.cards[0]).unwrap(), visa.number);
        assert_eq!(old.cards[0].values("1")["cc-exp-year"], "2030");
        // changed: in place of the old one
        save_card(&master, Some(&old.cards[0])).unwrap();
        assert!(number(&old.cards[0]).unwrap_err().contains("no longer"));
        let new = cards(true).unwrap().cards;
        assert_eq!(new.len(), 1);
        delete_cards(&new).unwrap();
        delete_cards(&[]).unwrap();
        assert!(cards(false).unwrap().cards.is_empty());
        // one in a keyring that is not there
        let place = Some("/org/x".to_string());
        let away = Card { place, ..new[0].clone() };
        assert!(number(&away).is_err() && delete_cards(&[away]).is_err());
        // files that cannot be read
        std::fs::write(address_file(), "{").unwrap();
        assert!(addresses().is_empty());
        std::fs::remove_file(address_file()).unwrap();
        std::fs::create_dir_all(address_file()).unwrap();
        assert!(addresses().is_empty());
    }

    #[test]
    fn expiries() {
        assert_eq!(expiry("4/28"), Some(("04".into(), "2028".into())));
        assert_eq!(expiry("0428"), expiry("2028-04"));
        for bad in ["", "428", "13/28", "4/1999"] {
            assert_eq!(expiry(bad), None, "{bad}");
        }
    }
}
