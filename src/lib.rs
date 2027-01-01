//! Drawing, text and icons for RUNOME.

pub mod apps;
pub mod autostart;
#[cfg(feature = "drawing")]
pub mod canvas;
#[cfg(feature = "drawing")]
pub mod color;
pub mod file_apps;
pub mod file_types;
pub mod folders;
#[cfg(feature = "drawing")]
pub mod geometry;
#[cfg(feature = "drawing")]
pub mod icons;
pub mod languages;
#[cfg(feature = "print")]
pub mod print;
pub mod programs;
#[cfg(feature = "reader")]
pub mod reader;
#[cfg(feature = "window")]
pub mod recent;
#[cfg(feature = "drawing")]
pub mod text;
#[cfg(feature = "drawing")]
pub mod text_area;
pub mod uri;
#[cfg(feature = "window")]
pub mod window;

#[cfg(feature = "drawing")]
pub use canvas::Canvas;
#[cfg(feature = "drawing")]
pub use color::Color;
#[cfg(feature = "drawing")]
pub use geometry::{Point, Rect, Size};
#[cfg(feature = "drawing")]
pub use icons::IconLoader;
#[cfg(feature = "drawing")]
pub use resvg::tiny_skia::Pixmap;
#[cfg(feature = "drawing")]
pub use text::{Align, FontKind, TextEngine, TextStyle, Weight};
#[cfg(feature = "drawing")]
pub use text_area::{Edit, Indentation, Motion, Place, Seek, TextArea, TextAreaLook, TextCounts};
