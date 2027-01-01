//! Keys by which ads, titles, employers and places are compared. Nothing else computes them.

use std::collections::BTreeSet;

use dodai::validate::{invalid, max_chars};
use dodai::{Error, Result};

const MAX_URL: usize = 2_000;
/// Query parameters that say where a visitor came from, not which ad it is.
const TRACKING: [&str; 3] = ["trk", "refid", "trackingid"];
/// Fragments that name a part of the page and not an ad.
const PLACES: [&str; 7] = [
    "",
    "apply",
    "top",
    "main",
    "content",
    "details",
    "description",
];

/// Legal forms at the end of a company name.
const LEGAL_FORMS: [&str; 24] = [
    "gmbh", "mbh", "ag", "kg", "se", "co", "inc", "llc", "ltd", "limited", "plc", "corp", "sl",
    "slu", "sa", "sau", "sas", "sarl", "srl", "spa", "bv", "nv", "ab", "oy",
];
/// Words of a title that say how or for whom, not which job.
const MARKERS: [&str; 9] = [
    "remote",
    "remoto",
    "hybrid",
    "hibrido",
    "onsite",
    "presencial",
    "teletrabajo",
    "homeoffice",
    "mwd",
];
/// Parts of a marker such as `m/f/d` or `all genders`.
const GENDERS: [&str; 10] = ["m", "f", "d", "w", "x", "h", "gn", "div", "mujer", "hombre"];

/// A letter without its accent, for the Latin letters job ads use.
fn plain(c: char) -> &'static str {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => "a",
        'é' | 'è' | 'ê' | 'ë' => "e",
        'í' | 'ì' | 'î' | 'ï' => "i",
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => "o",
        'ú' | 'ù' | 'û' | 'ü' => "u",
        'ç' => "c",
        'ñ' => "n",
        'ß' => "ss",
        _ => "",
    }
}

/// Lowercase without accents and without characters that do not show.
pub fn fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    let shown = |c: &char| !is_hidden(*c) && !matches!(c, '\u{300}'..='\u{36f}' | '\u{fe0f}');
    for c in text.chars().filter(shown).flat_map(char::to_lowercase) {
        match plain(c) {
            "" => folded.push(c),
            letters => folded.push_str(letters),
        }
    }
    folded
}

/// The words of a text: letters, digits and the `+` and `#` of names such as `C++`.
fn words(folded: &str) -> impl Iterator<Item = &str> {
    folded
        .split(|c: char| !(c.is_alphanumeric() || c == '+' || c == '#'))
        .filter(|word| !word.is_empty())
}

/// A text with single spaces, for titles and cities.
pub fn text_key(text: &str) -> String {
    words(&fold(text)).collect::<Vec<_>>().join(" ")
}

/// A company name without punctuation and legal form.
pub fn employer_key(name: &str) -> String {
    let folded = fold(name).replace(['.', '\'', '’'], "");
    let all: Vec<_> = words(&folded).collect();
    let mut kept = all.as_slice();
    while let Some((last, rest)) = kept.split_last()
        && !rest.is_empty()
        && LEGAL_FORMS.contains(last)
    {
        kept = rest;
    }
    kept.join(" ")
}

/// The words that say which job a title is for.
pub fn title_words(title: &str) -> BTreeSet<String> {
    let title = fold(title).replace("on-site", "onsite");
    let outside = job_words(&outside_brackets(&title));
    if outside.is_empty() {
        // All of it is in brackets, or one was never closed.
        return job_words(&title.replace(['(', ')', '[', ']', '{', '}'], " "));
    }
    outside
}

fn outside_brackets(title: &str) -> String {
    let mut depth = 0_u32;
    title
        .chars()
        .map(|c| match c {
            '(' | '[' | '{' => {
                depth += 1;
                ' '
            }
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                ' '
            }
            c if depth == 0 => c,
            _ => ' ',
        })
        .collect()
}

fn job_words(text: &str) -> BTreeSet<String> {
    text.split_whitespace()
        .filter(|token| !(token.contains('/') && token.split('/').all(|p| GENDERS.contains(&p))))
        .flat_map(words)
        .filter(|word| !MARKERS.contains(word))
        .map(str::to_owned)
        .collect()
}

/// Whether two titles can be of one job: one has all words of the other, or they share most.
pub fn similar(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let shared = a.intersection(b).count();
    let all = a.len() + b.len() - shared;
    shared == a.len() || shared == b.len() || shared * 4 >= all * 3
}

/// What a URL says about the ad it leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// The same for every address of the same page.
    pub key: String,
    /// The site, in lowercase and without `www.`.
    pub host: String,
    /// The id of the ad, on sites where the address is known to hold it.
    pub external_id: Option<String>,
}

