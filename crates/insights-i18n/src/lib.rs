//! Presentation strings for the desktop, offline reports, and human-readable CLI output.
//!
//! Powered by `rust-i18n` with external `locales/en.json` and `locales/zh-CN.json` catalogs.
//! Trace data, command names, serialization, and persistent IDs stay locale-independent.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::sync::LazyLock;

rust_i18n::i18n!("locales", fallback = "en");

const EN_JSON: &str = include_str!("../locales/en.json");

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

    /// Look up a semantic key (e.g. `"ui.common.settings"`) in this locale.
    pub fn get(self, key: &'static str) -> &'static str {
        match _rust_i18n_translate(self.tag(), key) {
            Cow::Borrowed(text) => text,
            Cow::Owned(_) => key,
        }
    }

    /// Translate a dynamic runtime English message (such as a diagnostic warning from
    /// `insights-query`, `insights-ingest`, or `insights-tools`), falling back to `message`.
    pub fn translate(self, message: &str) -> &str {
        match self {
            Self::English => message,
            Self::SimplifiedChinese => DYNAMIC_ZH_CN.get(message).copied().unwrap_or(message),
        }
    }
}

fn flatten_json(value: &Value, prefix: &str, out: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let next = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_json(v, &next, out);
            }
        }
        Value::String(s) => {
            out.insert(prefix.to_owned(), s.clone());
        }
        _ => {}
    }
}

static EN_ENTRIES: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    let value: Value = serde_json::from_str(EN_JSON).expect("valid locales/en.json");
    let mut out = BTreeMap::new();
    flatten_json(&value, "", &mut out);
    out
});

static DYNAMIC_ZH_CN: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for (key, en) in EN_ENTRIES.iter() {
        if key.starts_with("report.") || en.contains("%{") {
            continue;
        }
        if let Cow::Borrowed(zh) = _rust_i18n_translate("zh-CN", key) {
            if key.starts_with("diag.") {
                map.insert(en.clone(), zh);
            } else {
                map.entry(en.clone()).or_insert(zh);
            }
        }
    }
    map
});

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

