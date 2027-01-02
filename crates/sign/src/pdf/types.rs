use super::Certificate;

/// Certificates the user trusts for signing (Acrobat: Trusted Certificates), each with what it
/// is trusted for. Only the user's own lists (`certs`, `signers`, `tsas`) are trusted by default;
/// a trust list has to be loaded.
#[derive(Clone, Debug, Default)]
pub struct TrustStore {
    /// Trust anchors: certificates the user chose to trust as roots (imported, or trusted as a
    /// root in the Certificate Viewer). A chain that reaches one is trusted, so one that may issue
    /// vouches for every certificate it issues, and one issued for time stamping is a trusted
    /// timestamp authority.
    pub certs: Vec<Certificate>,
    /// Signer-only trust: each trusts the signatures made with exactly that certificate, and
    /// nothing else. It never vouches for a certificate it issued, whatever its own extensions
    /// say, is never a timestamp authority and never joins [`anchors`](Self::anchors) (#6758).
    /// "Add to trusted certificates" on a signature stores the signer here.
    pub signers: Vec<Certificate>,
    /// Timestamp authorities trusted for time alone: each makes the RFC 3161 timestamps signed
    /// with exactly that certificate trusted time, when it is issued for time stamping and was
    /// valid when it stamped. It is never a signer's identity and never vouches for another
    /// certificate (#6786).
    pub tsas: Vec<Certificate>,
    /// Lists of CA certificates the user loaded (e.g. the EU Trusted Lists' qualified CAs). They
    /// vouch for signers, never for a time-stamp authority: trusted time comes from `certs` and
    /// `tsas` alone.
    pub lists: Vec<crate::trust::TrustList>,
}

/// Why a certificate in a chain is trusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustSource {
    /// The user's own list of trusted certificates.
    User,
    /// The named list the user loaded.
    List(String),
}

impl TrustStore {
    /// Load `list`, replacing a list of the same name. A list is known by its own name, so
    /// [`remove_list`](Self::remove_list) takes back exactly what was loaded.
    pub fn add_list(&mut self, list: crate::trust::TrustList) {
        self.remove_list(&list.name);
        self.lists.push(list);
    }

    /// Remove the list called `name`, if one is loaded.
    pub fn remove_list(&mut self, name: &str) {
        self.lists.retain(|l| l.name != name);
    }

    /// Every certificate that can anchor a signer's chain: the user's roots, then the loaded
    /// lists'. Signer-only and timestamp-only entries are not anchors.
    pub(super) fn anchors(&self) -> impl Iterator<Item = &Certificate> + Clone {
        self.certs.iter().chain(self.lists.iter().flat_map(|l| l.certs.iter()))
    }

    /// What makes `c` trusted to vouch for a signer, if anything. The user's own list wins.
    pub fn source_of(&self, c: &Certificate) -> Option<TrustSource> {
        if self.trusts(c) {
            Some(TrustSource::User)
        } else {
            self.lists.iter().find(|l| l.certs.iter().any(|t| t.raw == c.raw)).map(|l| TrustSource::List(l.name.clone()))
        }
    }

    /// Whether `c` is one of the user's trust anchors: trusted as a root. Only that, or a
    /// timestamp-only entry, vouches for a time-stamp authority.
    pub(super) fn trusts(&self, c: &Certificate) -> bool {
        self.certs.iter().any(|t| t.raw == c.raw)
    }

    /// Whether `c` is trusted as a timestamp authority in its own right, not through a root.
    pub(super) fn trusts_tsa(&self, c: &Certificate) -> bool {
        self.tsas.iter().any(|t| t.raw == c.raw)
    }

    /// Whether signatures made with exactly `c` are trusted: it is a trusted signer or an anchor.
    pub(super) fn trusts_signer(&self, c: &Certificate) -> bool {
        self.signers.iter().any(|t| t.raw == c.raw) || self.trusts(c)
    }

