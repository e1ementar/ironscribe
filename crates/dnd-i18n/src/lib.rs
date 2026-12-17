use std::borrow::Cow;
use std::collections::HashMap;

use dnd_domain::Locale;
use fluent_templates::{Loader, fluent_bundle::FluentValue, static_loader};
use unic_langid::{LanguageIdentifier, langid};

static_loader! {
    static LOCALES = {
        locales: "./locales",
        fallback_language: "en-US",
    };
}

const EN_US: LanguageIdentifier = langid!("en-US");
const RU_RU: LanguageIdentifier = langid!("ru-RU");

#[must_use]
pub fn lang_id(locale: Locale) -> LanguageIdentifier {
    match locale {
        Locale::En => EN_US,
        Locale::Ru => RU_RU,
    }
}

#[must_use]
pub fn t(locale: Locale, key: &str) -> String {
    LOCALES.lookup(&lang_id(locale), key)
}

#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn t_args(
    locale: Locale,
    key: &str,
    args: &HashMap<Cow<'static, str>, FluentValue<'_>>,
) -> String {
    LOCALES.lookup_with_args(&lang_id(locale), key, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_en_and_ru_keys() {
        assert!(t(Locale::En, "welcome-title").contains("Dungeon Master"));
        assert!(t(Locale::Ru, "welcome-title").contains("ИИ-мастеру"));
    }
}
