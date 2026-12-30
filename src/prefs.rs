//! Settings persist in the existing sandbox. Keep a thread-safe language
//! snapshot so decoding and system callbacks can return localized errors.
use nsh_core::{platform::Appearance, prelude::*};
use nsh_platform_macos::objc2_foundation::{NSLocale, NSString, NSUserDefaults, ns_string};
use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);
pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}
#[unsafe(no_mangle)]
pub extern "C" fn kantu_english() -> bool {
    english()
}
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Language {
    System,
    Chinese,
    English,
}

impl Language {
    fn resolve(self, locale: &str) -> bool {
        match self {
            Self::Chinese => false,
            Self::English => true,
            Self::System => !locale
                .split(['-', '_'])
                .next()
                .is_some_and(|l| l.eq_ignore_ascii_case("zh")),
        }
    }
    fn activate(self) {
        let first = NSLocale::preferredLanguages()
            .firstObject()
            .map(|s| s.to_string())
            .unwrap_or_default();
        ENGLISH.store(self.resolve(&first), Ordering::Relaxed);
    }
}

fn read(key: &NSString) -> isize {
    NSUserDefaults::standardUserDefaults().integerForKey(key)
}
fn write(key: &NSString, value: isize) {
    NSUserDefaults::standardUserDefaults().setInteger_forKey(value, key);
}
pub fn appearance() -> Appearance {
    match read(ns_string!("KantuAppearance")) {
        1 => Appearance::Light,
        2 => Appearance::Dark,
        _ => Appearance::System,
    }
}
pub fn init_language() -> Language {
    let v = match read(ns_string!("KantuLanguage")) {
        1 => Language::Chinese,
        2 => Language::English,
        _ => Language::System,
    };
    v.activate();
    v
}

pub const INTERVALS: [u64; 4] = [2, 3, 5, 10];
pub fn fast_reopen() -> bool {
    read(ns_string!("QuitOnWindowClose")) == 0
}
#[derive(Clone, Copy)]
pub struct Preferences {
    pub fast_reopen: Signal<bool>,
    pub language: Signal<Language>,
    pub theme: Signal<Appearance>,
    pub interval: Signal<u64>,
    pub repeat: Signal<bool>,
}
impl Preferences {
    pub fn new() -> Self {
        let seconds = read(ns_string!("SlideshowSeconds")) as u64;
        Self {
            fast_reopen: signal(fast_reopen()),
            language: signal(init_language()),
            theme: signal(appearance()),
            interval: signal(if INTERVALS.contains(&seconds) {
                seconds
            } else {
                3
            }),
            repeat: signal(read(ns_string!("StopAtEnd")) == 0),
        }
    }
    pub fn language(self, v: Language) {
        if self.language.get_untracked() != v {
            write(ns_string!("KantuLanguage"), v as isize);
            v.activate();
            self.language.set(v);
        }
    }
    pub fn appearance(self, v: Appearance) {
        write(
            ns_string!("KantuAppearance"),
            match v {
                Appearance::Light => 1,
                Appearance::Dark => 2,
                Appearance::System => 0,
            },
        );
        self.theme.set(v);
        nsh_core::element::set_color_scheme(v);
    }
    pub fn interval(self, seconds: u64) {
        if INTERVALS.contains(&seconds) {
            write(ns_string!("SlideshowSeconds"), seconds as isize);
            self.interval.set(seconds);
        }
    }
    pub fn repeat(self, repeat: bool) {
        write(ns_string!("StopAtEnd"), (!repeat) as isize);
        self.repeat.set(repeat);
    }
    pub fn fast_reopen(self, enabled: bool) {
        write(ns_string!("QuitOnWindowClose"), (!enabled) as isize);
        self.fast_reopen.set(enabled);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_language_overrides_system() {
        assert!(!Language::System.resolve("zh-Hans-CN"));
        assert!(!Language::System.resolve("zh_TW"));
        assert!(Language::System.resolve("en-US"));
        assert!(Language::English.resolve("zh-CN"));
        assert!(!Language::Chinese.resolve("en-US"));
    }
}
