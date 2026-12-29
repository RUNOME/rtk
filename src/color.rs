//! Colors with straight alpha.

use resvg::tiny_skia::{ColorU8, PremultipliedColorU8};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl Color {
    pub const WHITE: Self = Self::from_rgb(0xff_ff_ff);
    pub const BLACK: Self = Self::from_rgb(0x00_00_00);
    pub const TRANSPARENT: Self = Self {
        red: 0,
        green: 0,
        blue: 0,
        alpha: 0,
    };

    /// Reads a color written as 0xRRGGBB.
    pub const fn from_rgb(value: u32) -> Self {
        let [_, red, green, blue] = value.to_be_bytes();
        Self {
            red,
            green,
            blue,
            alpha: u8::MAX,
        }
    }

    pub const fn from_channels(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    /// Returns the color the way pictures store it.
    pub fn premultiplied(self) -> PremultipliedColorU8 {
        ColorU8::from_rgba(self.red, self.green, self.blue, self.alpha).premultiply()
    }

    /// Returns the color with an opacity from 0 to 1.
    pub fn with_opacity(self, opacity: f32) -> Self {
        let alpha = (f32::from(u8::MAX) * opacity.clamp(0.0, 1.0)).round() as u8;
        Self { alpha, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_read_in_order() {
        let color = Color::from_rgb(0x12_34_56);
        assert_eq!((color.red, color.green, color.blue), (0x12, 0x34, 0x56));
        assert_eq!(color.alpha, u8::MAX);
    }

    #[test]
    fn opacity_outside_the_range_is_limited() {
        assert_eq!(Color::WHITE.with_opacity(4.0).alpha, u8::MAX);
        assert_eq!(Color::WHITE.with_opacity(-1.0).alpha, 0);
    }
}
