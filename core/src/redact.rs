//! Smart Redact's kinds (Imaging.cs Redact): what OCR'd text to black out. Patterns ported from .NET; the address
//! rule's labelled-field lookahead (`(?=...)`, which the `regex` crate doesn't do) is a label regex plus a plain scan
//! for the shortest value followed by a known label, `;`, `|` or the end of the line, with .NET's leftmost-first order.
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

pub struct Kind { pub name: &'static str, pub on_by_default: bool, matcher: Matcher }

enum Matcher { Re(Regex), Address }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit { pub first: usize, pub last: usize, pub kind: &'static str }

const SUFFIX: &str = "Street|St|Avenue|Ave|Road|Rd|Boulevard|Blvd|Drive|Dr|Lane|Ln|Way|Court|Ct|Circle|Cir|\
Parkway|Pkwy|Place|Pl|Highway|Hwy|Terrace|Ter|Trail|Trl|Square|Sq|Plaza|Plz|Loop|Pike|Freeway|Fwy";

// US states + DC + Canadian provinces/territories, matched case-sensitively so "in", "me", "ok" aren't states.
const REGIONS: &str = "AL|AK|AZ|AR|CA|CO|CT|DE|DC|FL|GA|HI|ID|IL|IN|IA|KS|KY|LA|ME|MD|MA|MI|MN|MS|MO|MT|NE|NV|NH|NJ|NM|NY|NC|ND|\
OH|OK|OR|PA|RI|SC|SD|TN|TX|UT|VT|VA|WA|WV|WI|WY|AB|BC|MB|NB|NL|NS|NT|NU|ON|PE|QC|SK|YT";

// Ticket/form fields ("Address: 8900 Main City: Springfield State / Province: KS"): redact the value, keep the label.
const FIELD_LABEL: &str = r"(?:Street\s+)?Address(?:\s+Line\s*\d)?|City|Town|State|Province|County|Region|Zip(?:\s*Code)?|Postal\s*Code|Post\s*Code";
const NEXT_LABEL: &str = "Address|Street|City|Town|State|Province|County|Region|Zip|Postal|Post|Country|Cube|Office|Location|Building|Floor|\
Room|Suite|Device|Phone|Mobile|Email|Name|Project|Caller|Priority|Description|Site|Department";

struct AddressRes { label: Regex, after_value: Regex, rest: Regex }

fn address_res() -> &'static AddressRes {
    static R: OnceLock<AddressRes> = OnceLock::new();
    R.get_or_init(|| AddressRes {
        label: Regex::new(&r"(?i)\b(?:FL)(?:\s*/\s*(?:FL))?\s*:\s*".replace("FL", FIELD_LABEL)).unwrap(),
        after_value: Regex::new(&r"(?i)^(?:\s+(?:NL)\b|\s*[;|]|\s*$)".replace("NL", NEXT_LABEL)).unwrap(),
        rest: Regex::new(&(r"(?i)\b\d{1,6}\s+([A-Za-z0-9.'-]+\s+){0,4}(SUF)\b\.?(\s*,?\s*(Suite|Ste|Apt|Unit|Bldg|#)\.?\s*[\w-]+)?".replace("SUF", SUFFIX)
            + r"|\bP\.?\s?O\.?\s+Box\s+\d+"
            + &r"|(?-i:\b[A-Z][a-z.'-]+(?:\s+[A-Z][a-z.'-]+){0,2},\s*(?:REG)\b(?:\s+\d{5}(?:-\d{4})?)?)".replace("REG", REGIONS))).unwrap(),
    })
}

/// A labelled field at or after `from`: (match start, value start, value end). The value is the shortest run of 1-60
/// characters other than `:;|` that is followed by a known label, `;`, `|` or the end of the line.
fn labelled_field(text: &str, mut from: usize) -> Option<(usize, usize, usize)> {
    let r = address_res();
    while let Some(m) = r.label.find_at(text, from) {
        let v = m.end();
        for (n, (i, c)) in text[v..].char_indices().enumerate() {
            if n >= 60 || ":;|".contains(c) { break; }
            let end = v + i + c.len_utf8();
            if r.after_value.is_match(&text[end..]) { return Some((m.start(), v, end)); }
        }
        // no value here: try the next place a label starts (the .NET engine moves on the same way)
        from = m.start() + text[m.start()..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Address spans (start, end) in leftmost-first order, as one .NET alternation would give them; for a labelled
/// field the span is just its value.
fn address_spans(text: &str) -> Vec<(usize, usize)> {
    let r = address_res();
    let (mut out, mut pos) = (Vec::new(), 0);
    while pos <= text.len() {
        let a = labelled_field(text, pos);
        let b = r.rest.find_at(text, pos);
        let (start, span, end) = match (a, b) {
            (Some((s, _, _)), Some(m)) if m.start() < s => (m.start(), (m.start(), m.end()), m.end()),
            (Some((s, vs, ve)), _) => (s, (vs, ve), ve),
            (None, Some(m)) => (m.start(), (m.start(), m.end()), m.end()),
            (None, None) => break,
        };
        out.push(span);
        pos = if end > start { end } else { end + 1 };
    }
    out
}

pub fn kinds() -> &'static [Kind] {
    static K: OnceLock<Vec<Kind>> = OnceLock::new();
    K.get_or_init(|| {
        let re = |p: &str| Matcher::Re(Regex::new(p).unwrap());
        let k = |name, matcher, on_by_default| Kind { name, on_by_default, matcher };
        vec![
            k("Emails", re(r"[\w.%+-]+@[\w-]+(\.[\w-]+)+"), true),
            k("Phone numbers", re(r"(\+?1[\s.-]?)?\(?\d{3}\)?[\s.-]?\d{3}[\s.-]?\d{4}|\+\d{1,3}([\s.-]?\d{2,4}){2,5}"), true),
            k("Addresses", Matcher::Address, true),
            k("Postal codes", re(r"\b\d{5}(-\d{4})?\b|\b[A-Za-z]\d[A-Za-z][ -]?\d[A-Za-z]\d\b"), true), // US ZIP / ZIP+4, Canada
            k("SSNs", re(r"\b\d{3}-\d{2}-\d{4}\b"), true),
            k("Card numbers", re(r"\b(\d[ -]?){13,16}\b"), true),
            k("IP addresses", re(r"\b\d{1,3}(\.\d{1,3}){3}\b|\b([0-9a-fA-F]{1,4}:){2,7}[0-9a-fA-F]{1,4}\b"), true),
            k("Keys and tokens", re(r"\b[A-Za-z0-9_\-]{32,}\b"), true),
            k("All numbers", re(r"\d([\d,.:/-]*\d)?"), false),
        ]
    })
}

/// OCR splits a line into words; join them with single spaces, match, and map each hit back to its word range.
pub fn find(words: &[&str], kinds: &[&Kind]) -> Vec<Hit> {
    let mut starts = Vec::with_capacity(words.len());
    let mut text = String::new();
    for (i, w) in words.iter().enumerate() {
        if i > 0 { text.push(' '); }
        starts.push(text.len());
        text.push_str(w);
    }
    let mut hits = Vec::new();
    for k in kinds {
        let spans: Vec<(usize, usize)> = match &k.matcher {
            Matcher::Re(r) => r.find_iter(&text).map(|m| (m.start(), m.end())).collect(),
            Matcher::Address => address_spans(&text),
        };
        for (s, e) in spans {
            let overlapping: Vec<usize> = (0..words.len()).filter(|&i| starts[i] < e && starts[i] + words[i].len() > s).collect();
            if let (Some(&first), Some(&last)) = (overlapping.first(), overlapping.last()) { hits.push(Hit { first, last, kind: k.name }); }
        }
    }
    hits
}

/// The ticked kinds in `redact.txt` (one name per line); every on-by-default kind when the file is missing.
pub fn load_enabled(path: &Path) -> Vec<String> {
    match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).lines().map(|l| l.trim_start_matches('\u{feff}').to_string()).filter(|l| !l.is_empty()).collect(),
        Err(_) => kinds().iter().filter(|k| k.on_by_default).map(|k| k.name.to_string()).collect(),
    }
}

/// Writes the ticked kinds. A write error is ignored (the choice just won't persist; it still applies this session).
pub fn save_enabled(path: &Path, names: &[String]) {
    if let Some(d) = path.parent() { let _ = std::fs::create_dir_all(d); }
    let _ = std::fs::write(path, names.iter().map(|n| format!("{n}\r\n")).collect::<String>());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn got(line: &str, kind: &str) -> String {
        let k = kinds().iter().find(|k| k.name == kind).unwrap();
        let words: Vec<&str> = line.split(' ').collect();
        find(&words, &[k]).iter().map(|h| format!("{}-{}", h.first, h.last)).collect::<Vec<_>>().join(",")
    }

    // Imaging.cs Redact.SelfTest, case for case.
    #[test] fn email() { assert_eq!(got("Contact jane.doe@example.com today", "Emails"), "1-1"); }
    #[test] fn phone() { assert_eq!(got("Call (206) 555-0134 now", "Phone numbers"), "1-2"); }
    #[test] fn ip() { assert_eq!(got("Server 10.20.30.40 is down", "IP addresses"), "1-1"); }
    #[test] fn token() { assert_eq!(got("token AbCdEf0123456789AbCdEf0123456789xyz here", "Keys and tokens"), "1-1"); }
    #[test] fn street_with_suite() { assert_eq!(got("Ship to 1200 Harbor St, Suite 100 today", "Addresses"), "2-6"); }
    #[test] fn po_box() { assert_eq!(got("Mail PO Box 42 please", "Addresses"), "1-3"); }
    #[test] fn city_state_zip() { assert_eq!(got("Springfield, IL 62701 office", "Addresses"), "0-2"); }
    #[test] fn form_fields() {
        assert_eq!(got("Project Name: Alpha Address: 1200 Harbor City: Springfield State / Province: NE Zip /", "Addresses"), "4-5,7-7,11-11");
    }
    #[test] fn postal_code_field() { assert_eq!(got("Postal Code: 62701 Cube / Office Location", "Addresses"), "2-2"); }
    #[test] fn address_field_to_end() { assert_eq!(got("Address: 77 Elm Ave", "Addresses"), "1-3"); }
    #[test] fn city_state_in_sentence() { assert_eq!(got("we visit Springfield, IL today", "Addresses"), "2-3"); }
    #[test] fn three_word_city() { assert_eq!(got("Salt Lake City, UT 84101", "Addresses"), "0-4"); }
    #[test] fn lowercase_words_are_not_states() { assert_eq!(got("Come in, me and you", "Addresses"), ""); }
    #[test] fn postal_codes() { assert_eq!(got("Zip 62701-2024 and K1A 0B1", "Postal codes"), "1-1,3-4"); }
    #[test] fn all_numbers() { assert_eq!(got("Total $1,234.56 for 3 items", "All numbers"), "1-1,3-3"); }
    #[test] fn step_list_is_no_address() { assert_eq!(got("Step 1 of 3 ways to go", "Addresses"), ""); }
    #[test] fn a_year_is_no_postal_code() { assert_eq!(got("Nothing to see in 2026", "Postal codes"), ""); }

    // More.
    #[test] fn field_value_stops_at_semicolon_and_pipe() {
        assert_eq!(got("City: Lincoln; State: NE | done", "Addresses"), "1-1,3-3");
    }
    #[test] fn kinds_in_order_and_defaults() {
        let names: Vec<&str> = kinds().iter().map(|k| k.name).collect();
        assert_eq!(names, ["Emails", "Phone numbers", "Addresses", "Postal codes", "SSNs", "Card numbers", "IP addresses", "Keys and tokens", "All numbers"]);
        assert!(kinds().iter().all(|k| k.on_by_default == (k.name != "All numbers")));
    }
    #[test] fn enabled_round_trip_and_defaults() {
        let dir = std::env::temp_dir().join("pounce-core-test-redact");
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("redact.txt");
        assert_eq!(load_enabled(&p).len(), 8, "missing file: every on-by-default kind");
        save_enabled(&p, &["Emails".to_string(), "SSNs".to_string()]);
        assert_eq!(load_enabled(&p), ["Emails", "SSNs"]);
    }
}
