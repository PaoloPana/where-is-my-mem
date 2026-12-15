//! Translations of the interface. English is written in the code and is
//! the key of every other language: `tr!("Delete")` is "Delete" in English
//! and its entry in the catalog of the language in use otherwise.
//!
//! The language is set once at start, from the settings or the language
//! of the system, and again when the settings are saved.

mod italian;

use std::fmt::{Display, Write};

use serde::{Deserialize, Serialize};

/// A language the interface is translated into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    English,
    Italian,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::English, Language::Italian];

    /// The name of the language, written in that language.
    pub fn name(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Italian => "Italiano",
        }
    }

    /// The language of a locale name such as `it_IT.UTF-8`, `it-CH` or
    /// `en`; None for a language that is not translated.
    pub fn from_locale(locale: &str) -> Option<Language> {
        let code = locale
            .split(['_', '-', '.', '@'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match code.as_str() {
            "en" => Some(Language::English),
            "it" => Some(Language::Italian),
            _ => None,
        }
    }

    /// The language of the system, from its preferred languages in order;
    /// English when none of them is translated.
    pub fn of_system() -> Language {
        sys_locale::get_locales()
            .find_map(|locale| Language::from_locale(&locale))
            .unwrap_or_default()
    }

    /// Character between the units and the decimals of a number.
    pub fn decimal_separator(self) -> char {
        match self {
            Language::English => '.',
            Language::Italian => ',',
        }
    }

    /// Character between groups of three digits.
    pub fn thousands_separator(self) -> char {
        match self {
            Language::English => ',',
            Language::Italian => '.',
        }
    }

    fn translate(self, text: &'static str) -> &'static str {
        match self {
            Language::English => text,
            Language::Italian => italian::translate(text).unwrap_or(text),
        }
    }
}

/// The language chosen in the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LanguageSetting {
    /// The language of the system, when it is translated.
    #[default]
    System,
    English,
    Italian,
}

impl LanguageSetting {
    pub const ALL: [LanguageSetting; 3] = [
        LanguageSetting::System,
        LanguageSetting::English,
        LanguageSetting::Italian,
    ];

    pub fn resolve(self) -> Language {
        match self {
            LanguageSetting::System => Language::of_system(),
            LanguageSetting::English => Language::English,
            LanguageSetting::Italian => Language::Italian,
        }
    }

    /// The next choice, after the last the first.
    pub fn next(self) -> Self {
        let index = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

// The language in use. Tests keep one per thread, so that a test can
// switch language without changing the text other tests see.
#[cfg(not(test))]
mod current {
    use std::sync::atomic::{AtomicU8, Ordering};

    use super::Language;

    static CURRENT: AtomicU8 = AtomicU8::new(0);

    pub fn get() -> Language {
        Language::ALL
            .get(usize::from(CURRENT.load(Ordering::Relaxed)))
            .copied()
            .unwrap_or_default()
    }

    pub fn set(language: Language) {
        let index = Language::ALL.iter().position(|&l| l == language);
        CURRENT.store(index.unwrap_or(0) as u8, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod current {
    use std::cell::Cell;

    use super::Language;

    thread_local! {
        static CURRENT: Cell<Language> = const { Cell::new(Language::English) };
    }

    pub fn get() -> Language {
        CURRENT.with(Cell::get)
    }

    pub fn set(language: Language) {
        CURRENT.with(|c| c.set(language));
    }
}

/// The language the interface is shown in.
pub fn language() -> Language {
    current::get()
}

/// Shows the interface in `language` from now on.
pub fn set_language(language: Language) {
    current::set(language);
}

/// `text` in the language in use. Prefer the `tr!` macro, which also
/// fills in placeholders; this is for texts marked with `tr_key!`.
pub fn translate(text: &'static str) -> &'static str {
    language().translate(text)
}

/// Replaces the placeholders of `template` with `args`: each `{}` takes
/// the next argument, `{0}`, `{1}`… take that one, so a translation can
/// put them in another order.
pub fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16 * args.len());
    let mut next = 0;
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inside = &after[..end];
        let index = if inside.is_empty() {
            next += 1;
            Some(next - 1)
        } else {
            inside.parse::<usize>().ok()
        };
        match index.and_then(|i| args.get(i)) {
            Some(arg) => {
                let _ = write!(out, "{arg}");
            }
            None => out.push_str(&rest[start..start + end + 2]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Translates a text written in English: `tr!("Settings")` gives a
/// `&'static str`; with arguments, `tr!("Saved to {}", path)` fills its
/// placeholders and gives a `String`.
macro_rules! tr {
    ($text:literal $(,)?) => {
        $crate::i18n::translate($text)
    };
    ($text:literal, $($arg:expr),+ $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::translate($text),
            &[$(&$arg as &dyn ::std::fmt::Display),+],
        )
    };
}

/// Marks a text to translate later with `i18n::translate`, where `tr!` cannot be
/// used, as in a constant.
macro_rules! tr_key {
    ($text:literal) => {
        $text
    };
}

pub(crate) use {tr, tr_key};

/// `one` when `n` is 1, `many` otherwise, with `n` filled in.
pub fn plural(n: u64, one: &'static str, many: &'static str) -> String {
    let template = if n == 1 {
        translate(one)
    } else {
        translate(many)
    };
    fill(template, &[&n])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    #[test]
    fn placeholders_are_filled_in_order_or_by_index() {
        assert_eq!(fill("{} of {}", &[&1, &"two"]), "1 of two");
        assert_eq!(fill("{1} before {0}", &[&"a", &"b"]), "b before a");
        assert_eq!(fill("no args {x}", &[]), "no args {x}");
        assert_eq!(fill("open {", &[&1]), "open {");
    }

    #[test]
    fn locales_name_their_language() {
        assert_eq!(
            Language::from_locale("it_IT.UTF-8"),
            Some(Language::Italian)
        );
        assert_eq!(Language::from_locale("it-CH"), Some(Language::Italian));
        assert_eq!(Language::from_locale("en_US"), Some(Language::English));
        assert_eq!(Language::from_locale("EN"), Some(Language::English));
        assert_eq!(Language::from_locale("fr_FR"), None);
        assert_eq!(Language::from_locale("C"), None);
    }

    #[test]
    fn the_language_is_switched_with_its_texts() {
        assert_eq!(tr!("Settings"), "Settings");
        set_language(Language::Italian);
        assert_eq!(tr!("Settings"), "Impostazioni");
        assert_eq!(plural(1u64, "{} file", "{} files"), "1 file");
        set_language(Language::English);
        assert_eq!(plural(2u64, "{} file", "{} files"), "2 files");
    }

    /// Every literal given to `tr!`, `tr_key!` or `plural` in the sources.
    fn texts_in_sources() -> BTreeSet<String> {
        fn walk(dir: &Path, texts: &mut BTreeSet<String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, texts);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let source = fs::read_to_string(&path).unwrap();
                    collect(&source, texts);
                }
            }
        }
        let mut texts = BTreeSet::new();
        walk(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut texts,
        );
        texts
    }

    /// The string literals right after each `tr!(`, `tr_key!(` and
    /// `plural(`, skipping its first argument.
    fn collect(source: &str, texts: &mut BTreeSet<String>) {
        // Spelled in pieces, so that the scan does not find these markers.
        let markers = [
            concat!("tr", "!("),
            concat!("tr_key", "!("),
            concat!("plural", "("),
        ];
        for marker in markers {
            for (at, _) in source.match_indices(marker) {
                let mut rest = &source[at + marker.len()..];
                let literals = if marker.starts_with("plural") {
                    // Skip the count, up to the first comma.
                    match rest.find(',') {
                        Some(comma) => rest = &rest[comma + 1..],
                        None => continue,
                    }
                    2
                } else {
                    1
                };
                for _ in 0..literals {
                    rest = rest.trim_start();
                    let Some(body) = rest.strip_prefix('"') else {
                        break;
                    };
                    let (text, len) = literal(body);
                    texts.insert(text);
                    rest = body[len + 1..].trim_start();
                    rest = rest.strip_prefix(',').unwrap_or(rest);
                }
            }
        }
    }

    /// The text of a string literal whose opening quote is cut off, and
    /// the length of its source up to the closing quote.
    fn literal(body: &str) -> (String, usize) {
        let mut text = String::new();
        let mut chars = body.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return (text, i),
                '\\' => match chars.next() {
                    Some((_, 'n')) => text.push('\n'),
                    Some((_, other)) => text.push(other),
                    None => break,
                },
                c => text.push(c),
            }
        }
        panic!("unterminated literal: {body:.40}");
    }

    fn placeholders(text: &str) -> usize {
        text.matches('{').count()
    }

    #[test]
    fn every_text_has_an_italian_translation() {
        let texts = texts_in_sources();
        assert!(texts.len() > 100, "found only {} texts", texts.len());
        let mut missing = Vec::new();
        for text in &texts {
            match italian::translate(text) {
                Some(it) if placeholders(it) == placeholders(text) => {}
                Some(it) => missing.push(format!("{text:?} -> {it:?}: placeholders differ")),
                None => missing.push(format!("{text:?}")),
            }
        }
        assert!(
            missing.is_empty(),
            "missing or wrong:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn no_text_is_translated_twice() {
        let mut seen = BTreeSet::new();
        for (key, _) in italian::ENTRIES {
            assert!(seen.insert(key), "{key:?} is translated twice");
        }
    }

    #[test]
    fn every_italian_translation_is_used() {
        let texts = texts_in_sources();
        let unused: Vec<_> = italian::ENTRIES
            .iter()
            .map(|(key, _)| *key)
            .filter(|key| !texts.contains(*key))
            .collect();
        assert!(unused.is_empty(), "unused translations: {unused:?}");
    }
}
