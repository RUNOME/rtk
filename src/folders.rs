//! Where programs keep what they share.

use std::{env, path::PathBuf};

/// Returns the folder that holds the program data of the user.
pub fn data_home() -> Option<PathBuf> {
    let chosen = env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    chosen
        .filter(|folder| folder.is_absolute())
        .or_else(|| env::home_dir().map(|home| home.join(".local/share")))
}

/// Returns the folders that hold shared program data, the user's own first.
pub fn data_folders() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let shared = env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|folders| !folders.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    let flatpak = home.map(|home| home.join(".local/share/flatpak/exports/share"));
    let mut folders: Vec<PathBuf> = data_home().into_iter().collect();
    let others = shared
        .split(':')
        .map(PathBuf::from)
        .chain(flatpak)
        .chain([PathBuf::from("/var/lib/flatpak/exports/share")]);
    for folder in others {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// Finds a file or folder by its place in the shared data, such as `sounds/freedesktop/stereo/bell.oga`.
pub fn shared_file(name: &str) -> Option<PathBuf> {
    data_folders()
        .into_iter()
        .map(|folder| folder.join(name))
        .find(|file| file.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shared_files_that_exist_are_found() {
        assert_eq!(shared_file("no/such/file"), None);
        let some = data_folders()
            .into_iter()
            .find(|folder| folder.join("applications").is_dir());
        assert_eq!(
            shared_file("applications"),
            some.map(|folder| folder.join("applications"))
        );
    }
}
