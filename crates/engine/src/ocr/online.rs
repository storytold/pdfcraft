//! Online recognition services as a job's engine (storytold/pdfcraft#9300, step 5): which can
//! run, the key each reads with, and the recogniser a job that names one gets.
//!
//! A service reads a page only when [`OcrSettings::online`](super::OcrSettings::online) names it:
//! no default, no "automatic" and no failing engine ever falls back to one, and it is listed apart
//! from the installed engines ([`entries`]) so nothing that picks from that list can land on it.
//!
//! **Keys** come from the person and stay out of documents, add-on folders and preferences. The
//! app holds a key typed into Recognize Text for this run only ([`set_session_key`]); a key in the
//! service's environment variable ([`Service::key_variable`]) serves every run and the CLI. The
//! session key wins.

use std::sync::Mutex;

pub use pdfcraft_ocr::online::{SecretString, Service};

use super::OcrSettings;
use super::engines::{EngineEntry, EntrySource};

/// Keys typed in this run of the app, never written anywhere.
static SESSION_KEYS: Mutex<Vec<(Service, SecretString)>> = Mutex::new(Vec::new());

/// Where a service's key comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    /// Typed in this run of the app ([`set_session_key`]).
    Session,
    /// The service's environment variable.
    Environment,
}

/// Hold `key` for `service` until the app closes, or forget the held key with `None`. Nothing is
/// written to disk.
///
/// # Errors
///
/// A key that could not be one ([`pdfcraft_ocr::online::plausible_key`]: printable ASCII with no
/// spaces, at most 512 bytes); the held key is unchanged.
pub fn set_session_key(service: Service, key: Option<&str>) -> Result<(), String> {
    let key = key.map(str::trim).filter(|k| !k.is_empty());
    if let Some(k) = key
        && !pdfcraft_ocr::online::plausible_key(k)
    {
        return Err("an API key is one word of letters, digits and punctuation".into());
    }
    let mut keys = SESSION_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    keys.retain(|(s, _)| *s != service);
    if let Some(k) = key {
        keys.push((service, SecretString::new(k)));
    }
    Ok(())
}

/// Where `service`'s key would come from now, if it has one.
pub fn key_source(service: Service) -> Option<KeySource> {
    if SESSION_KEYS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(s, _)| *s == service) {
        Some(KeySource::Session)
    } else {
        pdfcraft_ocr::online::key_from_environment(service).map(|_| KeySource::Environment)
    }
}

/// The key `service` reads with: the session's, else the environment's.
fn key(service: Service) -> Option<SecretString> {
    let held = SESSION_KEYS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(s, _)| *s == service).map(|(_, k)| k.clone());
    held.or_else(|| pdfcraft_ocr::online::key_from_environment(service))
}

/// Why `service` cannot read now; `None` when it can.
pub fn unavailable(service: Service) -> Option<String> {
    if cfg!(target_arch = "wasm32") {
        return Some("online text recognition is not available in the web build".into());
    }
    match key(service) {
        None => Some(format!("no API key is set for {} (enter one in Recognize Text, or set {})", service.label(), service.key_variable())),
        Some(k) if !pdfcraft_ocr::online::plausible_key(k.expose()) => {
            Some(format!("the API key in {} is not one word of letters, digits and punctuation", service.key_variable()))
        }
        Some(_) => None,
    }
}

/// The language codes a service may be asked to read: every language the app offers anywhere
/// (the services detect the language themselves; the codes are only hints).
pub fn languages() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (code, _) in super::language_catalog() {
        for part in code.split('+') {
            if !out.iter().any(|c| c.eq_ignore_ascii_case(part)) {
                out.push(part.to_string());
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    for (code, _) in pdfcraft_ocr::tesseract::LANGUAGE_CODES {
        if !code.contains('+') && !out.iter().any(|c| c.eq_ignore_ascii_case(code)) {
            out.push((*code).to_string());
        }
    }
    out
}

/// The online services as engine entries, apart from [`super::engines::engine_list`]'s installed
/// ones: each runnable when it has a key.
pub fn entries() -> Vec<EngineEntry> {
    Service::ALL
        .into_iter()
        .map(|s| EngineEntry {
            name: s.id().into(),
            engine: s.id().into(),
            source: EntrySource::Online,
            label: Some(s.label().into()),
            languages: languages(),
            folder: None,
            why_not: unavailable(s),
        })
        .collect()
}

/// The recogniser for the online service `settings` names. Refused when an add-on is named too,
/// when a language is not one the app offers, or when the service has no key.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn recognizer(settings: &OcrSettings, service: Service) -> Result<std::sync::Arc<dyn super::Recognizer>, String> {
    if let Some(model) = &settings.model {
        return Err(format!("choose either the OCR add-on `{model}` or the online service {}, not both; nothing was read", service.label()));
    }
    let offered = languages();
    let unread: Vec<String> =
        pdfcraft_ocr::languages::parse_set(&settings.language)?.into_iter().filter(|c| !offered.iter().any(|o| o.eq_ignore_ascii_case(c))).collect();
    if !unread.is_empty() {
        return Err(format!("{} is not a language PdfCraft offers; nothing was read", unread.join(", ")));
    }
    if let Some(why) = unavailable(service) {
        return Err(format!("{} cannot read: {why}", service.label()));
    }
    let key = key(service).ok_or_else(|| format!("no API key is set for {}", service.label()))?;
    Ok(std::sync::Arc::new(pdfcraft_ocr::online::OnlineRecognizer::new(service, key)))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn recognizer(_settings: &OcrSettings, service: Service) -> Result<std::sync::Arc<dyn super::Recognizer>, String> {
    Err(format!("{} cannot read: {}", service.label(), unavailable(service).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // One test touches the process-wide session keys, so tests cannot race on them.
    #[test]
    fn a_session_key_is_held_until_forgotten_and_a_bad_one_is_refused() {
        let s = Service::GoogleVision;
        set_session_key(s, None).unwrap();
        let before = key_source(s);
        assert!(set_session_key(s, Some("two words")).is_err());
        assert_eq!(key_source(s), before, "a refused key changes nothing");
        set_session_key(s, Some(" typed-key ")).unwrap();
        assert_eq!(key_source(s), Some(KeySource::Session));
        assert!(unavailable(s).is_none());
        assert!(!format!("{:?}", key(s)).contains("typed-key"), "a held key never prints");
        let settings = OcrSettings { online: Some(s), model: Some("my-model".into()), ..Default::default() };
        assert!(recognizer(&settings, s).is_err(), "an add-on and a service at once is refused");
        let settings = OcrSettings { online: Some(s), language: "xx".into(), ..Default::default() };
        assert!(recognizer(&settings, s).is_err(), "a language the app does not offer is refused");
        let settings = OcrSettings { online: Some(s), language: "de+en".into(), ..Default::default() };
        assert!(recognizer(&settings, s).is_ok_and(|r| r.id() == "google-vision"));
        set_session_key(s, Some("")).unwrap();
        assert_eq!(key_source(s), before, "an empty key forgets the held one");
    }
}
