//! Address and payment card forms, as logins.rs does sign-in forms: a
//! script in each web page tells the UI ([`set_form_handler`]) when the user
//! goes into a field of one, and what it was sent with; the UI offers the
//! saved ones and fills the one picked in ([`WebView::fill_form`]).
//!
//! Fields go by the names of HTML's `autocomplete`, which the page gives or
//! which are found by the field's name and label, plus `house-number` and
//! `house-addition` (a field of their own in many Dutch and German forms).

use std::cell::RefCell;
use std::collections::BTreeMap;

use cef::*;

use crate::logins::{FIELDS_JS, place, web_origin};
use crate::webview::WebView;

pub(crate) const FORM: &str = "surf-form";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormKind {
    Address,
    Card,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FormEvent {
    /// The user went into a field, at this place in the view (None: in a
    /// frame of another site).
    Field { origin: String, kind: FormKind, at: Option<(i32, i32, i32, i32)> },
    /// Out of it again, or typing.
    Left,
    /// A form was sent with these values.
    Submitted { origin: String, kind: FormKind, values: BTreeMap<String, String> },
}

type Handler = Box<dyn Fn(&WebView, FormEvent)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

/// Who keeps addresses and cards (normal and private pages; never Tor's).
pub fn set_form_handler(f: impl Fn(&WebView, FormEvent) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

const KINDS_JS: &str = r#"
  const shown = new WeakSet();
  const known = new Set(['name', 'given-name', 'additional-name', 'family-name', 'organization', 'street-address',
    'address-line1', 'address-line2', 'address-level1', 'address-level2', 'postal-code', 'country', 'country-name',
    'tel', 'tel-national', 'email', 'cc-name', 'cc-number', 'cc-exp', 'cc-exp-month', 'cc-exp-year', 'cc-csc']);
  // by the field's name and label, the more telling ones first
  const hints = [
    [null, /search|zoek|coupon|promo|voucher|captcha|one.?time|\botp\b|user.?name|gebruikersnaam|iban|message|comment/],
    ['cc-csc', /\bcvc|\bcvv|\bcsc\b|security.?code|beveiligingscode|prüfnummer|cryptogramme/],
    ['cc-name', /card.?holder|(name|naam).{0,9}(card|kaart)|card.?name|cc.?name|karteninhaber|titulaire/],
    ['cc-number', /card.?(number|num\b|no\b|nr\b)|cc.?num|credit.?card|kaartnummer|kartennummer|num[eé]ro de (la )?carte/],
    ['cc-exp', /\bmm ?[\/-] ?(yy|jj|aa)/],
    ['cc-exp-month', /exp.{0,16}(month|maand|monat|\bmm\b)|(month|maand|monat).{0,12}(exp|verval)|cc.?month/],
    ['cc-exp-year', /exp.{0,16}(year|jaar|jahr|\byy)|(year|jaar|jahr).{0,12}(exp|verval)|cc.?year/],
    ['cc-exp', /expir|exp.?date|vervaldatum|geldig tot|gültig bis|\bmm ?\/ ?(yy|jj|aa)/],
    ['email', /e.?mail/],
    ['tel', /phone|mobile|telefo|mobiel|handy|\btel\b|t[eé]l[eé]phone/],
    ['postal-code', /post.?code|postal|\bzip|\bplz\b|postleitzahl/],
    ['house-addition', /toevoeging|addition|hausnummerzusatz|house.{0,9}suffix/],
    ['house-number', /hou?se?.?(number|num|no|nr)\b|huis.?(nummer|nr)|haus.?(nummer|nr)/],
    ['given-name', /first.?name|given.?name|forename|voornaam|vorname|pr[eé]nom|\bfname/],
    ['additional-name', /tussenvoegsel|middle.?name/],
    ['family-name', /last.?name|family.?name|surname|achternaam|nachname|nom de famille|\blname/],
    ['organization', /company|organi[sz]ation|bedrijf|firma|soci[eé]t[eé]/],
    ['country', /country|\bland\b|\bpays\b/],
    ['address-level1', /\bstate\b|province|provincie|\bregion|county|bundesland/],
    ['address-level2', /\bcity|\btown\b|plaats|\bort\b|\bstadt\b|\bville\b|locality/],
    ['address-line2', /(address|adres|street).{0,9}2|apartment|\bapt\b|suite/],
    ['address-line1', /street|straat|stra(ß|ss)e|address|adres|anschrift|\brue\b/],
    ['name', /full.?name|your.?name|\bnaa?me?\b|recipient|ontvanger/],
  ];
  const isField = i => (i instanceof HTMLInputElement && ['text', 'email', 'tel', 'number', 'month', ''].includes(type(i)))
    || i instanceof HTMLSelectElement || i instanceof HTMLTextAreaElement;
  const nameOf = i => {
    if (!isField(i) || i.disabled || i.readOnly) return null;
    const told = auto(i).split(/\s+/).pop();
    if (known.has(told)) return told;
    if (/password|one-time|username/.test(told)) return null;
    const label = i.labels && i.labels[0] ? i.labels[0].textContent : '';
    // (firstName and first_name read as words)
    const text = [i.name, i.id, i.placeholder, i.getAttribute('aria-label'), label].filter(Boolean).join(' | ')
      .replace(/([a-z])([A-Z])/g, '$1 $2').replace(/_/g, ' ').slice(0, 400).toLowerCase();
    const hint = hints.find(([, re]) => re.test(text));
    return hint ? hint[0] : null;
  };
  const fieldsOf = scope => {
    const found = [];
    for (const i of scope.querySelectorAll('input, select, textarea')) {
      const name = visible(i) && nameOf(i);
      if (name) found.push([name, i]);
    }
    return found;
  };
  const isCard = name => name.startsWith('cc-');
  // what the form is, for a field of it; one alone is no address form
  const kindOf = (name, fields) => {
    if (isCard(name)) return fields.some(([n]) => n === 'cc-number') || /^cc-(exp|name)/.test(name) ? 'card' : null;
    const names = new Set(fields.map(([n]) => n).filter(n => !isCard(n)));
    const place = ['street-address', 'address-line1', 'postal-code', 'address-level2'].some(n => names.has(n));
    return place && names.size >= 3 ? 'address' : null;
  };
  const letters = [...'ABCDEFGHIJKLMNOPQRSTUVWXYZ'];
  // the code of a country written out, in English, the page's or the user's language
  const codeOf = text => /^[a-z]{2}$/i.test(text) ? text.toUpperCase()
    : letters.flatMap(a => letters.map(b => a + b)).find(c => regions(c).includes(text.toLowerCase())) || '';
  const regions = code => ['en', document.documentElement.lang || 'en', navigator.language].map(l => {
    try { return new Intl.DisplayNames([l], { type: 'region' }).of(code).toLowerCase(); } catch (e) { return ''; }
  });
"#;

const WATCH_JS: &str = r#"(function (report) {
  FIELDS
  const send = (kind, data) => report(JSON.stringify({ kind, ...data }));
  let inField = null;
  const leave = () => { if (inField) { inField = null; send('left'); } };
  const enter = e => {
    const i = e.composedPath()[0];
    if (!e.isTrusted || (e.type === 'focusin' && !navigator.userActivation.isActive)) return;
    const name = isField(i) && nameOf(i);
    const form = name && name !== 'cc-csc' && kindOf(name, fieldsOf(scopeOf(i)));
    // (a select shows its own list)
    if (form && !(i instanceof HTMLSelectElement)) { inField = i; send('field', { form, at: place(i) }); } else leave();
  };
  document.addEventListener('focusin', enter, true);
  document.addEventListener('click', enter, true);
  for (const e of ['focusout', 'input', 'scroll']) document.addEventListener(e, leave, true);

  let last = '';
  const sent = scope => {
    const fields = fieldsOf(scope), sets = { address: {}, card: {} };
    for (const [name, i] of fields) {
      // never the security code
      if (name === 'cc-csc') continue;
      let value = i.value.trim();
      if (i instanceof HTMLSelectElement && i.selectedOptions[0] && !isCard(name) && !/^[A-Za-z]{2}$/.test(value))
        value = i.selectedOptions[0].textContent.trim();
      if (name.startsWith('country')) value = codeOf(value);
      const set = sets[isCard(name) ? 'card' : 'address'];
      if (value && !(name in set)) set[name] = value;
    }
    for (const form of ['address', 'card']) {
      const values = sets[form], names = Object.keys(values);
      const whole = form === 'card' ? values['cc-number']
        : names.length >= 4 && (values['street-address'] || values['address-line1'] || values['house-number']);
      const now = form + JSON.stringify(values);
      if (whole && now !== last) { last = now; send('sent', { form, values }); }
    }
  };
  document.addEventListener('submit', e => { if (e.isTrusted) sent(e.composedPath()[0]); }, true);
  document.addEventListener('click', e => {
    if (!e.isTrusted) return;
    const b = e.composedPath().find(n => n instanceof Element
      && n.matches('button:not([type=button]), input[type=submit], input[type=image]'));
    if (b) sent(b.form || b.getRootNode());
  }, true);
})"#;

