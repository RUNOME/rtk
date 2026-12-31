//! Installed applications, read from desktop entry files.

use std::{
    collections::HashSet,
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::SystemTime,
};

use crate::{folders::data_folders, uri::file_uri};

pub(crate) const DESKTOP_NAMES: &[&str] = &["RUNOME", "GNOME"];
/// An input method that is known to work here, although its entry does not say so.
const FCITX: &str = "fcitx5-wayland-launcher";
/// Says that an input method uses version 2 of the protocol, unlike the ones made only for KDE.
const INPUT_METHOD_KEY: &str = "X-RUNOME-InputMethod";
const FALLBACK_ICON: &str = "application-x-executable";
const FILE_PLACEHOLDERS: [&str; 4] = ["%f", "%F", "%u", "%U"];
/// Terminals to run text programs in, with the option that comes before the command.
const TERMINALS: &[(&str, &str)] = &[
    ("runome-console", "--"),
    ("kgx", "--"),
    ("foot", "--"),
    ("alacritty", "-e"),
    ("kitty", "--"),
    ("xterm", "-e"),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct App {
    /// File name of the desktop entry without its extension.
    pub id: String,
    pub name: String,
    pub icon: String,
    /// The words of the command, with placeholders for files.
    command: Vec<String>,
    /// Kinds of files it opens, such as text/plain.
    pub file_types: Vec<String>,
    /// Whether it only works for files and stays out of lists of applications.
    is_hidden: bool,
    /// Whether it helps to type other languages and works with this desktop.
    pub is_input_method: bool,
    /// What the application is for, such as Game or Office.
    pub categories: Vec<String>,
    /// Other words to find the application by.
    keywords: String,
    /// The name its windows report when it differs from the file name.
    window_class: Option<String>,
    /// What the application offers without being open, such as a private window.
    pub actions: Vec<AppAction>,
}

/// One more way to start an application.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppAction {
    pub id: String,
    pub name: String,
    command: Vec<String>,
}

impl AppAction {
    pub fn command(&self) -> Vec<String> {
        without_files(&self.command)
    }
}

/// Returns the words of a command that starts without a file.
pub(crate) fn without_files(command: &[String]) -> Vec<String> {
    let words = fill(command, &[]).into_iter();
    words.map(|word| word.to_string_lossy().into_owned()).collect()
}

/// Puts files into the placeholders of a command, or at its end when it has none.
fn fill(command: &[String], files: &[PathBuf]) -> Vec<OsString> {
    let paths = || files.iter().map(|file| file.clone().into_os_string());
    let mut words = Vec::new();
    for word in command {
        match word.as_str() {
            "%F" | "%f" => words.extend(paths()),
            "%U" | "%u" => words.extend(files.iter().map(|file| OsString::from(file_uri(file)))),
            _ => {
                let filled = fill_word(word, files.first());
                // A placeholder that stands for nothing leaves no empty word behind.
                if !filled.is_empty() || !word.starts_with('%') {
                    words.push(filled);
                }
            }
        }
    }
    let has_place = |word: &String| FILE_PLACEHOLDERS.iter().any(|placeholder| word.contains(placeholder));
    if !command.iter().any(has_place) {
        words.extend(paths());
    }
    words
}

impl App {
    /// Returns whether it is for making things, so that something simpler should show them.
    pub fn is_for_making(&self) -> bool {
        const MAKING: [&str; 5] = ["AudioVideoEditing", "Development", "IDE", "Recorder", "2DGraphics"];
        self.categories
            .iter()
            .any(|category| MAKING.contains(&category.as_str()))
    }

    /// Describes an application that has no entry file and cannot be started.
    pub fn named(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            ..Self::default()
        }
    }

    /// Returns the command that starts it without a file.
    pub fn command(&self) -> Vec<String> {
        without_files(&self.command)
    }

    /// Returns the commands that open files, one for each file if it cannot take several.
    pub fn commands_for(&self, files: &[PathBuf]) -> Vec<Vec<OsString>> {
        let takes_several = self.command.iter().any(|word| word == "%F" || word == "%U");
        if takes_several {
            return vec![fill(&self.command, files)];
        }
        files
            .iter()
            .map(|file| fill(&self.command, std::slice::from_ref(file)))
            .collect()
    }
}

