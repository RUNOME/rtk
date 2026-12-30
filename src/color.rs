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

    /// Reads a color written as `#RRGGBB`, where the mark at the start may be missing.
    pub fn from_hex(text: &str) -> Option<Self> {
        const DIGITS: usize = 6;
        const HEX: u32 = 16;
        let digits = text.trim().trim_start_matches('#');
        let is_whole = digits.len() == DIGITS && digits.bytes().all(|digit| digit.is_ascii_hexdigit());
        let value = u32::from_str_radix(digits, HEX).ok().filter(|_| is_whole)?;
        Some(Self::from_rgb(value))
    }

    /// Writes the color as `#RRGGBB`, without its opacity.
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.red, self.green, self.blue)
    }

    /// Returns how bright the color looks, from 0 for black to 1 for white.
    pub fn brightness(self) -> f32 {
        const RED_SHARE: f32 = 0.2126;
        const GREEN_SHARE: f32 = 0.7152;
        const BLUE_SHARE: f32 = 0.0722;
        let light =
            f32::from(self.red) * RED_SHARE + f32::from(self.green) * GREEN_SHARE + f32::from(self.blue) * BLUE_SHARE;
        light / f32::from(u8::MAX)
    }

    /// Returns the color the way pictures store it.
    pub fn premultiplied(self) -> PremultipliedColorU8 {
        ColorU8::from_rgba(self.red, self.green, self.blue, self.alpha).premultiply()
    }

    /// Returns a color between two, where the share says how much of the other there is.
    pub fn mix(self, other: Self, share: f32) -> Self {
        let between = |own: u8, other: u8| (f32::from(own) + (f32::from(other) - f32::from(own)) * share).round() as u8;
        Self {
            red: between(self.red, other.red),
            green: between(self.green, other.green),
            blue: between(self.blue, other.blue),
            alpha: between(self.alpha, other.alpha),
        }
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
    fn hexadecimal_colors_come_back_the_same() {
        let color = Color::from_rgb(0x0a_b9_dc);
        assert_eq!(color.to_hex(), "#0AB9DC");
        assert_eq!(Color::from_hex(" #0ab9dc"), Some(color));
        assert_eq!(Color::from_hex("0AB9DC"), Some(color));
        for wrong in ["", "#fff", "#12345g", "+12345", "#1234567"] {
            assert_eq!(Color::from_hex(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn channels_are_read_in_order() {
        let color = Color::from_rgb(0x12_34_56);
        assert_eq!((color.red, color.green, color.blue), (0x12, 0x34, 0x56));
        assert_eq!(color.alpha, u8::MAX);
    }

    #[test]
    fn a_mix_lies_between_both_colors() {
        assert_eq!(Color::BLACK.mix(Color::WHITE, 0.0), Color::BLACK);
        assert_eq!(Color::BLACK.mix(Color::WHITE, 1.0), Color::WHITE);
        assert_eq!(
            Color::from_rgb(0x00_64_c8).mix(Color::from_rgb(0x64_00_c8), 0.5),
            Color::from_rgb(0x32_32_c8)
        );
    }

    #[test]
    fn opacity_outside_the_range_is_limited() {
        assert_eq!(Color::WHITE.with_opacity(4.0).alpha, u8::MAX);
        assert_eq!(Color::WHITE.with_opacity(-1.0).alpha, 0);
    }
}
