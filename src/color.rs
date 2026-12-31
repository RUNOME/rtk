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

    /// Returns the hue in degrees, the saturation and the lightness, both from 0 to 1.
    pub fn to_hsl(self) -> (f32, f32, f32) {
        const DEGREES_PER_PART: f32 = 60.0;
        let [red, green, blue] =
            [self.red, self.green, self.blue].map(|channel| f32::from(channel) / f32::from(u8::MAX));
        let (most, least) = (red.max(green).max(blue), red.min(green).min(blue));
        let (range, lightness) = (most - least, f32::midpoint(most, least));
        if range == 0.0 {
            return (0.0, 0.0, lightness);
        }
        let part = if most == red {
            ((green - blue) / range).rem_euclid(6.0)
        } else if most == green {
            (blue - red) / range + 2.0
        } else {
            (red - green) / range + 4.0
        };
        let saturation = range / (1.0 - (2.0 * lightness - 1.0).abs());
        (part * DEGREES_PER_PART, saturation, lightness)
    }

    /// Makes a solid color from a hue in degrees, a saturation and a lightness, both from 0 to 1.
    pub fn from_hsl(hue: f32, saturation: f32, lightness: f32) -> Self {
        const DEGREES_PER_PART: f32 = 30.0;
        const PARTS: f32 = 12.0;
        const RED_START: f32 = 0.0;
        const GREEN_START: f32 = 8.0;
        const BLUE_START: f32 = 4.0;
        let reach = saturation * lightness.min(1.0 - lightness);
        let channel = |start: f32| {
            let part = (start + hue / DEGREES_PER_PART).rem_euclid(PARTS);
            let level = lightness - reach * (part - 3.0).min(9.0 - part).clamp(-1.0, 1.0);
            (level * f32::from(u8::MAX)).round() as u8
        };
        Self::from_channels(channel(RED_START), channel(GREEN_START), channel(BLUE_START), u8::MAX)
    }

    /// Returns the color with an opacity from 0 to 1.
    pub fn with_opacity(self, opacity: f32) -> Self {
        let alpha = (f32::from(u8::MAX) * opacity.clamp(0.0, 1.0)).round() as u8;
        Self { alpha, ..self }
    }

    /// Keeps a share of how much the color covers.
    pub fn faded(self, share: f32) -> Self {
        self.with_opacity(f32::from(self.alpha) / f32::from(u8::MAX) * share)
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
    fn hue_and_lightness_lead_back_to_the_color() {
        for value in [0xc4_54_1a, 0x43_8d_e6, 0xa4_ca_ee, 0x20_80_30, 0x77_77_77] {
            let color = Color::from_rgb(value);
            let (hue, saturation, lightness) = color.to_hsl();
            assert_eq!(Color::from_hsl(hue, saturation, lightness), color);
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
