//! The files that the user opened last, in the list that all programs of the desktop share.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use jiff::Timestamp;

use crate::{
    file_types::FileTypes,
    uri::{file_uri, path_from_uri},
};

/// The list of recent files keeps this many, like other programs do.
const MOST_RECENT: usize = 500;
const EMPTY_LIST: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbel version=\"1.0\" \
    xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\" \
    xmlns:mime=\"http://www.freedesktop.org/standards/shared-mime-info\">\n</xbel>\n";
const ENTRY_START: &str = "<bookmark ";
const ENTRY_END: &str = "</bookmark>";
const LIST_END: &str = "</xbel>";

/// Returns where programs keep what belongs to the user.
pub fn data_folder() -> Option<PathBuf> {
    let chosen = env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    chosen.or_else(|| env::home_dir().map(|home| home.join(".local/share")))
}

/// Returns the list of recent files, which all programs of the user share.
pub fn recent_list() -> Option<PathBuf> {
    data_folder().map(|folder| folder.join("recently-used.xbel"))
}

/// Reads a list that may not exist yet.
pub fn read(list: Option<PathBuf>) -> io::Result<String> {
    let Some(list) = list else {
        return Ok(String::new());
    };
    match fs::read_to_string(list) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

/// Replaces a list in one step, so no program ever sees half of it.
pub fn write(list: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = list.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut new = list.as_os_str().to_owned();
    new.push(format!(".{}.new", std::process::id()));
    fs::write(&new, text)?;
    fs::rename(&new, list)
}

fn escape(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    text.replace('"', "&quot;").replace('\'', "&apos;")
}

fn unescape(text: &str) -> String {
    let text = text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"");
    text.replace("&apos;", "'").replace("&amp;", "&")
}

fn attribute<'a>(entry: &'a str, name: &str) -> Option<&'a str> {
    let tag = &entry[..entry.find('>')?];
    let (_, rest) = tag.split_once(&format!(" {name}=\""))?;
    rest.split('"').next()
}

/// Returns the entries of the list of recent files as they are written.
fn entries(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices(ENTRY_START).filter_map(|(start, _)| {
        let end = text[start..].find(ENTRY_END)?;
        text.get(start..start + end + ENTRY_END.len())
    })
}

/// Returns the files of a list with when they were used, the last one first.
fn used_in(text: &str) -> Vec<(Timestamp, PathBuf)> {
    let mut files: Vec<(Timestamp, PathBuf)> = entries(text)
        .filter_map(|entry| {
            let path = path_from_uri(&unescape(attribute(entry, "href")?))?;
            let used_at = attribute(entry, "visited").or_else(|| attribute(entry, "modified"))?;
            Some((used_at.parse().ok()?, path))
        })
        .collect();
    files.sort_by(|(one, _), (other, _)| other.cmp(one));
    files
}

/// Returns the files of a list, the last used first.
fn recent_in(text: &str) -> Vec<PathBuf> {
    used_in(text).into_iter().map(|(_, path)| path).collect()
}

/// Returns the files that programs used last, which may be gone by now.
pub fn recent() -> io::Result<Vec<PathBuf>> {
    read(recent_list()).map(|text| recent_in(&text))
}

/// Returns the files that programs used last with the times, which may be gone by now.
pub fn recent_with_times() -> io::Result<Vec<(Timestamp, PathBuf)>> {
    read(recent_list()).map(|text| used_in(&text))
}

/// Forgets all files that were used.
pub fn clear() -> io::Result<()> {
    match recent_list() {
        Some(list) => write(&list, EMPTY_LIST),
        None => Ok(()),
    }
}

/// Returns a list without the files that were last used before a moment.
fn without_older(text: &str, oldest: Timestamp) -> String {
    let is_old = |entry: &str| {
        let used_at = attribute(entry, "visited").or_else(|| attribute(entry, "modified"));
        let used_at: Option<Timestamp> = used_at.and_then(|time| time.parse().ok());
        used_at.is_some_and(|time| time < oldest)
    };
    let old: Vec<&str> = entries(text).filter(|entry| is_old(entry)).collect();
    old.into_iter()
        .fold(text.to_owned(), |text, entry| text.replace(entry, ""))
}

/// Forgets the files that were last used before a moment.
pub fn forget_older(oldest: Timestamp) -> io::Result<()> {
    let Some(list) = recent_list() else {
        return Ok(());
    };
    let text = read(Some(list.clone()))?;
    let kept = without_older(&text, oldest);
    if kept == text { Ok(()) } else { write(&list, &kept) }
}

/// Returns a list without the files that a program wrote into it.
fn without_program(text: &str, program: &str) -> String {
    let mark = format!("<bookmark:application name=\"{}\"", escape(program));
    let of_program: Vec<&str> = entries(text).filter(|entry| entry.contains(&mark)).collect();
    of_program
        .into_iter()
        .fold(text.to_owned(), |text, entry| text.replace(entry, ""))
}