/// Puts a file into a word of a command and drops the other placeholders.
fn fill_word(word: &str, file: Option<&PathBuf>) -> OsString {
    let mut filled = OsString::new();
    let mut letters = word.chars();
    while let Some(letter) = letters.next() {
        if letter != '%' {
            filled.push(letter.to_string());
            continue;
        }
        match (letters.next(), file) {
            (Some('%'), _) => filled.push("%"),
            (Some('f' | 'F'), Some(file)) => filled.push(file),
            (Some('u' | 'U'), Some(file)) => filled.push(file_uri(file)),
            _ => {}
        }
    }
    filled
}

/// Splits a command line into words.
pub fn split_command(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut is_quoted, mut has_word) = (false, false);
    let mut characters = line.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                is_quoted = !is_quoted;
                has_word = true;
            }
            '\\' if is_quoted => word.extend(characters.next()),
            ' ' if !is_quoted => {
                if has_word {
                    words.push(std::mem::take(&mut word));
                }
                has_word = false;
            }
            other => {
                word.push(other);
                has_word = true;
            }
        }
    }
    if has_word {
        words.push(word);
    }
    words
}

/// Returns whether a program can be started by its name.
pub fn is_in_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).exists();
    }
    env::var_os("PATH").is_some_and(|path| env::split_paths(&path).any(|folder| folder.join(program).exists()))
}

/// Returns the text that all programs starting with some letters have in common, if it says more than those.
pub fn complete_program(start: &str) -> Option<String> {
    let path = env::var_os("PATH")?;
    let folders = env::split_paths(&path).filter_map(|folder| fs::read_dir(folder).ok());
    let names = folders
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok());
    let common = common_start(names.filter(|name| name.starts_with(start)))?;
    (common.len() > start.len()).then_some(common)
}

/// Returns the letters that all names start with.
fn common_start(names: impl Iterator<Item = String>) -> Option<String> {
    names.reduce(|mut common, name| {
        let same = common.chars().zip(name.chars()).take_while(|(one, other)| one == other);
        let length = same.map(|(letter, _)| letter.len_utf8()).sum();
        common.truncate(length);
        common
    })
}

/// Splits a value that lists several things.
pub(crate) fn list(value: Option<&str>) -> Vec<String> {
    let parts = value.unwrap_or_default().split(';').filter(|part| !part.is_empty());
    parts.map(str::to_owned).collect()
}

/// The lines of one part of a desktop entry.
pub(crate) struct Group<'a>(Vec<(&'a str, &'a str)>);

impl<'a> Group<'a> {
    pub(crate) fn find(text: &'a str, title: &str) -> Self {
        let lines = text
            .lines()
            .skip_while(|line| line.trim() != title)
            .skip(1)
            .take_while(|line| !line.starts_with('['));
        Self(
            lines
                .filter(|line| !line.starts_with('#'))
                .filter_map(|line| line.split_once('='))
                .map(|(key, value)| (key.trim(), value.trim()))
                .collect(),
        )
    }

    pub(crate) fn plain(&self, wanted: &str) -> Option<&'a str> {
        self.0.iter().find(|(key, _)| *key == wanted).map(|(_, value)| *value)
    }

    fn translated(&self, wanted: &str, languages: &[String]) -> Option<&'a str> {
        languages
            .iter()
            .find_map(|language| self.plain(&format!("{wanted}[{language}]")))
            .or_else(|| self.plain(wanted))
    }
}

/// Reads one action of a desktop entry, or returns None when it cannot be started.
fn parse_action(id: String, text: &str, languages: &[String]) -> Option<AppAction> {
    let group = Group::find(text, &format!("[Desktop Action {id}]"));
    let command = split_command(group.plain("Exec")?);
    let name = group.translated("Name", languages)?.to_owned();
    (!command.is_empty()).then_some(AppAction { id, name, command })
}

