//! Recognize Text's "Online service" rows (storytold/pdfcraft#9300, step 5): reading pages with a
//! text recognition service on the internet instead of an engine on this computer.
//!
//! The choice is off whenever the dialog opens fresh in a run of the app and is never saved, and
//! only the run Recognize Text starts reads with it: Edit's automatic reading of a scanned page,
//! the Verify screen's re-reads and multiple-file runs keep the engines on this computer.
//!
//! The API key is typed into a masked field and held for this run of the app only
//! (`pdfcraft_engine::ocr::online::set_session_key`); it is never saved, and never goes through the
//! dialog's fields, the preferences, a command or the automation interface. Departing from rule 14
//! (state changes through registered commands) is deliberate here: a command would carry the key
//! through the automation interface. Agents use the service's environment variable instead.

use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Show as _, clicked};
use craft::ui::display::Text;
use craft::ui::patterns::form_dialogs::{Param, ParamKind, PasswordFields};
use craft::ui::runtime::env::Label;
use pdfcraft_engine::ocr::online::{self, KeySource, Service};

/// The dialog field that holds the chosen service's id, or [`OFF`].
pub(super) const FIELD: &str = "online";

/// The field's value while no service is chosen.
pub(super) const OFF: &str = "off";

/// The service the dialog's field names, if any.
pub(super) fn chosen(value: Option<&str>) -> Option<Service> {
    value.and_then(Service::parse)
}

/// Why `service` can't read yet, in the interface's language; `None` when it can.
pub(super) fn unavailable_text(service: Service) -> Option<String> {
    online::unavailable(service)?;
    Some(crate::i18n::fmt(
        tl!("Enter an API key for {service} under Online service, or set {variable} before starting PdfCraft."),
        &[("service", service.label()), ("variable", service.key_variable())],
    ))
}

/// The notice beside OK while a service is chosen: where the pages go.
pub(super) fn sending_notice(service: Service) -> String {
    crate::i18n::fmt(
        tl!("Each page read is sent to {host} as a picture. Choose Off for documents that must stay on this computer."),
        &[("host", service.host())],
    )
}

/// The section's rows: the service choice and, while one is chosen, its key.
pub(super) fn params() -> Vec<Param> {
    let mut services = vec![(OFF.to_string(), tl!("Off: read on this computer").into())];
    services.extend(Service::ALL.map(|s| (s.id().to_string(), s.label().into())));
    let mut choice =
        Param::new(FIELD, tl!("Online service"), ParamKind::choice(services, None)).option_description(OFF, tl!("Pages never leave this computer"));
    for service in Service::ALL {
        choice = choice.option_description(service.id(), sending_notice(service));
    }
    vec![
        Param::section(tl!("Online service")),
        choice,
        Param::custom("online_key", tl!("API key"), |ui, fields, _| {
            let Some(service) = chosen(fields.text(FIELD)) else {
                return Text::new(Label::from(tl!("Not needed while pages are read on this computer"))).show(ui);
            };
            key_row(ui, service)
        })
        .and_enabled_when_in(FIELD, Service::ALL.map(|s| s.id().to_string())),
    ]
}

/// The masked key field for `service`, its Use and Forget buttons and where the key comes from.
fn key_row(ui: &mut egui::Ui, service: Service) -> egui::Response {
    // The typed text lives in the row's own memory, never in the dialog's fields, and is cleared
    // as soon as it is used.
    let id = egui::Id::unique(("ocr-online-key", service.id()));
    let mut typed = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_default();
    let mut error = ui.data_mut(|d| d.get_temp::<Option<String>>(id.with("error"))).flatten();
    let response = ui
        .vertical(|ui| {
            PasswordFields::new(Label::from(tl!("API key")), Bind::bound(&mut typed)).error(error.clone().map(Label::from)).show(ui);
            ui.horizontal(|ui| {
                if clicked(&Button::new(Label::from(tl!("Use this key"))).show(ui)) {
                    match online::set_session_key(service, Some(&typed)) {
                        Ok(()) => {
                            typed.clear();
                            error = None;
                        }
                        Err(why) => error = Some(tl!(why.as_str()).to_string()),
                    }
                }
                if online::key_source(service) == Some(KeySource::Session) && clicked(&Button::new(Label::from(tl!("Forget key"))).show(ui)) {
                    let _ = online::set_session_key(service, None);
                }
            });
            let status = match online::key_source(service) {
                Some(KeySource::Session) => tl!("A key is set for this session. It is not saved.").to_string(),
                Some(KeySource::Environment) => crate::i18n::fmt(tl!("Using the key in {variable}."), &[("variable", service.key_variable())]),
                None => tl!("No key is set. A key you enter is kept until PdfCraft closes and is not saved.").to_string(),
            };
            let _ = Text::new(Label::from(status)).show(ui);
        })
        .response;
    ui.data_mut(|d| {
        d.insert_temp(id, typed);
        d.insert_temp(id.with("error"), error);
    });
    response
}
