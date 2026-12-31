//! Which application opens which kind of file, as chosen by the user in any desktop.

use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use crate::{
    apps::{App, AppSystem, DESKTOP_NAMES, list},
    file_types::FileTypes,
    folders::data_folders,
};

const DEFAULTS: &str = "[Default Applications]";
const ADDED: &str = "[Added Associations]";
const REMOVED: &str = "[Removed Associations]";
const LIST_FILE: &str = "mimeapps.list";
const ENTRY_ENDING: &str = ".desktop";

/// The choices in one file, as the ids of applications by kind of file.
#[derive(Debug, Default)]
struct Choices {
    defaults: HashMap<String, Vec<String>>,
    added: HashMap<String, Vec<String>>,
    removed: HashMap<String, Vec<String>>,
}

impl Choices {
    fn parse(text: &str) -> Self {
        let mut choices = Self::default();
        let mut section = "";
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                section = line;
                continue;
            }
            let Some((kind, ids)) = line.split_once('=') else {
                continue;
            };
            let target = match section {
                DEFAULTS => &mut choices.defaults,
                ADDED => &mut choices.added,
                REMOVED => &mut choices.removed,
                _ => continue,
            };
            let ids = list(Some(ids.trim())).into_iter();
            let ids = ids.map(|id| id.trim_end_matches(ENTRY_ENDING).to_owned());
            target.entry(kind.trim().to_owned()).or_default().extend(ids);
        }
        choices
    }
}

/// Knows the applications for every kind of file.
#[derive(Debug)]
pub struct FileApps {
    types: FileTypes,
    apps: AppSystem,
    /// The choices of the user, the administrator and the system, in this order.
    choices: Vec<Choices>,
}

/// Returns the folder for what the user chose in programs.
pub fn config_home() -> Option<PathBuf> {
    let from_home = || env::home_dir().map(|home| home.join(".config"));
    env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(from_home)
}

/// Returns the files that can hold choices, the most important one first.
fn choice_files() -> Vec<PathBuf> {
    let shared = env::var_os("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".into());
    let folders = config_home()
        .into_iter()
        .chain(env::split_paths(&shared))
        .chain(data_folders().into_iter().map(|folder| folder.join("applications")));
    let mut files = Vec::new();
    for folder in folders {
        for desktop in DESKTOP_NAMES {
            files.push(folder.join(format!("{}-{LIST_FILE}", desktop.to_lowercase())));
        }
        files.push(folder.join(LIST_FILE));
    }
    files
}

impl FileApps {
    pub fn load() -> Self {
        let texts = choice_files()
            .into_iter()
            .filter_map(|file| fs::read_to_string(file).ok());
        Self {
            types: FileTypes::load(),
            apps: AppSystem::load_all(),
            choices: texts.map(|text| Choices::parse(&text)).collect(),
        }
    }

    pub fn kind_of(&self, path: &Path) -> String {
        self.types.of_file(path)
    }

    /// Returns the applications for a kind of file, the usual one first.
    pub fn for_kind(&self, kind: &str) -> Vec<&App> {
        let mut found: Vec<usize> = Vec::new();
        let mut removed: Vec<&String> = Vec::new();
        for kind in self.types.with_parents(kind) {
            let all_ids = |choices: fn(&Choices) -> &HashMap<String, Vec<String>>| -> Vec<&String> {
                let lists = self.choices.iter().filter_map(|file| choices(file).get(&kind));
                lists.flatten().collect()
            };
            removed.extend(all_ids(|file| &file.removed));
            let chosen = [all_ids(|file| &file.defaults), all_ids(|file| &file.added)].concat();
            let chosen: Vec<usize> = chosen.into_iter().filter_map(|id| self.apps.position(id)).collect();
            let all = self.apps.apps().iter().enumerate();
            let mut declared: Vec<usize> = all
                .filter(|(_, app)| app.file_types.contains(&kind) && !removed.contains(&&app.id))
                .map(|(index, _)| index)
                .collect();
            declared.sort_by_key(|index| self.apps.apps()[*index].is_for_making());
            for index in chosen.into_iter().chain(declared) {
                if !found.contains(&index) {
                    found.push(index);
                }
            }
        }
        found.into_iter().map(|index| &self.apps.apps()[index]).collect()
    }

