//! The screens of the computer, for programs that set them up.

use smithay_client_toolkit::output::{Mode, OutputInfo};

use crate::Rect;

/// A picture size with the number of pictures in 1000 seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenMode {
    pub width_px: i32,
    pub height_px: i32,
    pub refresh_mhz: i32,
    pub is_used: bool,
    /// Whether the screen shows this size best.
    pub is_preferred: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    /// The name of the connector, such as `HDMI-A-1`.
    pub name: String,
    /// Which part of the desktop it shows, in logical pixels.
    pub area: Rect,
    pub modes: Vec<ScreenMode>,
}

impl From<&Mode> for ScreenMode {
    fn from(mode: &Mode) -> Self {
        Self {
            width_px: mode.dimensions.0,
            height_px: mode.dimensions.1,
            refresh_mhz: mode.refresh_rate,
            is_used: mode.current,
            is_preferred: mode.preferred,
        }
    }
}

impl Screen {
    /// Returns nothing for a screen that has no name or place yet.
    pub(super) fn new(info: &OutputInfo) -> Option<Self> {
        let ((x, y), (width, height)) = info.logical_position.zip(info.logical_size)?;
        Some(Self {
            name: info.name.clone()?,
            area: Rect::new(x as f32, y as f32, width as f32, height as f32),
            modes: info.modes.iter().map(ScreenMode::from).collect(),
        })
    }
}
