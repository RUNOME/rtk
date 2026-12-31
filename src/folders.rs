//! Where programs keep what they share.

use std::{env, path::PathBuf};

/// Returns the folders that hold shared program data, the user's own first.
pub fn data_folders() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let own = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
    let shared = env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|folders| !folders.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    let flatpak = home.map(|home| home.join(".local/share/flatpak/exports/share"));
    let mut folders: Vec<PathBuf> = own.into_iter().collect();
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