    /// Returns the other applications to choose from, sorted by name.
    pub fn others(&self, than: &[&App]) -> Vec<&App> {
        let is_other = |app: &&App| !than.iter().any(|known| known.id == app.id);
        self.apps.shown().filter(is_other).collect()
    }
}

/// Makes an application the usual one for some kinds of files.
pub fn choose(kinds: &[&str], app_id: &str) -> io::Result<()> {
    let folder = config_home().ok_or_else(|| io::Error::other("there is no home folder"))?;
    fs::create_dir_all(&folder)?;
    let file = folder.join(LIST_FILE);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    // The file can be a link to a folder with settings, where the link has to stay.
    let target = fs::canonicalize(&file).unwrap_or(file);
    let unfinished = target.with_extension("list.new");
    let text = kinds.iter().fold(text, |text, kind| with_choice(&text, kind, app_id));
    fs::write(&unfinished, text)?;
    fs::rename(&unfinished, &target)
}

/// Returns the text of a file with one more choice, where everything else stays as it is.
fn with_choice(text: &str, kind: &str, app_id: &str) -> String {
    let entry = format!("{app_id}{ENTRY_ENDING}");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    for (section, keeps_others) in [(DEFAULTS, false), (ADDED, true)] {
        let start = lines.iter().position(|line| line.trim() == section).unwrap_or_else(|| {
            lines.push(section.to_owned());
            lines.len() - 1
        });
        let end = lines[start + 1..]
            .iter()
            .position(|line| line.starts_with('['))
            .map_or(lines.len(), |length| start + 1 + length);
        let is_wanted = |line: &String| line.split_once('=').is_some_and(|(key, _)| key.trim() == kind);
        let known = lines[start + 1..end]
            .iter()
            .position(is_wanted)
            .map(|line| start + 1 + line);
        let mut ids = vec![entry.clone()];
        if keeps_others {
            let old = known
                .and_then(|line| lines[line].split_once('='))
                .map(|(_, ids)| ids.trim());
            ids.extend(list(old).into_iter().filter(|id| *id != entry));
        }
        let line = format!("{kind}={};", ids.join(";"));
        match known {
            Some(known) => lines[known] = line,
            None => lines.insert(start + 1, line),
        }
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps() -> AppSystem {
        let app = App::for_files;
        AppSystem::from_apps(vec![
            app("browser", &["text/html", "image/png"]),
            app("editor", &["text/plain"]),
            app("viewer", &["image/png"]),
            app("game", &[]),
        ])
    }

    fn ids(choices: &[&str], kind: &str) -> Vec<String> {
        let file_apps = FileApps {
            types: FileTypes::default(),
            apps: apps(),
            choices: choices.iter().map(|text| Choices::parse(text)).collect(),
        };
        file_apps.for_kind(kind).into_iter().map(|app| app.id.clone()).collect()
    }

    #[test]
    fn choices_come_before_what_applications_say() {
        assert_eq!(ids(&[], "image/png"), ["browser", "viewer"]);
        assert_eq!(ids(&[], "text/html"), ["browser", "editor"]);
        assert_eq!(ids(&[], "video/mp4"), [""; 0]);
        let own = "[Default Applications]\nimage/png=gone.desktop;viewer.desktop\n";
        let system =
            "[Default Applications]\nimage/png=browser.desktop\n[Added Associations]\nimage/png=game.desktop;\n";
        assert_eq!(ids(&[own, system], "image/png"), ["viewer", "browser", "game"]);
        assert_eq!(
            ids(&["[Removed Associations]\nimage/png=browser.desktop;\n"], "image/png"),
            ["viewer"]
        );
    }

    #[test]
    fn a_new_choice_changes_nothing_else() {
        let first = with_choice("", "text/plain", "editor");
        assert_eq!(
            first,
            "[Default Applications]\ntext/plain=editor.desktop;\n[Added Associations]\ntext/plain=editor.desktop;\n"
        );
        let text = "# mine\n[Added Associations]\na/b=x.desktop;y.desktop;\n\n[Default Applications]\nc/d=z.desktop\na/b=x.desktop\n";
        assert_eq!(
            with_choice(text, "a/b", "y"),
            "# mine\n[Added Associations]\na/b=y.desktop;x.desktop;\n\n[Default Applications]\nc/d=z.desktop\na/b=y.desktop;\n"
        );
    }
}
