//! Finds icons of the installed themes and turns them into pictures.

use std::{
    collections::HashMap,
    env, fs,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
};

use image::{
    DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageReader, ImageResult, codecs::png::PngEncoder,
};
use resvg::{
    tiny_skia::{IntSize, Pixmap, Transform},
    usvg::{Options, Resolvers, Tree},
};
use tracing::debug;

use crate::Color;

/// Themes to search, best first.
const THEMES: &[&str] = &["Adwaita", "hicolor", "AdwaitaLegacy"];
const EXTENSIONS: &[&str] = &["svg", "png"];
/// Folder size of drawings that fit every size.
const SCALABLE_SIZE_PX: u32 = u32::MAX;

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

/// Reads the size from a theme folder such as 48x48 or scalable.
fn folder_size_px(name: &str) -> Option<u32> {
    if name == "scalable" || name == "symbolic" {
        return Some(SCALABLE_SIZE_PX);
    }
    // Folders for dense screens such as 48x48@2 are skipped, since a larger plain size serves them.
    name.split_once('x').and_then(|(width, _)| width.parse().ok())
}

/// Picks the smallest size that is large enough, or the largest one.
fn best_size<T>(candidates: Vec<(u32, T)>, wanted_px: u32) -> Option<T> {
    let rank = |size: u32| {
        if size >= wanted_px {
            (0, size)
        } else {
            (1, u32::MAX - size)
        }
    };
    candidates
        .into_iter()
        .min_by_key(|(size, _)| rank(*size))
        .map(|(_, value)| value)
}

fn render_svg(path: &Path, size_px: u32) -> Option<Pixmap> {
    let data = fs::read(path).ok()?;
    let tree = Tree::from_data(&data, &Options::default(), &Resolvers::default())
        .inspect_err(|error| debug!(%error, ?path, "Could not read an icon"))
        .ok()?;
    let mut picture = Pixmap::new(size_px, size_px)?;
    let longest = tree.size().width().max(tree.size().height());
    let factor = size_px as f32 / longest;
    let shift = |length: f32| (size_px as f32 - length * factor) / 2.0;
    let transform = Transform::from_row(
        factor,
        0.0,
        0.0,
        factor,
        shift(tree.size().width()),
        shift(tree.size().height()),
    );
    resvg::render(&tree, transform, &mut picture.as_mut());
    Some(picture)
}

fn pixmap_from(picture: DynamicImage) -> Option<Pixmap> {
    let picture = picture.into_rgba8();
    let size = IntSize::from_wh(picture.width(), picture.height())?;
    let mut data = picture.into_raw();
    for pixel in data.as_chunks_mut::<4>().0 {
        let color = Color::from_channels(pixel[0], pixel[1], pixel[2], pixel[3]).premultiplied();
        *pixel = [color.red(), color.green(), color.blue(), color.alpha()];
    }
    Pixmap::from_vec(data, size)
}

/// Reads a photo or bitmap icon from a file.
pub fn load_bitmap(path: &Path) -> Option<Pixmap> {
    let picture = image::open(path)
        .inspect_err(|error| debug!(%error, ?path, "Could not read a picture"))
        .ok()?;
    pixmap_from(picture)
}

/// Reads a picture that is part of a program.
pub fn decode_bitmap(bytes: &[u8]) -> Option<Pixmap> {
    let picture = image::load_from_memory(bytes)
        .inspect_err(|error| debug!(%error, "Could not read a picture"))
        .ok()?;
    pixmap_from(picture)
}

fn read_thumbnail(path: &Path, longest_px: u32) -> ImageResult<DynamicImage> {
    // Summing up a whole photo for a single pixel would exceed what the image library can count.
    const SMALLEST_PX: u32 = 32;
    let longest_px = longest_px.max(SMALLEST_PX);
    // The content decides the format, because names can be wrong.
    let mut decoder = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?.thumbnail(longest_px, longest_px);
    picture.apply_orientation(orientation);
    Ok(picture)
}

/// Reads a small version of a photo, turned the way the camera was held.
pub fn load_thumbnail(path: &Path, longest_px: u32) -> Option<Pixmap> {
    let picture = read_thumbnail(path, longest_px)
        .inspect_err(|error| debug!(%error, ?path, "Could not read a photo"))
        .ok()?;
    pixmap_from(picture)
}