const FILL_JS: &str = r#"(function (origin, values) {
  if (location.origin !== origin) return;
  FIELDS
  let target = document.activeElement;
  while (target && target.shadowRoot && target.shadowRoot.activeElement) target = target.shadowRoot.activeElement;
  if (!target || !isField(target)) return;
  const tell = i => {
    i.dispatchEvent(new InputEvent('input', { bubbles: true, composed: true, inputType: 'insertReplacementText' }));
    i.dispatchEvent(new Event('change', { bubbles: true }));
  };
  const put = (i, value) => {
    // what the user typed stays, but for the field they picked in
    if (!value || i.value === value || (i.value && i !== target)) return;
    const type = i instanceof HTMLTextAreaElement ? HTMLTextAreaElement : HTMLInputElement;
    Object.getOwnPropertyDescriptor(type.prototype, 'value').set.call(i, value);
    tell(i);
  };
  const choose = (i, wanted) => {
    const same = wanted.filter(Boolean).map(w => w.toLowerCase());
    const option = [...i.options].find(o => same.includes(o.value.trim().toLowerCase()))
      || [...i.options].find(o => same.includes(o.textContent.trim().toLowerCase()));
    if (!option || option.selected) return;
    option.selected = true;
    tell(i);
  };
  const fields = fieldsOf(scopeOf(target)), names = new Set(fields.map(([n]) => n));
  const month = values['cc-exp-month'] || '', year = values['cc-exp-year'] || '';
  const card = 'cc-number' in values;
  for (const [name, i] of fields) {
    if (isCard(name) !== card || name === 'cc-csc') continue;
    if (i instanceof HTMLSelectElement) {
      if (name.startsWith('country')) choose(i, [values.country, ...regions(values.country)]);
      else if (name === 'cc-exp-month') choose(i, [month, String(+month)]);
      else if (name === 'cc-exp-year') choose(i, [year, year.slice(2)]);
      else choose(i, [values[name]]);
      continue;
    }
    let value = values[name];
    const text = (i.placeholder || '').toLowerCase();
    if (name === 'cc-exp') {
      const long = /y{4}|j{4}|a{4}/.test(text) || (i.maxLength >= 7 && !/\b(yy|jj|aa)\b/.test(text));
      value = type(i) === 'month' ? year + '-' + month : month + '/' + (long ? year : year.slice(2));
    } else if (name === 'cc-exp-year' && (i.maxLength === 2 || /^\W*(yy|jj|aa)\W*$/.test(text))) value = year.slice(2);
    else if (name.startsWith('country')) value = regions(values.country)[0] && new Intl.DisplayNames(
      [document.documentElement.lang || 'en'], { type: 'region' }).of(values.country);
    else if (name === 'address-line1' && names.has('house-number')) value = values.street;
    else if (name === 'house-number' && !names.has('house-addition'))
      value = [values['house-number'], values['house-addition']].filter(Boolean).join(' ');
    else if (name === 'address-line1' && !names.has('address-line2')) value = values['one-line'];
    else if (name === 'street-address' && !(i instanceof HTMLTextAreaElement)) value = values['one-line'];
    else if (name === 'family-name' && !names.has('additional-name'))
      value = [values['additional-name'], values['family-name']].filter(Boolean).join(' ');
    put(i, value);
  }
})"#;