    /// Drop the signer and timestamp-authority entries of certificates also trusted as roots. A
    /// root already trusts the signatures made with it, and the timestamps it signs when it is
    /// issued for time stamping, so those entries add nothing. Signer and timestamp-authority
    /// entries are independent of each other and both stay. Whichever order the scopes were
    /// added in, the lists come out the same.
    pub fn collapse_into_roots(&mut self) {
        let roots: std::collections::HashSet<&[u8]> = self.certs.iter().map(|c| c.raw.as_slice()).collect();
        self.signers.retain(|c| !roots.contains(c.raw.as_slice()));
        self.tsas.retain(|c| !roots.contains(c.raw.as_slice()));
    }
}

/// Acrobat's three verdicts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    /// Intact, signed by a trusted identity, and any later changes are permitted.
    Valid,
    /// Intact, but the signer's identity can't be established (not trusted), or validity
    /// couldn't be determined.
    Unknown,
    /// The signed bytes changed, the signature doesn't verify, or later changes aren't permitted.
    Invalid,
}

/// What a change made after signing is called: the words [`Modification`] lists it by, and the
/// vocabulary a signature's details speak of changes in.
///
/// They are words of ours, not the document's, so an interface reading in another language
/// translates each of them; [`ALL`](kind::ALL) is the whole vocabulary.
pub mod kind {
    pub const PAGE_CONTENT: &str = "page content";
    pub const FORM_FILL: &str = "form fill";
    pub const COMMENTS: &str = "comments";
    pub const SIGNATURE: &str = "signature";
    pub const SECURITY_STORE: &str = "document security store";
    pub const METADATA: &str = "metadata";
    pub const LINKS: &str = "links";
    pub const STRUCTURE: &str = "document structure";
    pub const PAGES: &str = "pages added or removed";
    pub const OTHER: &str = "other changes";
    /// A change to a field the signature locks (its field's `/Lock`, or a FieldMDP reference in its
    /// value), whatever else the change would count as.
    pub const LOCKED_FIELD: &str = "locked field";
    /// Not a change but the reason there is nothing to compare: the signed revision itself could not
    /// be read, or does not hold the signature, so what came after it cannot be allowed.
    pub const UNREADABLE: &str = "the signed version could not be read";

    /// Every word above, for an interface to translate.
    pub const ALL: &[&str] =
        &[PAGE_CONTENT, FORM_FILL, COMMENTS, SIGNATURE, SECURITY_STORE, METADATA, LINKS, STRUCTURE, PAGES, OTHER, LOCKED_FIELD, UNREADABLE];
}

/// Changes made after signing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Modification {
    /// The signature covers the whole file.
    None,
    /// Later revisions only make changes the signature permits, listed in the words of [`kind`].
    Allowed(Vec<&'static str>),
    /// Later revisions make changes it doesn't permit, listed in the words of [`kind`].
    Disallowed(Vec<&'static str>),
}

/// One of the sentences that explain a signature's verdict.
///
/// [`message`](Detail::message) is the sentence in English, ready to read. An interface that reads in
/// another language says it with [`Detail::said`] instead, out of [`pattern`](Detail::pattern) —
/// wording of ours, listed in [`WORDINGS`] — and [`fill`](Detail::fill), whatever goes in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    /// The sentence in English.
    pub message: String,
    /// The sentence as it is worded here, with `{}` where the fill goes.
    pub pattern: &'static str,
    pub fill: Fill,
}

/// What goes where a [`Detail`]'s pattern has `{}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fill {
    /// Nothing: the pattern is the whole sentence.
    Nothing,
    /// The changes made after signing, as [`Modification`] lists them: words of ours, each one in
    /// [`kind::ALL`], said one after another.
    Changes(Vec<&'static str>),
    /// What a reader could not make of the signature, in its own words. It goes in as it stands: it
    /// names the structure that is wrong, which is a developer's business and reads the same
    /// everywhere.
    Reason(String),
    /// A value out of the signature itself — a time, the evidence a revocation came from — written
    /// as it stands, the way a certificate's name or date is.
    Value(String),
    /// Two names, for the wording with two holes: that one certificate was not used to vouch for
    /// another, or which trust list vouched through which certificate. They go in the order the
    /// wording puts its two holes in, which a language may reverse.
    Names(String, String),
}

