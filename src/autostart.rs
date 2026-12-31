//! Programs that start together with the desktop, on computers where systemd does not take care of them.

use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
};

use crate::apps::{DESKTOP_NAMES, Group, is_in_path, split_command, without_files};

const ENTRY_ENDING: &str = "desktop";

/// Returns where the entries are, those of the user first.
fn folders() -> Vec<PathBuf> {
    let own = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let own = own.or_else(|| env::home_dir().map(|home| home.join(".config")));
    let shared = env::var_os("XDG_CONFIG_DIRS").filter(|folders| !folders.is_empty());
    let shared = shared.unwrap_or_else(|| "/etc/xdg".into());
    let all = own.into_iter().chain(env::split_paths(&shared));
    all.map(|folder| folder.join("autostart")).collect()
}

/// Reads the command of an entry, or returns nothing if it does not start here.
fn command(text: &str) -> Option<Vec<String>> {
    let entry = Group::find(text, "[Desktop Entry]");
    let names_us = |key: &str| {
        let desktops = entry.plain(key)?;
        Some(desktops.split(';').any(|desktop| DESKTOP_NAMES.contains(&desktop)))
    };
    let is_off = entry.plain("Hidden") == Some("true") || entry.plain("X-GNOME-Autostart-enabled") == Some("false");
    let is_for_others = names_us("OnlyShowIn") == Some(false) || names_us("NotShowIn") == Some(true);
    let is_missing = entry.plain("TryExec").is_some_and(|program| !is_in_path(program));
    if is_off || is_for_others || is_missing {
        return None;
    }
    let command = without_files(&split_command(entry.plain("Exec")?));
    (!command.is_empty()).then_some(command)
}

/// Returns the commands in some folders, of which the first one with a file name counts.
fn commands_in(folders: &[PathBuf]) -> Vec<Vec<String>> {
    let mut known = HashSet::new();
    let mut commands = Vec::new();
    for folder in folders {
        // Most computers have only one of the folders.
        let Ok(files) = fs::read_dir(folder) else {
            continue;
        };
        let mut files: Vec<PathBuf> = files.flatten().map(|file| file.path()).collect();
        files.retain(|file| file.extension().is_some_and(|ending| ending == ENTRY_ENDING));
        files.sort();
        for file in files {
            if known.insert(file.file_name().map(Path::new).map(Path::to_owned)) {
                commands.extend(fs::read_to_string(&file).ok().and_then(|text| command(&text)));
            }
        }
    }
    commands
}

/// Returns the commands to start with the desktop.
pub fn commands() -> Vec<Vec<String>> {
    commands_in(&folders())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_programs_for_this_desktop_start() {
        let entry = |more: &str| {
            command(&format!(
                "[Desktop Entry]\nType=Application\nExec=sh -c \"a b\" %U\n{more}\n"
            ))
        };
        let wanted = Some(["sh", "-c", "a b"].map(str::to_owned).to_vec());
        for more in [
            "",
            "OnlyShowIn=GNOME;",
            "NotShowIn=KDE;",
            "NoDisplay=true",
            "TryExec=sh",
        ] {
            assert_eq!(entry(more), wanted, "{more}");
        }
        for more in [
            "Hidden=true",
            "OnlyShowIn=KDE;",
            "NotShowIn=GNOME;",
            "TryExec=/no/such/program",
            "X-GNOME-Autostart-enabled=false",
        ] {
            assert_eq!(entry(more), None, "{more}");
        }
    }

    #[test]
    fn entries_of_the_user_come_before_those_of_the_system() {
        let base = env::temp_dir().join(format!("rtk-autostart-{}", std::process::id()));
        let folders = [base.join("own"), base.join("shared"), base.join("missing")];
        let write = |folder: &Path, name: &str, text: &str| {
            fs::create_dir_all(folder).expect("the folder for temporary files is writable");
            fs::write(folder.join(name), format!("[Desktop Entry]\n{text}\n")).expect("the folder is writable");
        };
        write(&folders[0], "a.desktop", "Exec=own\nHidden=true");
        write(&folders[1], "a.desktop", "Exec=shared");
        write(&folders[1], "b.desktop", "Exec=b");
        write(&folders[1], "notes.txt", "Exec=notes");
        assert_eq!(commands_in(&folders), [["b".to_owned()]]);
        fs::remove_dir_all(&base).expect("the folder can be removed");
    }
}