/// Reads the address of an ad. The error does not repeat it.
pub fn address(field: &str, url: &str) -> Result<Address> {
    max_chars(field, url, MAX_URL)
        .map_err(|error| error.with_hint("Send the address without its tracking parameters."))?;
    // Browsers drop some of these and read `\` as `/`, so the URL would not mean what it shows.
    if url
        .chars()
        .any(|c| c.is_whitespace() || is_hidden(c) || c == '\\')
    {
        return Err(invalid(
            field,
            "must not contain spaces, control or invisible characters, or backslashes",
        ));
    }
    let lower = url.to_ascii_lowercase();
    let scheme = ["https://", "http://"]
        .into_iter()
        .find(|scheme| lower.starts_with(scheme))
        .ok_or_else(|| {
            invalid(field, "must start with http:// or https://")
                .with_hint("Send the whole address, such as `https://example.com/jobs/1`.")
        })?;
    let rest = url.get(scheme.len()..).unwrap_or_default();
    let (authority, rest) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if authority.contains('@') {
        return Err(invalid(field, "must not contain a user name or password"));
    }
    let host = authority.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    if !host.contains(char::is_alphanumeric) {
        return Err(invalid(field, "must name a host such as example.com"));
    }
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.trim_end_matches('/');

    if (host == "linkedin.com" || host.ends_with(".linkedin.com"))
        && let Some(id) = linkedin_id(path, query)
    {
        return Ok(Address {
            key: format!("linkedin.com/jobs/view/{id}"),
            host: "linkedin.com".to_owned(),
            external_id: Some(id),
        });
    }
    let mut key = format!("{host}{path}{}", without_tracking(query));
    // What follows `:~:` tells the browser which words to mark.
    let fragment = fragment.split(":~:").next().unwrap_or_default();
    let (place, query) = match fragment.split_once('?') {
        Some(parts) => parts,
        None if fragment.contains('=') && !is_route(fragment) => ("", fragment),
        None => (fragment, ""),
    };
    let place = place.trim_end_matches('/');
    let query = without_tracking(query);
    let is_place = PLACES.contains(&place.to_ascii_lowercase().as_str());
    if !(is_place && query.is_empty()) {
        key.push('#');
        key.push_str(place);
        key.push_str(&query);
    }
    Ok(Address {
        key,
        host,
        external_id: None,
    })
}

/// The query with its `?`, without what says only where a visitor came from.
fn without_tracking(query: &str) -> String {
    let kept: Vec<_> = query
        .split('&')
        .filter(|pair| {
            let name = pair.split('=').next().unwrap_or_default();
            let name = name.to_ascii_lowercase();
            !(name.is_empty() || name.starts_with("utm_") || TRACKING.contains(&name.as_str()))
        })
        .collect();
    if kept.is_empty() {
        String::new()
    } else {
        format!("?{}", kept.join("&"))
    }
}

/// Whether a fragment leads to a page of its own, as in `#/jobs/7` or `#!/jobs/7`.
fn is_route(fragment: &str) -> bool {
    fragment.starts_with(['/', '!'])
}

/// The page of a URL key. Two ads can be on one, told apart by a fragment that may also say
/// nothing, so they are compared and not taken for one.
pub fn page(key: &str) -> &str {
    match key.split_once('#') {
        Some((page, fragment)) if !is_route(fragment) => page,
        _ => key,
    }
}

/// The number in `/jobs/view/<id>`, `/jobs/view/<words>-<id>` or `currentJobId=<id>`.
fn linkedin_id(path: &str, query: &str) -> Option<String> {
    let in_path = path
        .split_once("/jobs/view/")
        .and_then(|(_, rest)| rest.split('/').next()?.rsplit('-').next());
    let in_query = || {
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix("currentJobId="))
    };
    in_path
        .or_else(in_query)
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_owned)
}

/// The site an ad was found on. Its spelling must not make two sources of one.
pub fn source_key(source: &str) -> String {
    let key = fold(source.trim());
    let key = key.strip_prefix("www.").unwrap_or(&key);
    if key == "linkedin" {
        return "linkedin.com".to_owned();
    }
    key.to_owned()
}

/// Whether a character does not show or changes the order of others. The one that only makes an
/// emoji colourful is none.
fn is_hidden(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0e}'
            | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// Refuses characters that do not show. They can hide text from the person who approves it.