/// Reads a desktop entry, or returns None when it cannot be started.
fn parse_entry(id: &str, text: &str, languages: &[String]) -> Option<App> {
    let entry = Group::find(text, "[Desktop Entry]");
    let plain = |wanted: &str| entry.plain(wanted);
    let translated = |wanted: &str| entry.translated(wanted, languages);
    let is_true = |key: &str| plain(key) == Some("true");
    let names_us =
        |key: &str| plain(key).map(|desktops| desktops.split(';').any(|desktop| DESKTOP_NAMES.contains(&desktop)));
    let is_missing = is_true("Hidden") || plain("TryExec").is_some_and(|program| !is_in_path(program));
    let is_hidden =
        is_true("NoDisplay") || names_us("OnlyShowIn") == Some(false) || names_us("NotShowIn") == Some(true);
    if is_missing || plain("Type") != Some("Application") {
        return None;
    }
    let mut command = split_command(plain("Exec")?);
    if command.is_empty() {
        return None;
    }
    if is_true("Terminal") {
        let (terminal, option) = TERMINALS.iter().find(|(terminal, _)| is_in_path(terminal))?;
        command.splice(0..0, [(*terminal).to_owned(), (*option).to_owned()]);
    }
    let words = ["GenericName", "Keywords", "Comment"];
    let keywords: Vec<&str> = words.iter().filter_map(|key| translated(key)).collect();
    Some(App {
        id: id.to_owned(),
        name: translated("Name")?.to_owned(),
        icon: plain("Icon").unwrap_or(FALLBACK_ICON).to_owned(),
        command,
        file_types: list(plain("MimeType")),
        is_hidden,
        is_input_method: id == FCITX || is_true(INPUT_METHOD_KEY),
        categories: list(plain("Categories")),
        keywords: keywords.join(" ").to_lowercase(),
        window_class: plain("StartupWMClass").map(str::to_owned),
        actions: list(plain("Actions"))
            .into_iter()
            .filter_map(|id| parse_action(id, text, languages))
            .collect(),
    })
}

/// Returns the language names to look for, such as de_AT and de.
fn languages() -> Vec<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_default();
    let full = locale.split('.').next().unwrap_or_default();
    let short = full.split('_').next().unwrap_or_default();
    [full, short]
        .iter()
        .filter(|name| !name.is_empty())
        .map(|name| (*name).to_owned())
        .collect()
}

/// Collects the entry files below a folder with the names the standard gives them.
fn entry_files(folder: &Path, prefix: &str, found: &mut Vec<(String, PathBuf)>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            entry_files(&path, &format!("{prefix}{name}-"), found);
        } else if let Some(id) = name.strip_suffix(".desktop") {
            found.push((format!("{prefix}{id}"), path));
        }
    }
}

/// The entry files of all applications and when they changed, which tells whether to read them again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EntryFiles(Vec<(PathBuf, Option<SystemTime>)>);

impl EntryFiles {
    pub fn find() -> Self {
        Self::find_in(&data_folders())
    }

    fn find_in(folders: &[PathBuf]) -> Self {
        let mut files = Vec::new();
        for folder in folders {
            entry_files(&folder.join("applications"), "", &mut files);
        }
        let changed = |path: &Path| fs::metadata(path).and_then(|about| about.modified()).ok();
        let mut files: Vec<_> = files
            .into_iter()
            .map(|(_, path)| {
                let time = changed(&path);
                (path, time)
            })
            .collect();
        files.sort_unstable();
        Self(files)
    }
}

/// How well an application fits a search, lower being better.
fn rank(app: &App, query: &str) -> Option<u8> {
    let name = app.name.to_lowercase();
    if name.starts_with(query) {
        Some(0)
    } else if name.split_whitespace().any(|word| word.starts_with(query)) {
        Some(1)
    } else if name.contains(query) {
        Some(2)
    } else if app.keywords.contains(query) {
        Some(3)
    } else {
        None
    }
}

#[derive(Debug)]
pub struct AppSystem {
    apps: Vec<App>,
}

impl AppSystem {
    /// Reads the installed applications to show in lists, sorted by name.
    pub fn load() -> Self {
        let mut system = Self::load_all();
        system.apps.retain(|app| !app.is_hidden);
        system
    }