impl Detail {
    /// The sentence said in the language `words` translates into.
    ///
    /// The wording is translated, and what fills it goes in afterwards — the changes translated too —
    /// so nothing put in can be mistaken for a hole of its own. With [`in_english`] this is
    /// [`message`](Detail::message).
    pub fn said(&self, words: Words) -> String {
        let said = words(self.pattern);
        match &self.fill {
            Fill::Nothing => said,
            Fill::Changes(c) => said.replacen("{}", &c.iter().map(|k| words(k)).collect::<Vec<_>>().join(", "), 1),
            Fill::Reason(r) | Fill::Value(r) => said.replacen("{}", r, 1),
            // Both holes are cut out of the wording first, so neither name can be taken for the other's.
            Fill::Names(a, b) => {
                let mut parts = said.splitn(3, "{}");
                match (parts.next(), parts.next(), parts.next()) {
                    (Some(p0), Some(p1), Some(p2)) => format!("{p0}{a}{p1}{b}{p2}"),
                    // A wording with one hole, or none: say it as it is rather than guess.
                    _ => said,
                }
            }
        }
    }

    /// The whole sentence, with no hole in it.
    pub(crate) fn plain(pattern: &'static str) -> Detail {
        Detail::of(pattern, Fill::Nothing)
    }

    /// The sentence and what fills its hole. The English is said once, here, so it and
    /// [`Detail::said`] cannot drift apart.
    pub(crate) fn of(pattern: &'static str, fill: Fill) -> Detail {
        let mut d = Detail { message: String::new(), pattern, fill };
        d.message = d.said(&in_english);
        d
    }
}

/// How an interface says one of this crate's wordings in its own language: it is handed the English
/// and gives back what it reads. [`in_english`] is the one that keeps the English.
pub type Words<'a> = &'a dyn Fn(&str) -> String;

/// [`Words`] that leaves the English as it is.
pub fn in_english(wording: &str) -> String {
    wording.to_owned()
}

