use std::sync::atomic::{AtomicUsize, Ordering};

use nori_core::settings::{plural_category, PluralCategory};

use crate::catalog::{PLURALS, STRINGS, TAGS};

/// Each row starts with the English lookup key. Other columns follow the same order as TAGS.
const ENGLISH: usize = 0;
static LANGUAGE: AtomicUsize = AtomicUsize::new(ENGLISH);

pub fn set_language(tag: &str) {
    let index = TAGS.iter().position(|&t| t == tag).unwrap_or(ENGLISH);
    LANGUAGE.store(index, Ordering::Relaxed);
}

pub fn language() -> &'static str {
    TAGS[LANGUAGE.load(Ordering::Relaxed)]
}

#[inline]
pub fn tr(english: &str) -> &str {
    let lang = LANGUAGE.load(Ordering::Relaxed);
    if lang == ENGLISH { english } else { lookup(lang, english) }
}

// Keep the binary search out of the English path and out of each caller.
#[inline(never)]
fn lookup(lang: usize, english: &str) -> &str {
    STRINGS.binary_search_by_key(&english, |row| row[ENGLISH]).map_or(english, |i| STRINGS[i][lang])
}

pub(super) struct Forms {
    pub one: &'static str,
    pub few: &'static str,
    pub many: &'static str,
    pub other: &'static str,
}

pub fn tr_plural(key: &str, count: u64, one: &str, other: &str) -> String {
    let lang = LANGUAGE.load(Ordering::Relaxed);
    let forms = if lang == ENGLISH {
        None
    } else {
        PLURALS.binary_search_by_key(&key, |row| row.0).ok().and_then(|i| PLURALS[i].1[lang].as_ref())
    };
    let template = match forms {
        Some(f) => match plural_category(TAGS[lang], count) {
            PluralCategory::One => f.one,
            PluralCategory::Few => f.few,
            PluralCategory::Many => f.many,
            PluralCategory::Other => f.other,
        },
        None if count == 1 => one,
        None => other,
    };
    let n = count.to_string();
    template.replace("%d", &n).replace("{n}", &n)
}