    /// Reads all applications, with those that only open files.
    pub fn load_all() -> Self {
        let languages = languages();
        let mut seen = HashSet::new();
        let mut apps = Vec::new();
        for folder in data_folders() {
            let mut files = Vec::new();
            entry_files(&folder.join("applications"), "", &mut files);
            for (id, path) in files {
                // An entry in an earlier folder replaces later ones, even when it hides the application.
                if !seen.insert(id.clone()) {
                    continue;
                }
                let app = fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| parse_entry(&id, &text, &languages));
                apps.extend(app);
            }
        }
        Self::from_apps(apps)
    }

    /// Makes a list of applications that were not read from files.
    pub fn from_apps(mut apps: Vec<App>) -> Self {
        apps.sort_by_key(|app| app.name.to_lowercase());
        Self { apps }
    }

    pub fn apps(&self) -> &[App] {
        &self.apps
    }

    /// Returns the applications that belong in lists.
    pub fn shown(&self) -> impl Iterator<Item = &App> {
        self.apps.iter().filter(|app| !app.is_hidden)
    }

    pub fn position(&self, id: &str) -> Option<usize> {
        self.apps.iter().position(|app| app.id == id)
    }

    /// Finds an application by the name people know it by.
    pub fn with_name(&self, name: &str) -> Option<usize> {
        self.apps.iter().position(|app| app.name.eq_ignore_ascii_case(name))
    }

    /// Finds the application a window belongs to.
    pub fn of_window(&self, app_id: &str) -> Option<usize> {
        if app_id.is_empty() {
            return None;
        }
        let matches = |app: &App| {
            app.id.eq_ignore_ascii_case(app_id)
                || app
                    .window_class
                    .as_ref()
                    .is_some_and(|class| class.eq_ignore_ascii_case(app_id))
        };
        // Older programs report the name of their program file.
        let runs_as = |app: &App| {
            let program = app.command.first().map(Path::new).and_then(Path::file_name);
            program.is_some_and(|name| name.eq_ignore_ascii_case(app_id))
        };
        self.apps
            .iter()
            .position(matches)
            .or_else(|| self.apps.iter().position(runs_as))
    }

    /// Returns the applications that fit a search, best first.
    pub fn search(&self, query: &str) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<(u8, usize)> = self
            .apps
            .iter()
            .enumerate()
            .filter_map(|(index, app)| Some((rank(app, &query)?, index)))
            .collect();
        found.sort_unstable();
        found.into_iter().map(|(_, index)| index).collect()
    }
}

/// Starts a program that lives on after the window closes.
pub fn start(command: &mut Command) -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    #[cfg(feature = "window")]
    if let Some(token) = crate::window::start_token::new_token() {
        command.env(crate::window::start_token::START_TOKEN, token);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()?;
    // The system keeps a finished program around until somebody asks for its result.
    thread::Builder::new().name("program".to_owned()).spawn(move || {
        if let Err(error) = child.wait() {
            tracing::warn!(%error, "A program ended without a result");
        }
    })?;
    Ok(())
}