/// Turns pixels of four bytes each into the contents of a PNG file.
pub fn encode_png(pixels_rgba: &[u8], width_px: u32, height_px: u32) -> ImageResult<Vec<u8>> {
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes).write_image(pixels_rgba, width_px, height_px, ExtendedColorType::Rgba8)?;
    Ok(bytes)
}

/// Gives every pixel of a one color icon a new color.
fn recolor(picture: &mut Pixmap, color: Color) {
    for pixel in picture.pixels_mut() {
        let alpha = (u16::from(pixel.alpha()) * u16::from(color.alpha) / u16::from(u8::MAX)) as u8;
        *pixel = Color { alpha, ..color }.premultiplied();
    }
}

/// Folder icons are blue in the usual theme, so they get the rust color of the desktop.
const TINTED_ICONS: [&str; 5] = [
    "folder",
    "inode-directory",
    "user-bookmarks",
    "user-desktop",
    "user-home",
];
const BLUE_HUES: Range<f32> = 180.0..260.0;
const FOLDER_HUE: f32 = 19.0;
/// How bright the rust color is compared to the blue, which would look like skin otherwise.
const FOLDER_LIGHTNESS: f32 = 0.72;

fn is_tinted(name: &str) -> bool {
    TINTED_ICONS.iter().any(|start| {
        name.strip_prefix(start)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    })
}

/// Turns the blue parts of a folder into rust ones and leaves the other parts alone.
fn tint_folder(picture: &mut Pixmap) {
    for pixel in picture.pixels_mut() {
        let old = pixel.demultiply();
        let color = Color::from_channels(old.red(), old.green(), old.blue(), old.alpha());
        let (hue, saturation, lightness) = color.to_hsl();
        if saturation > 0.0 && BLUE_HUES.contains(&hue) {
            let new = Color::from_hsl(FOLDER_HUE, saturation, lightness * FOLDER_LIGHTNESS);
            *pixel = Color {
                alpha: color.alpha,
                ..new
            }
            .premultiplied();
        }
    }
}

type IconKey = (String, u32, Option<Color>);

/// Finds icons by name and remembers the pictures.
pub struct IconLoader {
    /// Files of every icon by name, with their sizes.
    files: HashMap<String, Vec<(u32, PathBuf)>>,
    pictures: HashMap<IconKey, Option<Rc<Pixmap>>>,
}

impl Default for IconLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl IconLoader {
    /// Lists the icons of the installed themes.
    pub fn new() -> Self {
        Self::from_folders(&data_folders())
    }

    fn from_folders(folders: &[PathBuf]) -> Self {
        let mut files: HashMap<String, Vec<(u32, PathBuf)>> = HashMap::new();
        for theme in THEMES {
            let mut found: HashMap<String, Vec<(u32, PathBuf)>> = HashMap::new();
            for folder in folders {
                collect_theme(&folder.join("icons").join(theme), &mut found);
            }
            for (name, paths) in found {
                files.entry(name).or_insert(paths);
            }
        }
        for folder in folders {
            for (name, path) in icon_files(&folder.join("pixmaps")) {
                files.entry(name).or_insert_with(|| vec![(0, path)]);
            }
        }
        Self {
            files,
            pictures: HashMap::new(),
        }
    }

    fn find(&self, name: &str, size_px: u32) -> Option<PathBuf> {
        if name.starts_with('/') {
            return Some(PathBuf::from(name));
        }
        best_size(self.files.get(name)?.clone(), size_px)
    }

    fn cached(&mut self, name: &str, size_px: u32, color: Option<Color>) -> Option<Rc<Pixmap>> {
        let key = (name.to_owned(), size_px, color);
        if let Some(picture) = self.pictures.get(&key) {
            return picture.clone();
        }
        let picture = self.find(name, size_px).and_then(|path| {
            if path.extension().is_some_and(|extension| extension == "svg") {
                render_svg(&path, size_px)
            } else {
                load_bitmap(&path)
            }
        });
        let picture = picture.map(|mut picture| {
            match color {
                Some(color) => recolor(&mut picture, color),
                None if is_tinted(name) => tint_folder(&mut picture),
                None => {}
            }
            Rc::new(picture)
        });
        self.pictures.insert(key, picture.clone());
        picture
    }

