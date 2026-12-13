//! The dev-mode cabinet: what a `--documents` daemon with no `--callback-url` publishes to.
//!
//! It keeps the cabinet's version and etag in memory, seeded from the room's `CABINET` marker (or
//! from the seed's etag when the room is new), and applies the same contract as the real cabinet:
//! a commit whose `expected` is not the copy the cabinet holds is a `Stale` refusal (`409`), an
//! accepted one advances the cabinet's number by one and answers the new etag. The room writes
//! both into its marker after the accept, so a restart reads the same state back.
//!
//! A deployment with a `--callback-url` never builds this; the HTTP cabinet publishes instead.

use pdfcraft_collab_adapter::commit::{Cabinet, CabinetError, CommitRequest, Committed};

pub struct LocalCabinet {
    /// The cabinet's copy: its own number and the opaque etag the room expects next.
    state: Option<(u64, String)>,
}

impl LocalCabinet {
    /// `stored` is what the room's `CABINET` marker recorded (a restart), `seed` is the etag of
    /// the file the room started from. The marker wins: it is the copy the cabinet last accepted.
    /// A seed with no cabinet version names no copy the first commit replaces — the adapter's own
    /// `Control::open` makes the same distinction — so such a seed leaves the cabinet empty, and
    /// the first commit carries no `expectedVersion`.
    pub fn new(stored: Option<(u64, String)>, seed: Option<String>, seed_version: Option<u64>) -> Self {
        let state = stored.or_else(|| seed.and_then(|etag| seed_version.map(|version| (version, etag))));
        Self { state }
    }

    #[cfg(test)]
    pub fn version(&self) -> Option<u64> {
        self.state.as_ref().map(|(version, _)| *version)
    }
}

impl Cabinet for LocalCabinet {
    fn commit(&mut self, request: &CommitRequest) -> Result<Committed, CabinetError> {
        match (&request.expected, &self.state) {
            (Some(expected), Some((_, etag))) if expected == etag => {}
            (Some(expected), actual) => {
                return Err(CabinetError::Stale {
                    expected: Some(expected.clone()),
                    actual: actual.as_ref().map_or_else(String::new, |(_, etag)| etag.clone()),
                });
            }
            (None, Some((_, etag))) => return Err(CabinetError::Stale { expected: None, actual: etag.clone() }),
            (None, None) => {}
        }
        let version = self.state.as_ref().map_or(1, |(held, _)| held.saturating_add(1));
        let etag = format!("sha256:{}", request.sha256);
        self.state = Some((version, etag.clone()));
        Ok(Committed { version, etag })
    }
}

#[cfg(test)]
mod tests {
    use super::LocalCabinet;
    use pdfcraft_collab_adapter::commit::{Cabinet, CabinetError, CommitRequest};

    fn request(version: u64, expected: Option<&str>, body: &[u8]) -> CommitRequest {
        CommitRequest::new("file-1", version, expected.map(str::to_owned), body.to_vec())
    }

    #[test]
    fn the_first_commit_advances_to_one_and_the_second_expects_its_etag() {
        let mut cabinet = LocalCabinet::new(None, None, None);
        let first = cabinet.commit(&request(1, None, b"%PDF-1.7 one")).expect("the first commit is accepted");
        assert_eq!(first.version, 1);
        let second = cabinet.commit(&request(2, Some(&first.etag), b"%PDF-1.7 two")).expect("the second commit matches the etag");
        assert_eq!(second.version, 2);
    }

    #[test]
    fn a_stale_etag_is_refused() {
        let mut cabinet = LocalCabinet::new(Some((7, "sha256:seven".to_owned())), None, None);
        let refused = cabinet.commit(&request(1, Some("sha256:other"), b"%PDF-1.7")).map(|_| ()).expect_err("the copy moved on");
        assert!(matches!(refused, CabinetError::Stale { .. }));
        assert_eq!(cabinet.version(), Some(7), "a refusal does not advance the cabinet");
    }

    #[test]
    fn a_seeded_room_expects_the_seed_s_etag() {
        let mut cabinet = LocalCabinet::new(None, Some("sha256:seed".to_owned()), Some(3));
        let committed = cabinet.commit(&request(1, Some("sha256:seed"), b"%PDF-1.7")).expect("the seed matches");
        assert_eq!(committed.version, 4, "the cabinet's own number continues from its seed");
    }
}