#[cfg(test)]
impl App {
    pub(crate) fn for_files(id: &str, kinds: &[&str]) -> Self {
        Self {
            id: id.to_owned(),
            name: id.to_owned(),
            file_types: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Files\nName[de]=Dateien\n\
        Exec=nautilus --new-window %U\nIcon=files\nKeywords=folder;\n[Desktop Action x]\nName=Other\n";

    fn app(name: &str, keywords: &str) -> App {
        App {
            id: name.to_lowercase(),
            name: name.to_owned(),
            keywords: keywords.to_owned(),
            ..App::default()
        }
    }

    #[test]
    fn actions_have_their_own_name_and_command() {
        let text = "[Desktop Entry]\nType=Application\nName=Web\nExec=web %u\nActions=private;gone;\n\
            [Desktop Action private]\nName=New Private Window\nName[de]=Privat\nExec=web --private %u\n";
        let app = parse_entry("web", text, &["de".to_owned()]).expect("the entry is whole");
        assert_eq!(app.actions.len(), 1);
        assert_eq!(app.actions[0].name, "Privat");
        assert_eq!(app.actions[0].command(), ["web", "--private"]);
    }

    #[test]
    fn new_changed_and_removed_entry_files_are_noticed() {
        let folder = env::temp_dir().join(format!("rtk-entry-files-{}", std::process::id()));
        let applications = folder.join("applications");
        fs::create_dir_all(&applications).expect("the folder can be made");
        let find = || EntryFiles::find_in(std::slice::from_ref(&folder));
        let empty = find();
        let file = applications.join("new.desktop");
        fs::write(&file, "").expect("the file can be written");
        let added = find();
        assert_ne!(added, empty);
        assert_eq!(added, find());
        let open = fs::File::options().write(true).open(&file).expect("the file opens");
        open.set_modified(SystemTime::UNIX_EPOCH).expect("the time can be set");
        assert_ne!(find(), added);
        fs::remove_dir_all(&folder).expect("the folder can be removed");
        assert_eq!(find(), empty);
    }

    #[test]
    fn only_input_methods_that_work_here_are_offered() {
        let is_offered = |id: &str, line: &str| {
            let text = format!("[Desktop Entry]\nType=Application\nName=Input\nExec=input\n{line}\n");
            parse_entry(id, &text, &[]).is_some_and(|app| app.is_input_method)
        };
        assert!(is_offered(FCITX, ""));
        assert!(is_offered("other", "X-RUNOME-InputMethod=true"));
        assert!(!is_offered("other", "X-KDE-Wayland-VirtualKeyboard=true"));
    }

    #[test]
    fn file_placeholders_are_dropped() {
        let app = parse_entry("files", ENTRY, &[]).expect("the entry is valid");
        assert_eq!(app.command(), ["nautilus", "--new-window"]);
        assert_eq!(app.name, "Files");
    }

    #[test]
    fn names_follow_the_language() {
        let languages = ["de_AT".to_owned(), "de".to_owned()];
        let app = parse_entry("files", ENTRY, &languages).expect("the entry is valid");
        assert_eq!(app.name, "Dateien");
    }

    #[test]
    fn hidden_and_foreign_entries_are_skipped() {
        let hidden = ENTRY.replace("Icon=files", "NoDisplay=true");
        let foreign = ENTRY.replace("Icon=files", "OnlyShowIn=KDE;");
        let ours = ENTRY.replace("Icon=files", "OnlyShowIn=GNOME;KDE;");
        let removed = ENTRY.replace("Icon=files", "Hidden=true");
        let is_hidden = |text: &str| parse_entry("files", text, &[]).map(|app| app.is_hidden);
        assert_eq!(is_hidden(&hidden), Some(true));
        assert_eq!(is_hidden(&foreign), Some(true));
        assert_eq!(is_hidden(&ours), Some(false));
        assert_eq!(is_hidden(&removed), None);
    }

    fn running(line: &str) -> App {
        App {
            command: split_command(line),
            ..App::default()
        }
    }

    #[test]
    fn files_go_where_the_command_wants_them() {
        let files = [PathBuf::from("/a b"), PathBuf::from("/c")];
        let commands = |line: &str| -> Vec<String> {
            let commands = running(line).commands_for(&files);
            let text = |words: &Vec<OsString>| words.join("|".as_ref()).to_string_lossy().into_owned();
            commands.iter().map(text).collect()
        };
        assert_eq!(commands("view -x %F"), ["view|-x|/a b|/c"]);
        assert_eq!(commands("view %U --end"), ["view|file:///a%20b|file:///c|--end"]);
        assert_eq!(commands("view %f"), ["view|/a b", "view|/c"]);
        assert_eq!(commands("view --file=%f %i"), ["view|--file=/a b", "view|--file=/c"]);
        assert_eq!(commands("view"), ["view|/a b", "view|/c"]);
    }

    #[test]
    fn quoted_arguments_stay_together() {
        let app = running(r#""/opt/My App/run" --name "a \"b\"" 100%% %f"#);
        assert_eq!(app.command(), ["/opt/My App/run", "--name", "a \"b\"", "100%"]);
    }

    #[test]
    fn windows_are_found_by_id_before_program_name() {
        let runs = |name: &str, program: &str| App {
            command: vec![program.to_owned()],
            ..app(name, "")
        };
        let system = AppSystem::from_apps(vec![
            runs("Other", "editor"),
            runs("Editor", "/usr/bin/gnome-text-editor"),
        ]);
        assert_eq!(system.of_window("editor"), Some(0));
        assert_eq!(system.of_window("gnome-text-editor"), Some(0));
        assert_eq!(system.of_window("unknown"), None);
    }

    #[test]
    fn names_rank_above_keywords() {
        let system = AppSystem::from_apps(vec![app("Terminal", ""), app("Text Editor", ""), app("Notes", "text")]);
        let names: Vec<&str> = system
            .search("te")
            .into_iter()
            .map(|index| system.apps()[index].name.as_str())
            .collect();
        assert_eq!(names, ["Terminal", "Text Editor", "Notes"]);
        assert!(system.search("  ").is_empty());
    }
}
