//! What people call the languages of this computer.

use std::{fs, path::Path};

/// The descriptions of all languages that the system could have.
const DESCRIPTIONS: &str = "/usr/share/i18n/locales";

/// Reads a value such as `territory "Germany"` from the description of a language.
fn described<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let line = text.lines().find_map(|line| line.strip_prefix(key))?;
    let value = line.trim().trim_matches('"');
    (!value.is_empty()).then_some(value)
}

fn described_name(text: &str) -> Option<String> {
    let language = described(text, "language")?;
    let country = described(text, "territory")?;
    Some(format!("{language} ({country})"))
}

/// Returns the name of a language with its country, such as the one of `de_DE.UTF-8`, if it is known.
pub fn name_of(code: &str) -> Option<String> {
    let place = code.split('.').next().unwrap_or(code);
    let is_plain = place
        .chars()
        .all(|letter| letter.is_alphanumeric() || "_@".contains(letter));
    let text = fs::read(Path::new(DESCRIPTIONS).join(place))
        .ok()
        .filter(|_| is_plain)?;
    described_name(&String::from_utf8_lossy(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_have_names_people_know() {
        let text = "title \"x\"\nlanguage   \"German\"\nterritory  \"Germany\"\n";
        assert_eq!(described_name(text).as_deref(), Some("German (Germany)"));
        assert_eq!(described_name("language \"German\"\nterritory \"\"\n"), None);
        assert_eq!(name_of("../../passwd"), None);
    }
}
