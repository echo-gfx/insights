//! Presentation strings for the desktop and human-readable CLI output.
//! Trace data, command names, serialization and persistent IDs stay locale-independent.

mod zh_cn;

use serde::{Deserialize, Serialize};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
    #[default]
    #[serde(rename = "system", other)]
    System,
}

impl Language {
    pub fn resolve(self) -> Locale {
        match self {
            Self::English => Locale::English,
            Self::SimplifiedChinese => Locale::SimplifiedChinese,
            Self::System => sys_locale::get_locale()
                .as_deref()
                .map_or(Locale::English, Locale::from_tag),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    English,
    SimplifiedChinese,
}

impl Locale {
    fn from_tag(tag: &str) -> Self {
        let cleaned = tag.split(['.', '@']).next().unwrap_or_default();
        let mut parts = cleaned.split(['-', '_']);
        if parts.next().is_some_and(|s| s.eq_ignore_ascii_case("zh")) {
            match parts
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "" | "cn" | "sg" | "hans" => return Self::SimplifiedChinese,
                _ => {}
            }
        }
        Self::English
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::SimplifiedChinese => "zh-CN",
        }
    }

    pub fn translate(self, message: &str) -> &str {
        match self {
            Self::English => message,
            Self::SimplifiedChinese => zh_cn::translate(message),
        }
    }
}

// Presentation runs on the application thread. Each CLI/test invocation can
// select a language without changing worker data or the process environment.
thread_local! {
    static CURRENT: Cell<Locale> = const { Cell::new(Locale::English) };
}

pub fn set_locale(locale: Locale) {
    CURRENT.set(locale);
}

pub fn locale() -> Locale {
    CURRENT.get()
}

/// English messages double as fallback text for untranslated keys.
pub fn tr(message: &str) -> &str {
    locale().translate(message)
}

/// Keep formatting type-checked in both languages. Use explicit named arguments
/// for captured variables so translations may reorder them.
#[macro_export]
macro_rules! tr_format {
    ($message:tt, $($args:tt)*) => {
        match $crate::locale() {
            $crate::Locale::English => format!($message, $($args)*),
            $crate::Locale::SimplifiedChinese => format!($crate::zh_cn_format!($message), $($args)*),
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_locale_tags_and_fallbacks() {
        for tag in ["zh", "zh_CN.UTF-8", "zh-Hans", "ZH-Hans-CN", "zh-SG"] {
            assert_eq!(Locale::from_tag(tag), Locale::SimplifiedChinese);
        }
        for tag in ["C", "en_US.UTF-8", "ja-JP", "zh-Hant", "zh-TW", ""] {
            assert_eq!(Locale::from_tag(tag), Locale::English);
        }
        assert_eq!(
            Locale::SimplifiedChinese.translate("future label"),
            "future label"
        );
    }

    #[test]
    fn switching_language_preserves_formatted_values() {
        let original = locale();
        set_locale(Locale::SimplifiedChinese);
        assert_eq!(tr("Settings"), "设置");
        assert_eq!(tr_format!("Frame #{}", 112), "第 112 帧");
        set_locale(Locale::English);
        assert_eq!(tr("Settings"), "Settings");
        assert_eq!(tr_format!("Frame #{}", 112), "Frame #112");
        set_locale(original);
    }
}