/// Every sentence this crate says about a signature: what [`SignatureInfo::details`] can hold, and
/// the summaries [`SignatureInfo::summary`] chooses between.
///
/// An interface reading in another language translates these and the words in [`kind::ALL`], which
/// go into the two sentences that list changes. The rest of what it shows comes from elsewhere and
/// goes through as it stands: the certificate's names and dates, and a reader's own detail in
/// [`Fill::Reason`]. A test in this crate keeps the list in step with the code.
pub const WORDINGS: &[&str] = &[
    // What the signature's own structure says, before anything is verified.
    "The signature has no valid byte range.",
    "The signature's byte range does not match the file.",
    "The signature's byte range does not exclude exactly its contents.",
    "The signature contents are not hexadecimal.",
    "The signature could not be read ({}).",
    "PdfCraft can't check this signature yet: {}.",
    "The signature uses the legacy adbe.x509.rsa_sha1 format.",
    "The signature's /SubFilter says it is detached, but it carries signed content of its own, which a detached signature must not.",
    "The signature signs the document's SHA-1 digest (the legacy adbe.pkcs7.sha1 format), so only SHA-1 binds it to the document.",
    // What was read leniently on the way, each sentence worded where the reading happens.
    "The signature is BER-encoded (indefinite lengths) rather than DER; it was read leniently.",
    "The signed content is a constructed (segmented) OCTET STRING, as BER allows; it was read anyway.",
    "The RSA signature value does not have the length of the key's modulus (leading zero bytes dropped or added); it was read anyway.",
    "The RSA signature's DigestInfo has no NULL parameter (older signers write it so); it was read anyway.",
    "The ECDSA signature is not in canonical DER (trailing bytes, padding or a missing sign byte); it was read anyway.",
    "The ECDSA signature is the raw r and s values instead of a DER sequence; it was read anyway.",
    "The signature algorithm and the SignerInfo's digest algorithm name different hashes; the signature was made with the SignerInfo's.",
    "The signature's signed attributes have no content type, which CMS requires; it was read anyway.",
    // What a signature that validates with an old hash or a small key still does not prove.
    "This signature uses SHA-1, a weak hash algorithm: collisions in it have been demonstrated. It still validates because many documents signed years ago use it, but it should not be relied on.",
    "This signature uses RIPEMD-160, a legacy 160-bit hash algorithm that is no longer recommended for signatures. It still validates, but it should not be relied on.",
    "This signature uses an RSA key shorter than 2048 bits, which is no longer considered strong enough for signatures. It still validates, but it should not be relied on.",
    // Whether the signed bytes and the signature still agree.
    "The signature's signed attributes have no message digest, so the signature does not cover the document.",
    "The signature's signed attributes name a content type other than data, so it is not a signature of the document.",
    "The document has been altered or corrupted since the signature was applied.",
    "The signer's certificate is not in the signature.",
    "The signature value does not match the signer's certificate: the signature is corrupt.",
    "The signature could not be checked ({}).",
    "The signature could not be verified ({}).",
    // Whether the signature certifies the document.
    "This signature carries certification permissions, but the document does not name it as its certification, so it is checked as an approval signature.",
    // What came after the signature.
    "This document has not been modified since this signature was applied.",
    "The document has been modified since this signature was applied, but the changes are permitted ({}).",
    "The document has been altered since this signature was applied in ways it does not permit ({}).",
    // Who signed, and when.
    "The signer's certificate was not valid at the time of signing.",
    "The signing time could not be read, so the signer's certificate could not be checked against it.",
    "The signer's certificate does not allow digital signatures (its key usage has neither digital signature nor non-repudiation).",
    "The signer's certificate is not issued for signing documents (its extended key usage has no document-signing purpose).",
    "The signer's certificate has critical extensions PdfCraft does not recognize ({}).",
    // Why a certificate that matched the issuer was not used to build the chain.
    "The certificate of {} is not a CA certificate that may issue certificates, so it is not used to vouch for {}.",
    "The certificate of {} has critical extensions PdfCraft does not recognize, so it is not used to vouch for {}.",
    "The certificate of {} does not allow this many CA certificates below it (path length), so it is not used to vouch for {}.",
    "The certificate of {} was not valid at the time of signing, so it is not used to vouch for {}.",
    "The signer's identity is unknown because it has not been included in your list of trusted certificates and none of its parent certificates are trusted certificates.",
    "The signer's identity is valid.",
    "Its certificate chains to {} in the trust list “{}”.",
    "The signature includes an embedded timestamp.",
    "Signing time is from the clock on the signer's computer.",
    // What the signature's own timestamp token proves, if it carries one.
    "The signature's timestamp token does not cover the signature value.",
    "The signature's timestamp token could not be verified ({}).",
    "The embedded timestamp token is valid and its authority is trusted; trusted time is {}.",
    "The signature carries an unverified timestamp ({}): the timestamp authority is not trusted for timestamps, so the signing time claimed by the signer is used instead.",
    // What the document's own revocation evidence says about the signer.
    "The signer's certificate has been revoked ({}).",
    "The document's embedded revocation information shows that the signer's certificate has not been revoked.",
    // A standalone document timestamp, which is checked on its own.
    "The timestamp has no valid byte range.",
    "The timestamp's byte range does not match the file.",
    "The timestamp's byte range does not exclude exactly its contents.",
    "The timestamp contents are not hexadecimal.",
    "The timestamp token could not be read ({}).",
    "The document has been altered or corrupted since the timestamp was applied.",
    "The timestamp authority's certificate was not valid at the time of timestamping.",
    "The timestamp authority's certificate is not issued for time stamping.",
    "This document has not been modified since this timestamp was applied.",
    "The document has been modified since this timestamp was applied, but the changes are permitted ({}).",
    "The document has been altered since this timestamp was applied in ways it does not permit ({}).",
    "The timestamp token is valid and its authority is trusted.",
    "The timestamp token is valid, but the timestamp authority is not trusted for timestamps.",
    // What the list itself could not read.
    "This form has too many fields, or a field name too long, for PdfCraft to read them all. Any signature among the rest is not listed, so the document is treated as signed.",
    // The one line that stands for all of it.
    "Unsigned signature field",
    "Signature is valid",
    "Signature validity is unknown",
    "Signature is invalid",
];
