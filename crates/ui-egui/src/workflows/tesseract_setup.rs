//! Scan & OCR ▸ Set up external OCR engine: user-confirmed macOS setup through Homebrew.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use craft::ui::dialog::{DialogResult, dialog_id};
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog};

use crate::PdfCraftApp;
use crate::notices::{self, ProgressKey, ProgressNotice};

const DIALOG_KEY: &str = "ocr.install_tesseract";

#[derive(Default)]
pub(crate) struct TesseractSetup {
    result: Option<Receiver<Result<pdfcraft_engine::ocr::TesseractInstallResult, String>>>,
}

fn dialog<'a>() -> ParamDialog<'a> {
    let rows = vec![
        Param::read_only_text(
            "install_notice",
            String::new(),
            tl!("If the Tesseract executable is missing, this downloads and installs it with Homebrew. Language data is checked separately and is not installed by this action."),
        )
        .full_width(),
    ];
    ParamDialog::new(DIALOG_KEY, tl!("Set up external OCR engine"), rows).ok_label(tl!("Install").into())
}

impl PdfCraftApp {
    pub(crate) fn open_tesseract_setup(&mut self, ctx: &egui::Context) {
        if self.tesseract_setup.result.is_some() {
            self.notify_tr("Tesseract is already being installed");
            return;
        }
        self.dialogs.open(HostedParamDialog::new(ctx, DIALOG_KEY, DialogFields::new(), |_| dialog()));
    }

    pub(crate) fn poll_tesseract_setup(&mut self) {
        let dialog_id = dialog_id(DIALOG_KEY);
        if let Some(DialogResult::Ok(_)) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id) {
            self.start_tesseract_setup();
        }
        let Some(receiver) = self.tesseract_setup.result.as_ref() else { return };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The Tesseract installer stopped unexpectedly".to_string()),
        };
        self.tesseract_setup.result = None;
        notices::end_progress(self, ProgressKey::TesseractInstall);
        match result {
            Ok(result) if !result.executable_runnable => self.notify_fmt(
                "Tesseract was found at {path}, but the program could not run. Check the Homebrew installation or PDFCRAFT_TESSERACT setting.",
                &[("path", &result.path)],
            ),
            Ok(result) if !result.language_data_available => self.notify_fmt(
                "Tesseract is installed at {path}, but no language data was found. Install a .traineddata file before running OCR.",
                &[("path", &result.path)],
            ),
            Ok(result) if result.installed => self.notify_fmt(
                "Tesseract was installed at {path}. PdfCraft may take up to 30 seconds to refresh OCR availability.",
                &[("path", &result.path)],
            ),
            Ok(result) => self.notify_fmt("Tesseract is already installed at {path}.", &[("path", &result.path)]),
            Err(message) => self.notify(message),
        }
    }

    fn start_tesseract_setup(&mut self) {
        if self.tesseract_setup.result.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let wake = self.wake.clone();
        let worker = std::thread::Builder::new().name("pdfcraft-tesseract-install".into()).spawn(move || {
            let _ = sender.send(pdfcraft_engine::ocr::install_tesseract());
            wake.wake();
        });
        if let Err(error) = worker {
            self.notify(format!("Could not start the Tesseract installer: {error}"));
            return;
        }
        self.tesseract_setup.result = Some(receiver);
        notices::set_progress(
            self,
            ProgressKey::TesseractInstall,
            ProgressNotice { label: tl!("Installing external OCR engine…").into(), fraction: 0.0, cancellable: false },
        );
    }
}
