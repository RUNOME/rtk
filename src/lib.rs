//! Drawing, text and icons for RUNOME.

pub mod apps;
pub mod canvas;
pub mod color;
pub mod file_apps;
pub mod file_types;
pub mod geometry;
pub mod icons;
pub mod languages;
#[cfg(feature = "print")]
pub mod print;
#[cfg(feature = "reader")]
pub mod reader;
#[cfg(feature = "window")]
pub mod recent;
pub mod text;
pub mod text_area;
pub mod uri;
#[cfg(feature = "window")]
pub mod window;

pub use canvas::Canvas;
pub use color::Color;
pub use geometry::{Point, Rect, Size};
pub use icons::IconLoader;
pub use resvg::tiny_skia::Pixmap;
pub use text::{Align, FontKind, TextEngine, TextStyle, Weight};
pub use text_area::{Edit, Indentation, Motion, Place, Seek, TextArea, TextAreaLook, TextCounts};
