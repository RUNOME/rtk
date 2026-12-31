//! Finds out what kind a file is, with the list all desktops share.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::Read,
    path::Path,
};

use tracing::debug;

use crate::folders::data_folders;

pub const FOLDER: &str = "inode/directory";
const TEXT: &str = "text/plain";
const UNKNOWN: &str = "application/octet-stream";
/// This much of a file without a known name tells text from other content.
const SAMPLE_BYTES: u64 = 4096;

/// Finds the English name of a kind in its description.
fn name_in(description: &str) -> Option<&str> {
    let (_, rest) = description.split_once("<comment>")?;
    rest.split_once("</comment>").map(|(name, _)| name)
}

/// Returns what people call a kind of file, such as Plain text document.
pub fn kind_name(kind: &str) -> Option<String> {
    let file = format!("mime/{kind}.xml");
    let mut descriptions = data_folders()
        .into_iter()
        .filter_map(|folder| fs::read_to_string(folder.join(&file)).ok());
    descriptions.find_map(|description| name_in(&description).map(str::to_owned))
}

/// Kinds of files by their names, and which kinds are special forms of others.
#[derive(Debug, Default)]
pub struct FileTypes {
    /// Kinds with their weights, by the end of a name such as .tar.gz.
    endings: HashMap<String, (u32, String)>,
    /// Kinds with their weights, by a whole name such as makefile.
    names: HashMap<String, (u32, String)>,
    parents: HashMap<String, Vec<String>>,
    /// The usual names of kinds that have several.
    usual: HashMap<String, String>,
}

impl FileTypes {
    pub fn load() -> Self {
        let mut types = Self::default();
        for folder in data_folders() {
            let read = |name: &str| fs::read_to_string(folder.join("mime").join(name)).unwrap_or_default();
            types.add(&read("globs2"), &read("subclasses"), &read("aliases"));
        }
        types
    }

    fn add(&mut self, patterns: &str, subclasses: &str, aliases: &str) {
        for line in patterns.lines() {
            // Lines with a fourth part only count for one spelling, which is rare.
            let [weight, kind, pattern] = line.split(':').collect::<Vec<_>>()[..] else {
                continue;
            };
            let Ok(weight) = weight.parse::<u32>() else {
                continue;
            };
            let (list, key) = match pattern.strip_prefix('*') {
                Some(ending) => (&mut self.endings, ending),
                None => (&mut self.names, pattern),
            };
            if key.contains(['*', '?', '[']) {
                continue;
            }
            let known = list.entry(key.to_lowercase()).or_default();
            if weight > known.0 {
                *known = (weight, kind.to_owned());
            }
        }
        for (kind, parent) in subclasses.lines().filter_map(|line| line.split_once(' ')) {
            self.parents.entry(kind.to_owned()).or_default().push(parent.to_owned());
        }
        for (alias, kind) in aliases.lines().filter_map(|line| line.split_once(' ')) {
            self.usual.entry(alias.to_owned()).or_insert_with(|| kind.to_owned());
        }
    }

    /// Returns the kind that a file name stands for.
    fn of_name(&self, name: &str) -> Option<&str> {
        let name = name.to_lowercase();
        // The longest ending says the most, so .tar.gz comes before .gz.
        let endings = name.char_indices().map(|(start, _)| &name[start..]);
        let found = self
            .names
            .get(&name)
            .or_else(|| endings.skip(1).find_map(|ending| self.endings.get(ending)));
        found.map(|(_, kind)| kind.as_str())
    }

    /// Returns the kind of a file, which is read when its name says nothing.
    pub fn of_file(&self, path: &Path) -> String {
        if path.is_dir() {
            return FOLDER.to_owned();
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        self.of_name(&name).unwrap_or_else(|| of_content(path)).to_owned()
    }

    /// Returns a kind and all kinds it is a special form of, closest first.
    pub fn with_parents(&self, kind: &str) -> Vec<String> {
        let usual = |kind: &str| self.usual.get(kind).cloned().unwrap_or_else(|| kind.to_owned());
        let mut found = vec![kind.to_owned()];
        if usual(kind) != kind {
            found.push(usual(kind));
        }
        let mut next = 0;
        while let Some(kind) = found.get(next).cloned() {
            for parent in self.parents.get(&kind).into_iter().flatten() {
                let parent = usual(parent);
                if !found.contains(&parent) {
                    found.push(parent);
                }
            }
            next += 1;
        }
        if kind.starts_with("text/") && !found.iter().any(|kind| kind == TEXT) {
            found.push(TEXT.to_owned());
        }
        found
    }
}

fn of_content(path: &Path) -> &'static str {
    let mut sample = Vec::new();
    let read = File::open(path).and_then(|file| file.take(SAMPLE_BYTES).read_to_end(&mut sample));
    match read {
        Ok(_) if is_text(&sample) => TEXT,
        Ok(_) => UNKNOWN,
        Err(error) => {
            debug!(%error, ?path, "Could not read a file to find out its kind");
            UNKNOWN
        }
    }
}

fn is_text(sample: &[u8]) -> bool {
    let is_valid = match std::str::from_utf8(sample) {
        Ok(_) => true,
        // The sample can end in the middle of a letter.
        Err(error) => error.error_len().is_none(),
    };
    is_valid && !sample.contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types() -> FileTypes {
        let mut types = FileTypes::default();
        types.add(
            "# comment\n50:application/gzip:*.gz\n50:application/x-compressed-tar:*.tar.gz\n\
             50:text/rust:*.rs\n10:text/other:*.rs\n50:text/x-makefile:makefile\n50:x/y:*.so.[0-9]*\n",
            "application/x-compressed-tar application/gzip\nimage/svg+xml application/xml\napplication/xml text/plain\n",
            "text/x-rust text/rust\ntext/xml application/xml\n",
        );
        types
    }

    #[test]
    fn the_longest_ending_decides() {
        let types = types();
        assert_eq!(types.of_name("Backup.TAR.gz"), Some("application/x-compressed-tar"));
        assert_eq!(types.of_name("log.gz"), Some("application/gzip"));
        assert_eq!(types.of_name("main.rs"), Some("text/rust"));
        assert_eq!(types.of_name("Makefile"), Some("text/x-makefile"));
        assert_eq!(types.of_name("notes"), None);
        assert_eq!(types.of_name(".gz"), None);
    }

    #[test]
    fn special_kinds_lead_to_general_ones() {
        let types = types();
        assert_eq!(
            types.with_parents("image/svg+xml"),
            ["image/svg+xml", "application/xml", TEXT]
        );
        assert_eq!(types.with_parents("text/x-rust"), ["text/x-rust", "text/rust", TEXT]);
        assert_eq!(types.with_parents("image/png"), ["image/png"]);
    }

    #[test]
    fn content_decides_when_the_name_does_not() {
        assert!(is_text(b"plain text"));
        assert!(is_text(b""));
        assert!(is_text(&"né".as_bytes()[..2]));
        assert!(!is_text(b"\x7fELF\0\0"));
        assert!(!is_text(&[0xff, 0xfe, b'a']));
    }

    #[test]
    fn a_kind_has_the_name_without_a_language() {
        let description = "<comment xml:lang=\"de\">Text</comment>\n<comment>Plain text document</comment>";
        assert_eq!(name_in(description), Some("Plain text document"));
        assert_eq!(name_in("<mime-type/>"), None);
    }
}
