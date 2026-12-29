//! Drawing, text and icons for RNOME.

pub mod canvas;
pub mod color;
pub mod geometry;
pub mod icons;
pub mod text;
pub mod text_area;
#[cfg(feature = "window")]
pub mod window;

pub use canvas::Canvas;
pub use color::Color;
pub use geometry::{Point, Rect, Size};
pub use icons::IconLoader;
pub use resvg::tiny_skia::Pixmap;
pub use text::{Align, FontKind, TextEngine, TextStyle, Weight};
pub use text_area::{Edit, Motion, TextArea, TextAreaLook};