/// Look up a semantic translation key in the active locale.
pub fn get(key: &'static str) -> &'static str {
    locale().get(key)
}

/// Look up the English text for a semantic translation key (useful for locale-independent
/// search keywords such as the command palette).
pub fn get_en(key: &'static str) -> &'static str {
    Locale::English.get(key)
}

/// Translate a dynamic runtime English message using the active locale.
pub fn tr(message: &str) -> &str {
    locale().translate(message)
}

/// Interpolate `%{name}` placeholders in a translated template in a single pass.
pub fn format_key(key: &str, args: &[(&str, &dyn Display)]) -> String {
    let template = _rust_i18n_translate(locale().tag(), key);
    let mut out = String::with_capacity(template.len() + args.len() * 8);
    let mut rest = template.as_ref();
    while let Some(start) = rest.find("%{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find('}') {
            let name = &after[..end];
            if let Some((_, val)) = args.iter().find(|(k, _)| *k == name) {
                use std::fmt::Write;
                let _ = write!(out, "{val}");
            } else {
                out.push_str("%{");
                out.push_str(name);
                out.push('}');
            }
            rest = &after[end + 1..];
        } else {
            out.push_str("%{");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Return all `report.*` labels for the active locale, keyed without the `report.` prefix,
/// for embedding into self-contained offline HTML reports.
pub fn report_catalog() -> BTreeMap<String, String> {
    let tag = locale().tag();
    EN_ENTRIES
        .keys()
        .filter_map(|key| {
            let short = key.strip_prefix("report.")?;
            let text = _rust_i18n_translate(tag, key);
            Some((short.to_owned(), text.into_owned()))
        })
        .collect()
}

/// Look up a translation key in the active locale.
#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::get($key)
    };
}

/// Look up the English text of a translation key.
#[macro_export]
macro_rules! t_en {
    ($key:literal) => {
        $crate::get_en($key)
    };
}

/// Format a translated template with named `%{var}` placeholders.
#[macro_export]
macro_rules! tf {
    ($key:literal, $($name:ident = $val:expr),+ $(,)?) => {
        $crate::format_key($key, &[$( (stringify!($name), &$val) ),+])
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    const ZH_CN_JSON: &str = include_str!("../locales/zh-CN.json");

    fn extract_placeholders(template: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut rest = template;
        while let Some(pos) = rest.find("%{") {
            let after = &rest[pos + 2..];
            let end = after
                .find('}')
                .unwrap_or_else(|| panic!("unclosed placeholder in {template:?}"));
            out.insert(after[..end].to_owned());
            rest = &after[end + 1..];
        }
        // Also verify positional `{0}` placeholders used by report.js
        let bytes = template.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'{' && (i == 0 || bytes[i - 1] != b'%') {
                let start = i + 1;
                let end = template[start..]
                    .find('}')
                    .map(|off| start + off)
                    .unwrap_or_else(|| panic!("unclosed brace in {template:?}"));
                out.insert(format!("{{{}}}", &template[start..end]));
                i = end + 1;
            } else {
                i += 1;
            }
        }
        out
    }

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
    fn semantic_keys_formatting_and_report_catalog_switch_with_locale() {
        let original = locale();
        set_locale(Locale::SimplifiedChinese);
        assert_eq!(t!("ui.common.settings"), "设置");
        assert_eq!(t_en!("ui.common.settings"), "Settings");
        assert_eq!(tf!("ui.inspector.frame_num", v = 112), "第 112 帧");
        assert_eq!(tr("periodic"), "周期性");
        let zh_report = report_catalog();
        assert_eq!(
            zh_report.get("frame_p95").map(String::as_str),
            Some("帧时间 P95")
        );

        set_locale(Locale::English);
        assert_eq!(t!("ui.common.settings"), "Settings");
        assert_eq!(tf!("ui.inspector.frame_num", v = 112), "Frame #112");
        assert_eq!(tr("periodic"), "periodic");
        let en_report = report_catalog();
        assert_eq!(
            en_report.get("frame_p95").map(String::as_str),
            Some("Frame P95")
        );
        assert_eq!(en_report.len(), zh_report.len());
        set_locale(original);
    }

    #[test]
    fn locales_have_exact_key_and_placeholder_parity() {
        let zh_val: Value = serde_json::from_str(ZH_CN_JSON).expect("valid locales/zh-CN.json");
        let mut zh_entries = BTreeMap::new();
        flatten_json(&zh_val, "", &mut zh_entries);

        let en_keys: BTreeSet<_> = EN_ENTRIES.keys().collect();
        let zh_keys: BTreeSet<_> = zh_entries.keys().collect();
        assert_eq!(
            en_keys, zh_keys,
            "en.json and zh-CN.json key sets must match"
        );

        for (key, en_text) in EN_ENTRIES.iter() {
            let zh_text = &zh_entries[key];
            assert!(!en_text.is_empty(), "empty en.json value for {key}");
            assert!(!zh_text.is_empty(), "empty zh-CN.json value for {key}");
            assert_eq!(
                extract_placeholders(en_text),
                extract_placeholders(zh_text),
                "placeholder mismatch for key {key}"
            );
            assert!(
                matches!(_rust_i18n_translate("en", key), Cow::Borrowed(_)),
                "rust-i18n did not load en key {key}"
            );
            assert!(
                matches!(_rust_i18n_translate("zh-CN", key), Cow::Borrowed(_)),
                "rust-i18n did not load zh-CN key {key}"
            );
        }
    }

    fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    fn scan_macro_keys(content: &str, prefix: &str, is_js: bool) -> Vec<String> {
        let bytes = content.as_bytes();
        let mut keys = Vec::new();
        let mut offset = 0;
        while let Some(rel) = content[offset..].find(prefix) {
            let pos = offset + rel;
            let boundary_ok = pos == 0
                || !(bytes[pos - 1].is_ascii_alphanumeric()
                    || bytes[pos - 1] == b'_'
                    || (is_js && bytes[pos - 1] == b'.'));
            let after_prefix = pos + prefix.len();
            offset = after_prefix;
            if !boundary_ok {
                continue;
            }
            let trimmed = content[after_prefix..].trim_start();
            let Some(quote) = trimmed.as_bytes().first().copied() else {
                continue;
            };
            if quote != b'"' && !(is_js && quote == b'\'') {
                continue;
            }
            let after_quote = &trimmed[1..];
            if let Some(end) = after_quote.find(quote as char) {
                keys.push(after_quote[..end].to_string());
                offset = content.len() - after_quote.len() + end + 1;
            }
        }
        keys
    }

    #[test]
    fn all_workspace_keys_exist_in_locale_catalogs() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        for sub in ["crates/insights-cli/src", "crates/insights-gui/src"] {
            collect_rs_files(&workspace.join(sub), &mut files);
        }
        let mut checked_rust_keys = 0usize;
        for file in files {
            let content = std::fs::read_to_string(&file).unwrap();
            for prefix in ["t!(", "t_en!(", "tf!(", "cmd_item!("] {
                for key in scan_macro_keys(&content, prefix, false) {
                    checked_rust_keys += 1;
                    assert!(
                        EN_ENTRIES.contains_key(&key),
                        "unknown i18n key {key:?} in {}",
                        file.display()
                    );
                }
            }
        }
        assert!(
            checked_rust_keys > 100,
            "expected to scan workspace i18n keys"
        );

        let report_js =
            std::fs::read_to_string(workspace.join("crates/insights-cli/assets/report.js"))
                .unwrap();
        let js_keys = scan_macro_keys(&report_js, "t(", true);
        assert!(!js_keys.is_empty(), "expected to scan report.js i18n keys");
        for short_key in js_keys {
            let full_key = format!("report.{short_key}");
            assert!(
                EN_ENTRIES.contains_key(&full_key),
                "unknown report.js i18n key {short_key:?}"
            );
        }
    }

    #[test]
    fn all_tool_roles_have_chinese_translations() {
        for &kind in insights_tools::ToolKind::ALL {
            let role = kind.role();
            assert_ne!(
                Locale::SimplifiedChinese.translate(role),
                role,
                "ToolKind::{kind:?} role {role:?} is missing a diag.* zh-CN translation"
            );
        }
    }
}
