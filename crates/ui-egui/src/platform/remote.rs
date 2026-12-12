//! Remote Desktop sessions (Azure Virtual Desktop included).
//!
//! Over Remote Desktop every animated frame is a whole window drawn, encoded and sent over the
//! network, so a wheel notch eased over a dozen frames scrolls far slower there than one that lands
//! at once. Preferences ▸ Animation effects set to *Use system setting* therefore means reduced
//! motion in such a session, whatever the system's own setting says; *On* still animates.

use craft::theme::MotionChoice;

/// Whether this process draws to a Remote Desktop session rather than the machine's own display
/// (`SM_REMOTESESSION`). It changes when a session is taken over from the console or handed back,
/// so it is asked each time; the question is a table lookup in user32, not a call to the system.
/// Only Windows is asked.
pub(crate) fn remote_session() -> bool {
    #[cfg(windows)]
    {
        winsafe::GetSystemMetrics(winsafe::co::SM::REMOTESESSION) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// The motion the window shows for Preferences ▸ Animation effects (`choice`): the choice itself,
/// except that *Use system setting* is reduced motion in a Remote Desktop session.
pub(crate) fn shown_motion(choice: MotionChoice) -> MotionChoice {
    motion_in(choice, remote_session())
}

fn motion_in(choice: MotionChoice, remote: bool) -> MotionChoice {
    if remote && choice == MotionChoice::System { MotionChoice::Reduced } else { choice }
}

#[cfg(test)]
mod tests {
    use super::{MotionChoice, motion_in};

    #[test]
    fn a_remote_session_reduces_motion_only_when_the_system_decides() {
        for choice in [MotionChoice::Full, MotionChoice::Reduced, MotionChoice::Off, MotionChoice::System] {
            assert_eq!(motion_in(choice, false), choice, "at the machine's own display nothing changes");
        }
        assert!(motion_in(MotionChoice::System, true).reduced(Some(false)), "over Remote Desktop, even when the system animates");
        assert!(!motion_in(MotionChoice::Full, true).reduced(None), "an explicit On still animates");
        assert!(motion_in(MotionChoice::Off, true).reduced(None));
    }
}
