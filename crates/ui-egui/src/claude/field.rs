//! The text of the input: the framework's text part with no box of its own, since the chips and the controls share one
//! box with it. (`TextField` always draws its box; a plain egui text box loses its arrow keys to the page view.)

use std::sync::Arc;

use craft::behavior::{Input, Metrics, PlainText, Sense};
use craft::ui::contract::{Bind, BindMut, Common, Component, Cx, Edit as _, EditResponse, MeasureCx, PartsCx, Pending, Props as _, Role};
use craft::ui::primitives::{ColorRange, RangeInk, SubmitKey, TabKey, TextKey, TextOptions};
use craft::ui::runtime::commands::Commands as _;
use craft::ui::style::{ComponentStyle, StyleCx};
use egui::{Rect, Vec2};

use super::draft::{Pasted, markers};

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub(super) struct PromptStyle {
    #[style(metrics)]
    metrics: Metrics,
}

/// A multi-line field that fills its rect. Enter submits and Shift+Enter breaks the line.
#[derive(craft::ui::contract::Component)]
#[component(unregistered)]
pub(super) struct Prompt<'a> {
    #[common]
    common: Common,
    value: Bind<'a, String>,
    options: TextOptions,
    /// Where a pasted picture goes.
    arrived: Option<&'a mut Option<Arc<egui::ColorImage>>>,
}

impl<'a> Prompt<'a> {
    pub fn new(label: &str, value: &'a mut String, placeholder: String) -> Self {
        let options = TextOptions {
            placeholder: Some(placeholder.into()),
            lines: Some(2),
            live: true,
            submits: true,
            submit_key: SubmitKey::Enter,
            ..TextOptions::default()
        };
        Prompt { common: Common::new(), value: Bind::bound(value), options, arrived: None }.label(label.to_owned())
    }

    /// The caret, as a byte offset: one that differs from where the caret is moves it there.
    pub fn caret(mut self, at: Option<usize>) -> Self {
        self.options.caret = at;
        self
    }

    /// The field takes pictures: one that is pasted is noted in `pasted`, and the marker of a saved one goes in at the caret.
    pub fn pictures(mut self, pasted: &'a mut Pasted) -> Self {
        let pictures = pasted.all.clone();
        self.options.color_ranges = Some(Arc::new(move |text: &str| {
            markers(text, &pictures).into_iter().map(|(range, _)| ColorRange::new(range, RangeInk::Accent)).collect()
        }));
        self.options.replace_selection = pasted.insert.take();
        if self.options.replace_selection.is_some() {
            // The caret goes after what is put in.
            self.options.caret = None;
        }
        self.arrived = Some(&mut pasted.arrived);
        self
    }

    /// Tab stays in the field and is reported.
    pub fn keep_tab(mut self, on: bool) -> Self {
        self.options.tab = if on { TabKey::Reports } else { TabKey::Moves };
        self
    }
}

impl Component for Prompt<'_> {
    const ROLE: Role = Role::MULTILINE_TEXT_INPUT;
    const INPUT: Input = Input::Text;
    const OVERLAYS: bool = false;
    type Style = PromptStyle;
    type Output = EditResponse<String>;

    fn style(_: &StyleCx<'_>, _: PromptStyleKey) -> PromptStyle {
        PromptStyle { metrics: Metrics::new() }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn sense(&self) -> Sense {
        Sense::CLICK | Sense::FOCUS | Sense::TAKE_FOCUS
    }

    fn parts(&mut self, _: Rect, cx: &mut PartsCx<'_, Self>) {
        if let Some(value) = cx.value() {
            cx.text(TextKey::new(craft::behavior::PartKey::new("text")), cx.content_rect, &PlainText, value, &self.options);
        }
    }

    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        let Some(arrived) = self.arrived.as_deref_mut() else { return };
        // The text of a clipboard that holds both is the text part's.
        if let Pending::Ready(content) = cx.clipboard().paste()
            && content.text.as_ref().is_none_or(|text| text.is_empty())
            && let Some(image) = &content.image
        {
            *arrived = Some(image.clone());
        }
    }

    fn bind(&mut self) -> Option<BindMut<'_, String>> {
        Some(self.value.reborrow())
    }

    fn finish(self, cx: Cx<'_, Self>) -> EditResponse<String> {
        cx.edit_response()
    }
}