pub fn visible(field: &str, text: &str) -> Result<()> {
    if text.chars().any(is_hidden) {
        return Err(Error::invalid_input(
            field,
            format!("`{field}` must not contain control characters or invisible characters"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_page_has_one_key() {
        let key = |url: &str| address("url", url).unwrap().key;
        for url in [
            "https://www.example.com/jobs/1",
            "http://example.com/jobs/1/",
            "https://EXAMPLE.com/jobs/1?utm_source=mail&trk=x&refId=1&trackingId=2#apply",
            "https://example.com/jobs/1#utm_source=mail",
            "https://example.com/jobs/1#apply:~:text=Baker",
        ] {
            assert_eq!(key(url), "example.com/jobs/1", "{url}");
        }
        assert_eq!(
            key("https://example.com/j?ref=7&id=2"),
            "example.com/j?ref=7&id=2"
        );
        for url in ["/jobs/7/", "/jobs/7?utm_source=m"] {
            let url = format!("https://example.com/#{url}");
            assert_eq!(key(&url), "example.com#/jobs/7", "{url}");
        }
        // One page for two ads, or for one: that is for somebody to compare.
        let (a, b) = (
            key("https://example.com/#back"),
            key("https://example.com/#part-2"),
        );
        assert!(a != b && page(&a) == page(&b) && page(&a) == "example.com");
        assert_ne!(
            key("https://example.com/#/jobs/1"),
            key("https://example.com/#/jobs/2")
        );
        assert_ne!(
            key("https://example.com/Jobs/A"),
            key("https://example.com/jobs/a")
        );
    }

    #[test]
    fn linkedin_addresses_have_their_id() {
        for url in [
            "https://www.linkedin.com/jobs/view/4012345678",
            "https://es.linkedin.com/jobs/view/rust-developer-at-example-4012345678?trk=abc",
            "https://www.linkedin.com/jobs/search/?currentJobId=4012345678&keywords=rust",
            "https://www.linkedin.com/jobs/view/4012345678/?refId=zz",
        ] {
            let address = address("url", url).unwrap();
            assert_eq!(address.external_id.as_deref(), Some("4012345678"), "{url}");
            assert_eq!(address.key, "linkedin.com/jobs/view/4012345678");
        }
        let other = address("url", "https://linkedin.com.example.org/jobs/view/1").unwrap();
        assert_eq!(other.external_id, None);
    }

    #[test]
    fn a_url_that_is_no_address_is_refused_without_repeating_it() {
        for url in [
            "",
            "SECRET",
            "javascript:SECRET",
            "file:///SECRET",
            "https://",
            "https://user:SECRET@example.com/",
            "https://example.com/SECRET x",
            "https://example.com\\SECRET",
            "https://exam\u{200b}ple.com/SECRET",
        ] {
            let error = address("url", url).unwrap_err();
            assert!(!format!("{error:?}").contains("SECRET"), "{url}");
        }
    }

    #[test]
    fn titles_are_compared_by_the_words_that_matter() {
        let is_similar = |a: &str, b: &str| similar(&title_words(a), &title_words(b));
        for (a, b) in [
            ("Backend Engineer (m/f/d)", "Backend Engineer"),
            ("Backend Engineer w/m/d", "backend engineer - Remote"),
            ("Técnico de Sistemas", "Tecnico de sistemas (Madrid)"),
            ("Senior Backend Engineer", "Backend Engineer"),
            ("Platform Team Lead Cloud", "Platform Team Lead Cloud EMEA"),
            ("C++ Developer", "Developer C++ (on-site)"),
            ("T\u{e9}cnico de Sistemas", "Te\u{301}cnico de Sistemas"),
            ("Backend Engineer", "Back\u{200b}end Engineer"),
            ("Backend Engineer", "[Backend Engineer] Remote"),
            ("Backend Engineer", "(Urgent Backend Engineer"),
        ] {
            assert!(is_similar(a, b), "{a} / {b}");
        }
        for (a, b) in [
            ("Backend Engineer", "Frontend Engineer"),
            ("C++ Developer", "C# Developer"),
            ("(Remote)", "Backend Engineer"),
            ("(Office Manager)", "Backend Engineer"),
            ("Data Engineer Berlin", "Data Analyst Berlin"),
        ] {
            assert!(!is_similar(a, b), "{a} / {b}");
        }
    }

    #[test]
    fn a_legal_form_does_not_make_another_employer() {
        for name in [
            "Example",
            "EXAMPLE GmbH",
            "Example GmbH & Co. KG",
            "Example, S.L.",
            "Éxample Inc.",
        ] {
            assert_eq!(employer_key(name), "example", "{name}");
        }
        assert_eq!(employer_key("SE"), "se");
        assert_ne!(employer_key("Example Labs"), employer_key("Example"));
    }

    #[test]
    fn hidden_characters_are_refused() {
        visible("x", "Größe, 日本\n\tok").unwrap();
        for text in [
            "a\u{200b}b",
            "a\u{202e}b",
            "a\u{0}b",
            "a\u{e0041}b",
            "a\u{1b}[31m",
            "a\u{3164}b",
            "a\u{e0100}b",
        ] {
            assert!(visible("x", text).is_err());
        }
    }
}
