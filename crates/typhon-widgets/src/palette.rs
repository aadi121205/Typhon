//! Colour tokens and the categorical palette for plots.

use crate::Level;
use gtk4::gdk::RGBA;

const fn hex(v: u32) -> RGBA {
    RGBA::new(
        ((v >> 16) & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        (v & 0xff) as f32 / 255.0,
        1.0,
    )
}

/// The same colour with another opacity.
pub fn alpha(c: RGBA, a: f32) -> RGBA {
    RGBA::new(c.red(), c.green(), c.blue(), a)
}

/// Design tokens for one theme (see docs/ARCHITECTURE.md).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub bg: RGBA,
    pub panel: RGBA,
    pub raised: RGBA,
    pub line: RGBA,
    pub text: RGBA,
    pub dim: RGBA,
    pub accent: RGBA,
    pub ok: RGBA,
    pub warn: RGBA,
    pub danger: RGBA,
    /// Text on a solid semantic fill.
    pub on_fill: RGBA,
    pub path: RGBA,
    pub guided: RGBA,
    /// `guided` darkened where needed so that it is legible as text on `panel`.
    pub guided_text: RGBA,
    pub sky: RGBA,
    pub ground: RGBA,
}

impl Palette {
    pub const DARK: Palette = Palette {
        dark: true,
        bg: hex(0x14171a),
        panel: hex(0x1c2024),
        raised: hex(0x262b30),
        line: hex(0x363d44),
        text: hex(0xeceff1),
        dim: hex(0xa4adb5),
        accent: hex(0x4aa3ff),
        ok: hex(0x4cc38a),
        warn: hex(0xf2b33d),
        danger: hex(0xff6b61),
        on_fill: hex(0x14171a),
        path: hex(0xffd447),
        guided: hex(0xd68cff),
        guided_text: hex(0xd68cff),
        sky: hex(0x243447),
        ground: hex(0x3b3228),
    };

    pub const LIGHT: Palette = Palette {
        dark: false,
        bg: hex(0xf4f5f6),
        panel: hex(0xffffff),
        raised: hex(0xe9ecee),
        line: hex(0xc6ccd1),
        text: hex(0x14171a),
        dim: hex(0x525c65),
        accent: hex(0x0b63c4),
        ok: hex(0x13733f),
        warn: hex(0x8a5a00),
        danger: hex(0xb3261e),
        on_fill: hex(0xffffff),
        path: hex(0xffd447),
        guided: hex(0xd68cff),
        guided_text: hex(0x7a1fb0),
        sky: hex(0x7fa6cc),
        ground: hex(0x9c856b),
    };

    /// Tokens for the theme libadwaita is showing now. Call on the GTK thread.
    pub fn current() -> Palette {
        if libadwaita::StyleManager::default().is_dark() {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }

    pub fn level(&self, level: Level) -> RGBA {
        match level {
            Level::Unknown => self.dim,
            Level::Ok => self.ok,
            Level::Warn => self.warn,
            Level::Danger => self.danger,
        }
    }

    /// Colour and dash pattern of the `index`th plot series. The first eight are solid; later ones repeat the hues
    /// with a dash pattern, so 24 series stay distinct.
    pub fn series(&self, index: usize) -> SeriesStyle {
        let table = if self.dark {
            &SERIES_DARK
        } else {
            &SERIES_LIGHT
        };
        SeriesStyle {
            color: table[index % table.len()],
            dash: match (index / table.len()) % 3 {
                0 => &[],
                1 => &[7.0, 4.0],
                _ => &[2.0, 3.0],
            },
        }
    }
}

/// How to stroke one plot series.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeriesStyle {
    pub color: RGBA,
    pub dash: &'static [f32],
}

// Chosen by search for the largest minimum OKLab distance between every pair under normal, protan, deutan and tritan
// vision, with at least 3:1 contrast against `panel`. The test below keeps it that way.
const SERIES_DARK: [RGBA; 8] = [
    hex(0x507bfa),
    hex(0xcbcb4d),
    hex(0x50fafa),
    hex(0xdf05a9),
    hex(0xfb82a0),
    hex(0x82bffb),
    hex(0x7c7c03),
    hex(0xfbfb82),
];
const SERIES_LIGHT: [RGBA; 8] = [
    hex(0x0404ae),
    hex(0xf9551f),
    hex(0x28718a),
    hex(0x8c1ff9),
    hex(0xb13333),
    hex(0x748dd6),
    hex(0x7c0303),
    hex(0x511c62),
];

#[cfg(test)]
mod tests {
    use super::*;

    type M3 = [[f32; 3]; 3];
    const NORMAL: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    // Machado et al. 2009, severity 1.0.
    const PROTAN: M3 = [
        [0.152286, 1.052583, -0.204868],
        [0.114503, 0.786281, 0.099216],
        [-0.003882, -0.048116, 1.051998],
    ];
    const DEUTAN: M3 = [
        [0.367322, 0.860646, -0.227968],
        [0.280085, 0.672501, 0.047413],
        [-0.011820, 0.042940, 0.968881],
    ];
    const TRITAN: M3 = [
        [1.255528, -0.076749, -0.178779],
        [-0.078411, 0.930809, 0.147602],
        [0.004733, 0.691367, 0.303900],
    ];

    fn linear(c: RGBA) -> [f32; 3] {
        [c.red(), c.green(), c.blue()].map(|x| {
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        })
    }

    fn oklab(c: RGBA, m: &M3) -> [f32; 3] {
        let l = linear(c);
        let [r, g, b] =
            m.map(|row| (row[0] * l[0] + row[1] * l[1] + row[2] * l[2]).clamp(0.0, 1.0));
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        [
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        ]
    }

    fn contrast(a: RGBA, b: RGBA) -> f32 {
        let y = |c| {
            let [r, g, b] = linear(c);
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let (a, b) = (y(a), y(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn series_are_distinct_for_every_kind_of_colour_vision() {
        for p in [Palette::DARK, Palette::LIGHT] {
            for matrix in [NORMAL, PROTAN, DEUTAN, TRITAN] {
                for i in 0..8 {
                    for j in 0..i {
                        let a = oklab(p.series(i).color, &matrix);
                        let b = oklab(p.series(j).color, &matrix);
                        let d = a
                            .iter()
                            .zip(b)
                            .map(|(a, b)| (a - b).powi(2))
                            .sum::<f32>()
                            .sqrt()
                            * 100.0;
                        assert!(d > 10.0, "dark={} {i}/{j}: {d}", p.dark);
                    }
                }
            }
        }
    }

    #[test]
    fn series_contrast_with_the_plot_background() {
        for p in [Palette::DARK, Palette::LIGHT] {
            for i in 0..8 {
                assert!(contrast(p.series(i).color, p.panel) >= 3.0);
            }
        }
    }

    #[test]
    fn later_series_differ_by_dash() {
        let p = Palette::DARK;
        for i in 0..24 {
            for j in 0..i {
                assert_ne!(p.series(i), p.series(j));
            }
        }
    }

    #[test]
    fn text_tokens_are_legible() {
        for p in [Palette::DARK, Palette::LIGHT] {
            for c in [
                p.text,
                p.dim,
                p.accent,
                p.ok,
                p.warn,
                p.danger,
                p.guided_text,
            ] {
                assert!(contrast(c, p.panel) >= 4.5, "{c:?}");
            }
            for c in [p.ok, p.warn, p.danger, p.accent] {
                assert!(contrast(p.on_fill, c) >= 4.5, "{c:?}");
            }
            assert!(contrast(p.text, p.sky) >= 4.5 && contrast(p.text, p.ground) >= 4.5);
        }
    }
}