fn with_fields(code: &str) -> String {
    code.replace("FIELDS\n", &format!("{FIELDS_JS}{KINDS_JS}"))
}

pub(crate) fn watch_js() -> String {
    with_fields(WATCH_JS)
}

fn parse(json: &str, origin: String, scale: f64) -> Option<FormEvent> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let kind = || match v["form"].as_str()? {
        "address" => Some(FormKind::Address),
        "card" => Some(FormKind::Card),
        _ => None,
    };
    Some(match v["kind"].as_str()? {
        "left" => FormEvent::Left,
        "field" => FormEvent::Field { origin, kind: kind()?, at: place(&v["at"], scale) },
        "sent" => {
            let values = v["values"].as_object()?.iter();
            let values = values.filter_map(|(k, v)| Some((k.clone(), v.as_str()?.chars().take(300).collect())));
            FormEvent::Submitted { origin, kind: kind()?, values: values.take(30).collect() }
        }
        _ => return None,
    })
}

/// Browser: a frame's report. True when the message was one.
pub(crate) fn on_browser_message(view: Option<WebView>, frame: Option<&Frame>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != FORM {
        return false;
    }
    let (Some(view), Some(frame), Some(args)) = (view, frame, message.argument_list()) else { return true };
    let Some(origin) = web_origin(&CefString::from(&frame.url()).to_string()).filter(|_| !view.is_tor()) else {
        return true;
    };
    let Some(event) = parse(&CefString::from(&args.string(0)).to_string(), origin, view.scale().max(0.1)) else {
        return true;
    };
    if matches!(event, FormEvent::Field { .. }) {
        view.set_form_frame(Some(frame.clone()));
    }
    HANDLER.with_borrow(|h| {
        if let Some(h) = h {
            h(&view, event);
        }
    });
    true
}

pub(crate) fn fill(frame: &Frame, origin: &str, values: &BTreeMap<String, String>) {
    if web_origin(&CefString::from(&frame.url()).to_string()).as_deref() != Some(origin) {
        return;
    }
    let args = serde_json::json!([origin, values]).to_string();
    let code = format!("{}(...{args})", with_fields(FILL_JS));
    frame.execute_java_script(Some(&code.as_str().into()), Some(&FORM.into()), 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events() {
        let o = || "https://shop.example".to_string();
        assert_eq!(
            parse(r#"{"kind":"field","form":"card","at":[10,20,200,40]}"#, o(), 2.0),
            Some(FormEvent::Field { origin: o(), kind: FormKind::Card, at: Some((5, 10, 100, 20)) })
        );
        assert_eq!(parse(r#"{"kind":"field","form":"x","at":null}"#, o(), 1.0), None);
        let sent = parse(r#"{"kind":"sent","form":"address","values":{"name":"A","x":1}}"#, o(), 1.0);
        let values = [("name".to_string(), "A".to_string())].into();
        assert_eq!(sent, Some(FormEvent::Submitted { origin: o(), kind: FormKind::Address, values }));
    }
}
