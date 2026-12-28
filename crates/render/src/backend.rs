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
    craft_pdf::open_with_options(bytes, password, &open_options()).map_err(|error| match error {
        craft_pdf::OpenError::Load(LoadPdfError::Decryption(DecryptionError::PasswordProtected)) => {
            if password.is_some() {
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
    })
}

/// Why the parser could not set decryption up, in words: the name of its error variant is not a
/// message for the person opening the file.
fn decryption_problem(error: DecryptionError) -> &'static str {
    match error {
        DecryptionError::MissingIDEntry => "the file has no /ID entry, which its encryption needs",
        DecryptionError::InvalidEncryption => "the encryption dictionary is damaged or incomplete",
        DecryptionError::UnsupportedAlgorithm => "the file uses an encryption algorithm PdfCraft does not read",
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

    /// One page, and an `/Encrypt` dictionary whose strings are too short to be a security
    /// handler's: the parser refuses it as invalid encryption.
    fn with_a_damaged_encryption_dictionary() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>",
            "<< /Filter /Standard /V 5 /R 6 /Length 256 /P -1 /O (a) /U (b) /OE () /UE () /Perms () >>",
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
            format!("trailer\n<< /Size {} /Root 1 0 R /Encrypt 4 0 R /ID [(a) (b)] >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes(),
        );
        out
    }

    /// The message used to end in the parser's variant name (`InvalidEncryption`).
    #[test]
    fn a_damaged_encryption_dictionary_is_reported_in_words() {
        let Err(OpenError::Unsupported(message)) = open(Arc::new(with_a_damaged_encryption_dictionary()), None) else {
            panic!("the file should be refused as unsupported");
        };
        assert!(message.contains("encryption"), "{message}");
        assert!(!message.contains(&format!("{:?}", DecryptionError::InvalidEncryption)), "{message}");
    }
}
