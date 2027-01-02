//! The chat tabs, saved in `claude_chats.json` in the settings folder.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::context::Chip;
use super::draft::Picture;
use super::model::{Effort, Model};

/// [`Turn::error`] of an answer the user stopped. Saved in the file, so it is the same in every language.
pub const STOPPED: &str = "Stopped";
/// [`Turn::error`] of an answer that was still coming when the app quit.
pub const INTERRUPTED: &str = "Interrupted";

/// A place in a conversation that `claude` keeps, which another can start from: after one of its messages, or at its end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub session: String,
    pub message: Option<String>,
}

/// One question with the chips it carried, and what came back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub chips: Vec<Chip>,
    pub question: String,
    pub answer: String,
    pub error: Option<String>,
    /// Set while the answer is still coming: a save made then must not look finished after a restart.
    #[serde(default)]
    pub live: bool,
    /// The pictures in the question.
    #[serde(default)]
    pub images: Vec<Picture>,
    /// Where the conversation was right after the answer, once there is one.
    #[serde(default)]
    pub point: Option<Point>,
}

impl Turn {
    /// The answer was stopped or interrupted: the user's doing or the app's quitting, not a failure.
    pub fn cut_off(&self) -> bool {
        matches!(self.error.as_deref(), Some(STOPPED | INTERRUPTED))
    }
}

/// What a side chat was opened from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Side {
    /// The title of the chat.
    pub title: String,
    pub from: Option<Point>,
    /// What was said there, for when `claude` no longer has it.
    pub recap: String,
}

/// One chat: its `claude` session, its turns and the chips waiting for the next question.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatTab {
    pub title: String,
    pub session: Option<String>,
    pub turns: Vec<Turn>,
    pub pending: Vec<Chip>,
    /// Where the next question continues from, as a copy, instead of in `session`.
    #[serde(default)]
    pub from: Option<Point>,
    #[serde(default)]
    pub side: Option<Side>,
}

impl ChatTab {
    /// Where the conversation was before question `turn`. `None` at its start, and when it isn't known: that answer was
    /// stopped, or is from a build that didn't note it.
    pub fn before(&self, turn: usize) -> Option<Point> {
        match turn.checked_sub(1) {
            Some(last) => self.turns.get(last)?.point.clone(),
            None => self.side.as_ref()?.from.clone(),
        }
    }

    /// Where the conversation is now.
    pub fn end(&self) -> Option<Point> {
        self.before(self.turns.len()).or_else(|| self.from.clone()).or_else(|| self.session.clone().map(|session| Point { session, message: None }))
    }

