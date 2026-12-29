//! What can be copied, in the forms other programs understand.

use std::path::PathBuf;

use super::input::Event;
use crate::uri::{file_uri, path_from_uri};

pub const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
/// The first form also says whether the files are moved.
const FILES_WITH_ACTION: &str = "x-special/gnome-copied-files";
const FILE_LIST: &str = "text/uri-list";
pub const FILE_TYPES: [&str; 2] = [FILES_WITH_ACTION, FILE_LIST];

/// Files to copy or move to where they are pasted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopiedFiles {
    pub files: Vec<PathBuf>,
    /// Whether the files leave their old place.
    pub is_cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Copied {
    Text(String),
    Files(CopiedFiles),
}

impl Copied {
    /// Returns the forms to offer, best first.
    pub fn types(&self) -> Vec<&'static str> {
        match self {
            Copied::Text(_) => TEXT_TYPES.to_vec(),
            Copied::Files(_) => [&FILE_TYPES[..], &TEXT_TYPES[..]].concat(),
        }
    }

    /// Writes the content in one of the offered forms.
    pub fn write(&self, kind: &str) -> String {
        let copied = match self {
            Copied::Text(text) => return text.clone(),
            Copied::Files(copied) => copied,
        };
        let uris = copied.files.iter().map(|file| file_uri(file));
        match kind {
            FILES_WITH_ACTION => {
                let action = if copied.is_cut { "cut" } else { "copy" };
                let lines: Vec<String> = std::iter::once(action.to_owned()).chain(uris).collect();
                lines.join("\n")
            }
            FILE_LIST => uris.map(|uri| uri + "\r\n").collect(),
            _ => {
                let paths: Vec<String> = copied.files.iter().map(|file| file.display().to_string()).collect();
                paths.join("\n")
            }
        }
    }
}

/// Reads what another program copied, or returns nothing if it is of no use.
pub fn read(kind: &str, content: &str) -> Option<Event> {
    if !FILE_TYPES.contains(&kind) {
        return Some(Event::Pasted(content.to_owned()));
    }
    let files: Vec<PathBuf> = content.lines().filter_map(path_from_uri).collect();
    let is_cut = kind == FILES_WITH_ACTION && content.lines().next() == Some("cut");
    (!files.is_empty()).then_some(Event::PastedFiles(CopiedFiles { files, is_cut }))
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};

    use super::*;

    #[test]
    fn files_with_strange_names_arrive_unchanged() {
        let name = OsStr::from_bytes(b"/tmp/a b%20\n\xff#\xc3\xa9.txt");
        for is_cut in [false, true] {
            let files = vec![PathBuf::from(name), PathBuf::from("/x")];
            let copied = CopiedFiles { files, is_cut };
            let written = Copied::Files(copied.clone()).write(FILES_WITH_ACTION);
            assert_eq!(read(FILES_WITH_ACTION, &written), Some(Event::PastedFiles(copied)));
        }
    }

    #[test]
    fn a_plain_list_is_never_a_move() {
        let list = "# comment\r\nfile:///tmp/one\r\nfile://localhost/tmp/two\r\nhttps://example.org/\r\n";
        let files = vec![PathBuf::from("/tmp/one"), PathBuf::from("/tmp/two")];
        let expected = CopiedFiles { files, is_cut: false };
        assert_eq!(read(FILE_LIST, list), Some(Event::PastedFiles(expected)));
        assert_eq!(read(FILE_LIST, "https://example.org/"), None);
    }

    #[test]
    fn text_programs_get_the_paths() {
        let files = vec![PathBuf::from("/tmp/a b"), PathBuf::from("/tmp/c")];
        let copied = Copied::Files(CopiedFiles { files, is_cut: false });
        assert_eq!(copied.write("text/plain"), "/tmp/a b\n/tmp/c");
        assert_eq!(file_uri(Path::new("/tmp/a b")), "file:///tmp/a%20b");
    }
}