/// Forgets the files that were opened with a program.
pub fn forget_program(program: &str) -> io::Result<()> {
    let Some(list) = recent_list() else {
        return Ok(());
    };
    let text = read(Some(list.clone()))?;
    write(&list, &without_program(&text, program))
}

/// Puts files at the end of a list and removes what was written about them and the oldest ones.
fn with_files(text: &str, files: &[PathBuf], program: &str, types: &FileTypes, now: Timestamp) -> String {
    let addresses: Vec<String> = files.iter().map(|file| escape(&file_uri(file))).collect();
    let is_other = |entry: &&str| {
        let address = attribute(entry, "href").unwrap_or_default();
        !addresses.iter().any(|new| new == address)
    };
    let kept: Vec<&str> = entries(text).filter(is_other).collect();
    let skipped = (kept.len() + files.len()).saturating_sub(MOST_RECENT);
    let list = if text.contains(LIST_END) { text } else { EMPTY_LIST };
    let start = list
        .find(ENTRY_START)
        .or_else(|| list.find(LIST_END))
        .unwrap_or_default();
    let mut result = list[..start].trim_end().to_owned();
    for entry in kept.into_iter().skip(skipped) {
        result += "\n  ";
        result += entry;
    }
    for (file, address) in files.iter().zip(&addresses) {
        let kind = types.of_file(file);
        result += &format!(
            "\n  <bookmark href=\"{address}\" added=\"{now}\" modified=\"{now}\" visited=\"{now}\">\n    <info>\n      \
             <metadata owner=\"http://freedesktop.org\">\n        <mime:mime-type type=\"{kind}\"/>\n        \
             <bookmark:applications>\n          <bookmark:application name=\"{program}\" exec=\"&apos;{program} %u&apos;\" \
             modified=\"{now}\" count=\"1\"/>\n        </bookmark:applications>\n      </metadata>\n    </info>\n  \
             </bookmark>"
        );
    }
    result + "\n" + LIST_END + "\n"
}

/// Remembers that the user opened files with a program.
pub fn add_recent(files: &[PathBuf], program: &str) -> io::Result<()> {
    let Some(list) = recent_list() else {
        return Ok(());
    };
    let text = read(Some(list.clone()))?;
    write(
        &list,
        &with_files(&text, files, program, &FileTypes::load(), Timestamp::now()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opened_files_come_first_and_only_once() {
        let time = |second: i64| Timestamp::from_second(second).expect("the time is valid");
        let (first, second) = (PathBuf::from("/tmp/a & b.txt"), PathBuf::from("/tmp/c's.png"));
        let text = with_files("", std::slice::from_ref(&first), "app", &FileTypes::load(), time(1));
        let text = with_files(&text, std::slice::from_ref(&second), "app", &FileTypes::load(), time(2));
        assert_eq!(recent_in(&text), [second.clone(), first.clone()]);
        let text = with_files(&text, std::slice::from_ref(&first), "app", &FileTypes::load(), time(3));
        assert_eq!(recent_in(&text), [first.clone(), second.clone()]);
        assert_eq!(used_in(&text), [(time(3), first), (time(2), second)]);
        assert_eq!(entries(&text).count(), 2);
        assert!(text.ends_with("</bookmark>\n</xbel>\n"));
    }

    #[test]
    fn a_program_forgets_only_its_own_files() {
        let types = FileTypes::load();
        let (own, other) = (PathBuf::from("/own"), PathBuf::from("/other"));
        let text = with_files("", std::slice::from_ref(&own), "editor", &types, Timestamp::now());
        let text = with_files(&text, std::slice::from_ref(&other), "files", &types, Timestamp::now());
        assert_eq!(recent_in(&without_program(&text, "editor")), [other]);
        assert_eq!(recent_in(&without_program(&text, "edit")).len(), 2);
    }

    #[test]
    fn what_other_programs_wrote_stays() {
        let other = "<bookmark href=\"file:///x\" added=\"2026-01-01T00:00:00Z\" modified=\"2026-01-01T00:00:00Z\" \
                     visited=\"2026-01-01T00:00:00.5Z\">\n    <info>other</info>\n  </bookmark>";
        let text = format!("<xbel version=\"1.0\">\n  {other}\n</xbel>\n");
        let changed = with_files(
            &text,
            &[PathBuf::from("/y")],
            "app",
            &FileTypes::load(),
            Timestamp::now(),
        );
        assert!(changed.contains(other));
        assert_eq!(recent_in(&changed), [PathBuf::from("/y"), PathBuf::from("/x")]);
    }

    #[test]
    fn the_oldest_entries_leave_a_full_list() {
        let files: Vec<PathBuf> = (0..MOST_RECENT)
            .map(|number| PathBuf::from(format!("/{number}")))
            .collect();
        let text = with_files("", &files, "app", &FileTypes::load(), Timestamp::now());
        let text = with_files(
            &text,
            &[PathBuf::from("/new")],
            "app",
            &FileTypes::load(),
            Timestamp::now(),
        );
        let known = recent_in(&text);
        assert_eq!(known.len(), MOST_RECENT);
        assert!(!known.contains(&files[0]) && known.contains(&files[1]));
    }
}