    /// Nothing was asked here and nothing but the automatic whole-document chip is waiting: not worth keeping.
    pub fn is_empty(&self) -> bool {
        self.turns.is_empty() && self.pending.iter().all(|c| matches!(c, Chip::ThisDoc { .. }))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chats {
    pub tabs: Vec<ChatTab>,
    pub active: usize,
    /// The model and effort every chat asks with, by id, so that a name this build doesn't know leaves the file readable.
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
}

pub const CHATS_FILE: &str = "claude_chats.json";

/// The saved chats. A missing or broken file gives one empty tab; a turn that never got an answer was cut off by a quit.
pub fn load(dir: &Path) -> Chats {
    let mut chats: Chats = std::fs::read(dir.join(CHATS_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if chats.tabs.is_empty() {
        chats.new_tab();
    }
    chats.active = chats.active.min(chats.tabs.len() - 1);
    for turn in chats.tabs.iter_mut().flat_map(|t| t.turns.iter_mut()) {
        if (turn.live || turn.answer.is_empty()) && turn.error.is_none() {
            turn.error = Some(INTERRUPTED.to_owned());
        }
        turn.live = false;
    }
    // A document whose text was still being read when the app quit has nothing to read now; it is offered again.
    for tab in &mut chats.tabs {
        tab.pending.retain(Chip::ready);
    }
    chats
}

/// Saves the chats in one step: a temp file, then a rename, as `agents::write_settings` does.
pub fn save(dir: &Path, chats: &Chats) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let text = serde_json::to_vec_pretty(chats).map_err(std::io::Error::other)?;
    let partial = dir.join(format!("{CHATS_FILE}.{}.tmp", std::process::id()));
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, dir.join(CHATS_FILE)).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}

impl Chats {
    pub fn model(&self) -> Model {
        Model::from_id(&self.model)
    }

    pub fn set_model(&mut self, model: Model) {
        self.model = model.id().to_owned();
    }

    pub fn effort(&self) -> Effort {
        Effort::from_id(&self.effort)
    }

    pub fn set_effort(&mut self, effort: Effort) {
        self.effort = effort.id().to_owned();
    }

    /// Adds an empty tab, makes it the active one and returns its index.
    pub fn new_tab(&mut self) -> usize {
        self.tabs.push(ChatTab::default());
        self.active = self.tabs.len() - 1;
        self.active
    }

    /// Closes tab `i`; the last tab left open is a fresh empty one.
    pub fn close_tab(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.tabs.remove(i);
            if i < self.active {
                self.active -= 1;
            }
        }
        if self.tabs.is_empty() {
            self.tabs.push(ChatTab::default());
        }
        self.active = self.active.min(self.tabs.len() - 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::tmp;

    #[test]
    fn chats_round_trip_through_the_file() {
        let dir = tmp::dir();
        let mut chats = Chats::default();
        chats.new_tab();
        chats.tabs[0].session = Some("s".into());
        chats.tabs[0].turns.push(Turn { question: "q".into(), answer: "a".into(), ..Default::default() });
        save(dir.path(), &chats).unwrap();
        assert_eq!(load(dir.path()), chats);
    }

    /// Two chats as the build before the model choice saved them.
    const OLD_FILE: &str = r#"{"tabs":[
        {"title":"a","session":"s","turns":[{"chips":[],"question":"q","answer":"a","error":null}],"pending":[]},
        {"title":"b","session":null,"turns":[],"pending":[]}],"active":1"#;

    #[test]
    fn a_chat_file_without_a_model_loads_with_every_chat_and_the_defaults() {
        let dir = tmp::dir();
        std::fs::write(dir.path().join(CHATS_FILE), format!("{OLD_FILE}}}")).unwrap();
        let chats = load(dir.path());
        assert_eq!((chats.tabs.len(), chats.active), (2, 1));
        assert_eq!((chats.model(), chats.effort()), (Model::default(), Effort::default()));
    }

    #[test]
    fn a_chat_file_from_before_pictures_and_points_loads_with_its_turns() {
        let dir = tmp::dir();
        std::fs::write(dir.path().join(CHATS_FILE), format!("{OLD_FILE}}}")).unwrap();
        let chats = load(dir.path());
        assert_eq!((chats.tabs[0].turns[0].answer.as_str(), chats.tabs[0].turns[0].images.len()), ("a", 0));
        assert_eq!(chats.tabs[0].end(), Some(Point { session: "s".into(), message: None }), "the whole session is still there");
    }

    #[test]
    fn an_unknown_model_name_keeps_the_chats() {
        let dir = tmp::dir();
        std::fs::write(dir.path().join(CHATS_FILE), format!(r#"{OLD_FILE},"model":"claude-next","effort":"wild"}}"#)).unwrap();
        let chats = load(dir.path());
        assert_eq!(chats.tabs.len(), 2);
        assert_eq!((chats.model(), chats.effort()), (Model::default(), Effort::default()));
    }

    #[test]
    fn a_missing_or_broken_file_gives_one_empty_tab() {
        let dir = tmp::dir();
        assert_eq!(load(dir.path()).tabs.len(), 1);
        std::fs::write(dir.path().join(CHATS_FILE), "{oops").unwrap();
        assert_eq!(load(dir.path()).tabs.len(), 1);
    }

    #[test]
    fn a_turn_saved_while_running_loads_as_interrupted_and_keeps_its_session() {
        let dir = tmp::dir();
        let mut chats = Chats::default();
        chats.new_tab();
        chats.tabs[0].session = Some("s".into());
        chats.tabs[0].turns.push(Turn { question: "q".into(), answer: "a".into(), ..Default::default() });
        chats.tabs[0].turns.push(Turn { question: "q2".into(), ..Default::default() });
        save(dir.path(), &chats).unwrap();
        let loaded = load(dir.path());
        assert_eq!(loaded.tabs[0].turns[1].error.as_deref(), Some("Interrupted"));
        assert_eq!(loaded.tabs[0].turns[0].error, None);
        assert_eq!(loaded.tabs[0].session.as_deref(), Some("s"));
    }

    #[test]
    fn a_partial_answer_saved_while_streaming_loads_as_interrupted() {
        let dir = tmp::dir();
        let mut chats = Chats::default();
        chats.new_tab();
        chats.tabs[0].turns.push(Turn { question: "q".into(), answer: "half an ans".into(), live: true, ..Default::default() });
        save(dir.path(), &chats).unwrap();
        let turn = &load(dir.path()).tabs[0].turns[0];
        assert_eq!(turn.error.as_deref(), Some(INTERRUPTED));
        assert!(!turn.live && turn.cut_off());
    }

    #[test]
    fn a_this_doc_chip_still_caching_at_quit_is_not_loaded_stuck() {
        let dir = tmp::dir();
        let mut chats = Chats::default();
        chats.new_tab();
        chats.tabs[0].pending = vec![
            Chip::ThisDoc { doc_path: None, name: "x".into(), cache: None },
            Chip::ThisDoc { doc_path: None, name: "y".into(), cache: Some("/c".into()) },
        ];
        save(dir.path(), &chats).unwrap();
        let pending = &load(dir.path()).tabs[0].pending;
        assert_eq!(pending.len(), 1);
        assert!(pending.iter().all(Chip::ready));
    }

    #[test]
    fn closing_the_last_tab_leaves_an_empty_one() {
        let mut chats = Chats::default();
        chats.new_tab();
        chats.close_tab(0);
        assert_eq!(chats.tabs.len(), 1);
        assert!(chats.tabs[0].turns.is_empty());
    }
}
