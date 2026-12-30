//! Viewer parser policy and error mapping; independent from a generic importer's defaults.

use std::sync::Arc;

use craft_pdf::syntax::{DecryptionError, LoadPdfError, Pdf};

use crate::OpenError;

fn open_options() -> craft_pdf::OpenOptions {
    // The existing viewer accepts an already-loaded input without a fixed byte cap.
    // File/link entry points keep their own policies; stream decoding remains bounded.
    craft_pdf::OpenOptions { max_input_bytes: usize::MAX, ..Default::default() }
}

pub(crate) fn open(bytes: Arc<Vec<u8>>, password: Option<&str>) -> Result<Pdf, OpenError> {
    craft_pdf::open_with_options(bytes, password, &open_options()).map_err(|error| open_error(error, password.is_some()))
}

/// What to tell the person about a file the parser refused. `password_given` tells a wrong
/// password from a missing one.
fn open_error(error: craft_pdf::OpenError, password_given: bool) -> OpenError {
    match error {
        craft_pdf::OpenError::Load(LoadPdfError::Decryption(DecryptionError::PasswordProtected)) => {
            if password_given {
                OpenError::WrongPassword
            } else {
                OpenError::NeedsPassword
            }
        }
        craft_pdf::OpenError::Load(LoadPdfError::Decryption(other)) => {
            OpenError::Unsupported(format!("encryption not supported: {}", decryption_problem(other)))
        }
        craft_pdf::OpenError::Load(LoadPdfError::Invalid) => OpenError::Invalid("no readable page tree or cross-reference data was found".into()),
        craft_pdf::OpenError::BackendPanic => OpenError::Invalid("the parser crashed".into()),
        other => OpenError::Invalid(other.to_string()),
    }
}

/// Why the parser could not set decryption up, in words: the name of its error variant is not a
/// message for the person opening the file.
fn decryption_problem(error: DecryptionError) -> &'static str {
    match error {
        DecryptionError::MissingIDEntry => "the file has no /ID entry, which its encryption needs",
        DecryptionError::InvalidEncryption => "the encryption dictionary is damaged or incomplete",
        // Not "algorithm": the parser also answers this for a security handler other than the
        // standard one (a certificate-protected file, say) and for an encryption version it does
        // not know, whatever cipher the file names.
        DecryptionError::UnsupportedAlgorithm => "the file uses an encryption method PdfCraft does not read",
        // `open` reports this one as a missing or wrong password before it gets here.
        DecryptionError::PasswordProtected => "the file needs a password",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_policy_does_not_inherit_the_small_importer_input_limit() {
        let size = (1usize << 30) + 1;
        assert!(craft_pdf::check_input_size(size).is_err());
        assert!(craft_pdf::check_input_size_with(size, &open_options()).is_ok());
    }

    /// One page, with `encrypt` as its `/Encrypt` dictionary and `trailer_extra` in the trailer.
    fn with_encryption_dictionary(encrypt: &str, trailer_extra: &str) -> Arc<Vec<u8>> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>",
            encrypt,
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {} /Root 1 0 R /Encrypt 4 0 R {trailer_extra} >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes(),
        );
        Arc::new(out)
    }

    /// What `open` says about a file it refuses.
    fn refusal(bytes: Arc<Vec<u8>>, password: Option<&str>) -> String {
        match open(bytes, password) {
            Ok(_) => panic!("the file should be refused"),
            Err(error) => error.to_string(),
        }
    }

    const DAMAGED: &str = "encryption not supported: the encryption dictionary is damaged or incomplete";
    const UNREAD_METHOD: &str = "encryption not supported: the file uses an encryption method PdfCraft does not read";

    /// The message used to end in the parser's variant name (`InvalidEncryption`). Strings too
    /// short to be a security handler's, a standard handler with no `/O`, and a dictionary with
    /// no `/Filter` at all.
    #[test]
    fn a_damaged_encryption_dictionary_is_reported_in_words() {
        for encrypt in [
            "<< /Filter /Standard /V 5 /R 6 /Length 256 /P -1 /O (a) /U (b) /OE () /UE () /Perms () >>",
            "<< /Filter /Standard /V 2 /R 3 /Length 128 /P -1 /U (b) >>",
            "<< /V 2 /R 3 /Length 128 /P -1 >>",
        ] {
            for password in [None, Some("secret")] {
                assert_eq!(refusal(with_encryption_dictionary(encrypt, "/ID [(a) (b)]"), password), DAMAGED, "{encrypt} with {password:?}");
            }
        }
    }

    /// A security handler other than the standard one (here a certificate one that names a
    /// cipher PdfCraft does read under the standard handler) and an encryption version the parser
    /// does not know both stop at the same parser error, so the sentence says "method".
    #[test]
    fn another_security_handler_or_version_is_reported_as_an_unread_method() {
        for encrypt in [
            "<< /Filter /Adobe.PubSec /SubFilter /adbe.pkcs7.s5 /V 4 /R 4 /Length 128 /CF << /DefaultCryptFilter << /CFM /AESV2 /Length 16 >> >> >>",
            "<< /Filter /Standard /V 3 /R 3 /Length 128 /P -1 /O (a) /U (b) >>",
        ] {
            for password in [None, Some("secret")] {
                assert_eq!(refusal(with_encryption_dictionary(encrypt, "/ID [(a) (b)]"), password), UNREAD_METHOD, "{encrypt} with {password:?}");
            }
        }
    }

    /// The parser reads a missing `/ID` as an empty one, so a file without it gets as far as the
    /// password and is not reported as unsupported.
    #[test]
    fn a_protected_file_with_no_id_entry_still_asks_for_the_password() {
        let encrypt = format!("<< /Filter /Standard /V 2 /R 3 /Length 128 /P -1 /O <{0}> /U <{0}> >>", "00".repeat(32));
        assert!(matches!(open(with_encryption_dictionary(&encrypt, ""), None), Err(OpenError::NeedsPassword)));
        assert!(matches!(open(with_encryption_dictionary(&encrypt, ""), Some("secret")), Err(OpenError::WrongPassword)));
    }

    /// Every way the parser can fail to set decryption up reaches the person as a sentence, never
    /// as the name of the parser's variant; a password problem stays a password problem.
    #[test]
    fn every_decryption_error_is_reported_in_words() {
        let reported =
            |error: DecryptionError, password_given| open_error(craft_pdf::OpenError::Load(LoadPdfError::Decryption(error)), password_given);
        for (error, sentence) in [
            (DecryptionError::MissingIDEntry, "encryption not supported: the file has no /ID entry, which its encryption needs"),
            (DecryptionError::InvalidEncryption, DAMAGED),
            (DecryptionError::UnsupportedAlgorithm, UNREAD_METHOD),
        ] {
            for password_given in [false, true] {
                let message = match reported(error, password_given) {
                    OpenError::Unsupported(message) => message,
                    other => panic!("{error:?} is reported as {other:?}"),
                };
                assert_eq!(message, sentence);
                assert!(!message.contains(&format!("{error:?}")), "{message}");
            }
        }
        assert!(matches!(reported(DecryptionError::PasswordProtected, false), OpenError::NeedsPassword));
        assert!(matches!(reported(DecryptionError::PasswordProtected, true), OpenError::WrongPassword));
    }
}