    /// Returns a full color icon.
    pub fn icon(&mut self, name: &str, size_px: u32) -> Option<Rc<Pixmap>> {
        self.cached(name, size_px, None)
    }

    /// Returns a one color icon in the given color.
    pub fn symbol(&mut self, name: &str, size_px: u32, color: Color) -> Option<Rc<Pixmap>> {
        self.cached(name, size_px, Some(color))
    }
}

/// Lists the icon files directly inside a folder.
fn icon_files(folder: &Path) -> Vec<(String, PathBuf)> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .filter_map(|entry| {
            let path = entry.path();
            let extension = path.extension()?.to_str()?;
            let name = path.file_stem()?.to_str()?.to_owned();
            EXTENSIONS.contains(&extension).then_some((name, path))
        })
        .collect()
}

/// Collects a theme that keeps its icons in folders by size and then by kind.
fn collect_theme(theme: &Path, found: &mut HashMap<String, Vec<(u32, PathBuf)>>) {
    for size_folder in fs::read_dir(theme).into_iter().flatten().flatten() {
        let Some(size_px) = size_folder.file_name().to_str().and_then(folder_size_px) else {
            continue;
        };
        for kind_folder in fs::read_dir(size_folder.path()).into_iter().flatten().flatten() {
            for (name, path) in icon_files(&kind_folder.path()) {
                found.entry(name).or_default().push((size_px, path));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_come_from_folder_names() {
        assert_eq!(folder_size_px("48x48"), Some(48));
        assert_eq!(folder_size_px("scalable"), Some(SCALABLE_SIZE_PX));
        assert_eq!(folder_size_px("cursors"), None);
    }

    #[test]
    fn the_smallest_large_enough_size_wins() {
        assert_eq!(best_size(vec![(16, "a"), (48, "b"), (256, "c")], 32), Some("b"));
        assert_eq!(best_size(vec![(16, "a"), (24, "b")], 64), Some("b"));
        assert_eq!(best_size(Vec::<(u32, &str)>::new(), 64), None);
    }

    #[test]
    fn only_the_blue_of_folders_turns_into_rust() {
        assert!(is_tinted("folder") && is_tinted("folder-music") && !is_tinted("folderol"));
        let pixel = |color: Color| {
            let mut picture = Pixmap::new(1, 1).expect("the size is valid");
            picture.pixels_mut()[0] = color.premultiplied();
            tint_folder(&mut picture);
            picture.data()[..3].to_vec()
        };
        let white = pixel(Color::WHITE);
        assert_eq!(white, [u8::MAX; 3]);
        let rust = pixel(Color::from_rgb(0x43_8d_e6));
        assert!(rust[0] > rust[1] && rust[1] > rust[2]);
    }

    #[test]
    fn recoloring_keeps_the_shape() {
        let mut picture = Pixmap::new(2, 1).expect("the size is valid");
        picture.pixels_mut()[0] = resvg::tiny_skia::ColorU8::from_rgba(0, 0, 0, u8::MAX).premultiply();
        recolor(&mut picture, Color::WHITE);
        assert_eq!(picture.data(), &[255, 255, 255, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn a_missing_icon_gives_nothing() {
        let mut loader = IconLoader::from_folders(&[]);
        assert!(loader.icon("no-such-icon", 32).is_none());
    }

    #[test]
    fn a_large_photo_can_become_tiny() {
        let file = std::env::temp_dir().join(format!("rtk-photo-{}.png", std::process::id()));
        let photo = image::RgbImage::from_pixel(5000, 4000, image::Rgb([u8::MAX; 3]));
        photo.save(&file).expect("the folder for temporary files is writable");
        let small = load_thumbnail(&file, 1).expect("the photo is whole");
        assert!(small.width() < 100);
        assert_eq!(small.pixels()[0].red(), u8::MAX);
        std::fs::remove_file(file).expect("the file is ours");
    }
}
