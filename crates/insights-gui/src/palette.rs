//! Semantic colors shared by the canvas, diff table and inspector.
use crate::theme::ColorScale;
use gpui_kit::component::theme::{Theme, oklch};
use gpui_kit::{Hsla, Rgba, rgb};
use insights_model::TrackDomain;
use insights_query::comparison::Status;
use std::sync::LazyLock;

pub(crate) fn status_ink(theme: &Theme, status: Status) -> Hsla {
    match status {
        Status::Regression => theme.red,
        Status::Improvement => theme.blue,
        Status::Added | Status::Removed => theme.foreground,
        _ => theme.muted_foreground,
    }
}

pub(crate) fn domain_ink(theme: &Theme, domain: TrackDomain) -> Hsla {
    match domain {
        TrackDomain::Gpu => theme.cyan,
        TrackDomain::Cpu => rgb(if theme.is_dark() { 0xd7b999 } else { 0x785632 }).into(),
        TrackDomain::Other => theme.muted_foreground,
    }
}

pub(crate) fn name_color_index(name: &str) -> u8 {
    use std::hash::Hasher;
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(name.as_bytes());
    (hasher.finish() % 8) as u8
}

fn luminance(color: Hsla) -> f32 {
    let Rgba { r, g, b, .. } = color.into();
    let [r, g, b] = [r, g, b].map(|c| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[derive(Clone, Copy)]
pub(crate) struct Swatch {
    pub fill: Hsla,
    pub ink: Hsla,
}

pub(crate) struct ScaleSample {
    pub fill: Hsla,
    ink: Hsla,
    on_light: Hsla,
    on_dark: Hsla,
}

impl ScaleSample {
    // Thin strokes need contrast with the surface even at the ends of the scale.
    pub(crate) fn stroke(&self, dark: bool) -> Hsla {
        if dark { self.on_dark } else { self.on_light }
    }
}

impl ColorScale {
    pub(crate) const ALL: [Self; 5] = [
        Self::Viridis,
        Self::Cividis,
        Self::Inferno,
        Self::Magma,
        Self::Plasma,
    ];

    fn gradient(self) -> colorous::Gradient {
        match self {
            Self::Viridis => colorous::VIRIDIS,
            Self::Cividis => colorous::CIVIDIS,
            Self::Inferno => colorous::INFERNO,
            Self::Magma => colorous::MAGMA,
            Self::Plasma => colorous::PLASMA,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Viridis => "Viridis",
            Self::Cividis => "Cividis",
            Self::Inferno => "Inferno",
            Self::Magma => "Magma",
            Self::Plasma => "Plasma",
        }
    }

    pub(crate) fn sample(self, ratio: f32) -> &'static ScaleSample {
        // Cache the entire ramp so painting a dense lane needs no color conversions.
        static RAMPS: LazyLock<[[ScaleSample; 256]; ColorScale::ALL.len()]> = LazyLock::new(|| {
            ColorScale::ALL.map(|scale| {
                let gradient = scale.gradient();
                std::array::from_fn(|i| {
                    let color = gradient.eval_rational(i, 256);
                    let fill = Hsla::from(rgb(u32::from_be_bytes([0, color.r, color.g, color.b])));
                    let ink = if luminance(fill) > 0.179 {
                        Hsla::black()
                    } else {
                        Hsla::white()
                    };
                    ScaleSample {
                        fill,
                        ink,
                        on_light: fill.blend(Hsla::black().opacity(0.5)),
                        on_dark: fill.blend(Hsla::white().opacity(0.5)),
                    }
                })
            })
        });
        &RAMPS[self as usize][(ratio.clamp(0., 1.) * 255.).round() as usize]
    }

    pub(crate) fn duration(self, duration_ns: f64, budget_ns: u64) -> Swatch {
        let ratio = (duration_ns / (2. * budget_ns.max(1) as f64)).sqrt();
        let sample = self.sample(ratio as f32);
        Swatch {
            fill: sample.fill,
            ink: sample.ink,
        }
    }
}

pub(crate) struct TimelinePalette {
    bands: [[Hsla; 8]; 3],
    pub ink: Hsla,
    pub container: Hsla,
    pub mixed: Hsla,
}

impl TimelinePalette {
    fn new(dark: bool) -> Self {
        let hues = [
            [182., 199., 215., 231., 247., 263., 279., 165.],
            [39., 54., 68., 81., 305., 322., 347., 18.],
            [180., 202., 220., 258., 289., 312., 30., 65.],
        ];
        let lightness = if dark { 0.51 } else { 0.635 };
        Self {
            bands: std::array::from_fn(|i| {
                hues[i].map(|h| oklch(lightness, [0.074, 0.05, 0.032][i], h))
            }),
            ink: rgb(if dark { 0xf4f7fb } else { 0x11151c }).into(),
            container: rgb(if dark { 0x3a424f } else { 0xbfc8d2 }).into(),
            mixed: rgb(if dark { 0x616c7b } else { 0x81909d }).into(),
        }
    }

    pub fn get(dark: bool) -> &'static Self {
        static DARK: LazyLock<TimelinePalette> = LazyLock::new(|| TimelinePalette::new(true));
        static LIGHT: LazyLock<TimelinePalette> = LazyLock::new(|| TimelinePalette::new(false));
        if dark { &DARK } else { &LIGHT }
    }

    pub fn slice(&self, domain: TrackDomain, name_index: u8) -> Hsla {
        self.bands[match domain {
            TrackDomain::Gpu => 0,
            TrackDomain::Cpu => 1,
            TrackDomain::Other => 2,
        }][name_index as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_scales_have_legible_labels_and_share_a_budget() {
        for (index, scale) in ColorScale::ALL.into_iter().enumerate() {
            assert_eq!(scale as usize, index);
            for i in 0..=255 {
                let swatch = scale.sample(i as f32 / 255.);
                assert!(contrast(swatch.ink, swatch.fill) >= 4.5);
            }
            assert_eq!(scale.duration(0., 100).fill, scale.sample(0.).fill);
            assert_eq!(scale.duration(50., 100).fill, scale.sample(0.5).fill);
            assert_eq!(scale.duration(200., 100).fill, scale.sample(1.).fill);
            assert_eq!(scale.duration(1e9, 100).fill, scale.sample(1.).fill);
        }
    }

    #[gpui_kit::test]
    fn data_scale_strokes_contrast_with_both_themes(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::theme::{ActiveTheme, ThemeMode};
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(ThemeMode::Dark, cx);
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                Theme::change(mode, None, cx);
                let t = cx.theme();
                for scale in ColorScale::ALL {
                    for i in 0..=255 {
                        let stroke = scale.sample(i as f32 / 255.).stroke(t.is_dark());
                        assert!(contrast(stroke, t.background) >= 3.);
                        assert!(contrast(stroke, t.muted) >= 3.);
                    }
                }
            }
        });
    }

    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn workbench_text_contrast() {
        for dark in [true, false] {
            let c = crate::style::ChromeStyle::palette(dark);
            for bg in [
                c.page, c.bar, c.panel, c.raised, c.hover, c.selected, c.field, c.segment,
            ] {
                for fg in [c.text, c.secondary, c.accent] {
                    assert!(contrast(fg, bg) >= 4.5, "{fg:?} on {bg:?}");
                }
            }
        }
    }

    #[test]
    fn slice_labels_and_foreground_contrast() {
        for dark in [true, false] {
            let p = TimelinePalette::get(dark);
            for c in p.bands.iter().flatten().chain([&p.container, &p.mixed]) {
                assert!(
                    contrast(p.ink, *c) >= 4.5,
                    "{c:?} contrast {}",
                    contrast(p.ink, *c)
                );
            }
            let theme: serde_json::Value =
                serde_json::from_str(include_str!("../../../themes/echo.json")).unwrap();
            let colors = &theme["themes"][usize::from(dark)]["colors"];
            let col = |k: &str| {
                Hsla::from(rgb(u32::from_str_radix(
                    &colors[k].as_str().unwrap()[1..],
                    16,
                )
                .unwrap()))
            };
            for fg in [
                "foreground",
                "muted.foreground",
                "base.red",
                "base.blue",
                "base.yellow",
                "base.cyan",
            ] {
                for bg in [
                    "background",
                    "sidebar.background",
                    "table.active.background",
                    "table.head.background",
                ] {
                    assert!(contrast(col(fg), col(bg)) >= 4.5, "{fg} on {bg}");
                }
            }
        }
    }
}
