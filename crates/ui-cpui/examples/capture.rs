//! Draws the shell without a window and writes what it sees as a PNG.
//!
//! ```text
//! cargo run -p pdfcraft-ui-cpui --example capture -- <pdf|--sample> <out.png> [options]
//! ```
//!
//! Options:
//!   --width N --height N --scale N   the window in logical pixels, and the device scale
//!   --page N                         the page to show (1-based)
//!   --group ID                       open a group of the tools pane, by its catalogue id
//!   --panel NAME                     pages, bookmarks, search, comments, fields, layers,
//!                                    attachments, signatures or properties
//!   --find TEXT                      search for TEXT and show the Search panel
//!   --dark                           the dark theme
//!   --turn N                         turn the view by N quarter turns
//!   --zoom MODE                      fit-width, fit-page or actual
//!   --layout NAME                    single, continuous or two-up
//!   --tool NAME                      select, hand, note, text-box, highlight, underline,
//!                                    strikeout, squiggly, ink, line, arrow, square, circle
//!                                    or redact
//!   --drag x1,y1,x2,y2               press, drag and release; fractions of the page view
//!   --command ID                      run a command by its registry id (may be repeated)
//!   --click x,y                       press and release; fractions of the page view
//!   --window-click x,y                press and release; fractions of the window
//!   --type TEXT                       type TEXT into the focused input
//!   --enter                           press Enter after typing
//!
//! The capture never touches the user's settings: it needs `PDFCRAFT_CPU_NO_SETTINGS` in the
//! environment.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cpui::{Context, Key, Offscreen, Rect, Theme};
use pdfcraft_engine::Session;
use pdfcraft_ui_cpui::{Layout, Panel, Shell, Tool, ZoomMode};

/// How long a step waits for the pages to be drawn.
const PATIENCE: Duration = Duration::from_secs(60);
/// How many frames in a row the pages must be drawn before a step is done.
const SETTLE: u32 = 40;

/// What to capture.
struct Options {
    source: String,
    out: String,
    width: f32,
    height: f32,
    scale: f32,
    page: Option<usize>,
    panel: Option<Panel>,
    group: Option<String>,
    find: Option<String>,
    dark: bool,
    turns: u8,
    zoom: Option<ZoomMode>,
    layout: Option<Layout>,
    tool: Option<Tool>,
    drag: Option<(f32, f32, f32, f32)>,
    commands: Vec<String>,
    click: Option<(f32, f32)>,
    window_click: Option<(f32, f32)>,
    typed: Option<String>,
    enter: bool,
}

impl Options {
    fn parse(args: impl Iterator<Item = String>) -> Result<Options, String> {
        let mut args = args;
        let source = args.next().ok_or("usage: capture <pdf|--sample> <out.png> [options]")?;
        let out = args.next().ok_or("usage: capture <pdf|--sample> <out.png> [options]")?;
        let mut options = Options {
            source,
            out,
            width: 1280.0,
            height: 860.0,
            scale: 1.0,
            page: None,
            panel: None,
            group: None,
            find: None,
            dark: false,
            turns: 0,
            zoom: None,
            layout: None,
            tool: None,
            drag: None,
            commands: Vec::new(),
            click: None,
            window_click: None,
            typed: None,
            enter: false,
        };
        while let Some(flag) = args.next() {
            let mut value = || args.next().ok_or_else(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "--width" => options.width = number(&value()?)?,
                "--height" => options.height = number(&value()?)?,
                "--scale" => options.scale = number(&value()?)?,
                "--page" => options.page = Some(value()?.parse().map_err(|_| "--page needs a number".to_string())?),
                "--panel" => options.panel = Some(Panel::from_name(&value()?).ok_or_else(|| "no such panel".to_string())?),
                "--group" => options.group = Some(value()?),
                "--find" => options.find = Some(value()?),
                "--dark" => options.dark = true,
                "--turn" => options.turns = value()?.parse().map_err(|_| "--turn needs a number".to_string())?,
                "--zoom" => options.zoom = Some(zoom_mode(&value()?)?),
                "--layout" => options.layout = Some(layout(&value()?)?),
                "--tool" => options.tool = Some(tool(&value()?)?),
                "--drag" => options.drag = Some(drag(&value()?)?),
                "--command" => options.commands.push(value()?),
                "--click" => options.click = Some(point(&value()?)?),
                "--window-click" => options.window_click = Some(point(&value()?)?),
                "--type" => options.typed = Some(value()?),
                "--enter" => options.enter = true,
                other => return Err(format!("unknown option {other}")),
            }
        }
        Ok(options)
    }
}

fn number(text: &str) -> Result<f32, String> {
    text.parse().map_err(|_| format!("{text} is not a number"))
}

fn zoom_mode(name: &str) -> Result<ZoomMode, String> {
    match name {
        "fit-width" => Ok(ZoomMode::FitWidth),
        "fit-page" => Ok(ZoomMode::FitPage),
        "actual" => Ok(ZoomMode::Actual),
        other => Err(format!("no such zoom mode: {other}")),
    }
}

fn layout(name: &str) -> Result<Layout, String> {
    match name {
        "single" => Ok(Layout::Single),
        "continuous" => Ok(Layout::Continuous),
        "two-up" => Ok(Layout::TwoUp),
        other => Err(format!("no such layout: {other}")),
    }
}

fn tool(name: &str) -> Result<Tool, String> {
    match name {
        "select" => Ok(Tool::Select),
        "hand" => Ok(Tool::Hand),
        "note" => Ok(Tool::Note),
        "text-box" => Ok(Tool::TextBox),
        "highlight" => Ok(Tool::Highlight),
        "underline" => Ok(Tool::Underline),
        "strikeout" => Ok(Tool::Strikeout),
        "squiggly" => Ok(Tool::Squiggly),
        "ink" => Ok(Tool::Ink),
        "line" => Ok(Tool::Line),
        "arrow" => Ok(Tool::Arrow),
        "square" => Ok(Tool::Square),
        "circle" => Ok(Tool::Circle),
        "redact" => Ok(Tool::Redact),
        other => Err(format!("no such tool: {other}")),
    }
}

fn drag(text: &str) -> Result<(f32, f32, f32, f32), String> {
    let parts: Vec<f32> = text.split(',').map(number).collect::<Result<_, _>>()?;
    match parts.as_slice() {
        [x1, y1, x2, y2] => Ok((*x1, *y1, *x2, *y2)),
        _ => Err("--drag wants x1,y1,x2,y2".to_string()),
    }
}

fn point(text: &str) -> Result<(f32, f32), String> {
    let parts: Vec<f32> = text.split(',').map(number).collect::<Result<_, _>>()?;
    match parts.as_slice() {
        [x, y] => Ok((*x, *y)),
        _ => Err("a point is x,y".to_string()),
    }
}

/// A document of a few pages of text, made by the engine: something with words to draw, select
/// and search.
fn sample() -> Result<Arc<Vec<u8>>, String> {
    let mut text = String::from(
        "PdfCraft CPU sample\n\nThis document is made by the engine, so that a capture has pages with words to draw, select and search.\n",
    );
    for section in 1..=6 {
        text.push_str(&format!("\n{section}. Section {section}\n"));
        for line in 1..=12 {
            text.push_str(&format!(
                "Line {line} of section {section}: the quick brown fox jumps over the lazy dog, and the dog barks back, so that the page has words enough to look for.\n"
            ));
        }
        text.push('\u{c}');
    }
    Session::new().create_from_text("PdfCraft CPU sample", &text).map_err(|why| why.to_string())
}

/// The shell and what draws it, driven frame by frame.
struct Driver {
    ctx: Context,
    target: Offscreen,
    shell: Shell,
    frames: u32,
}

impl Driver {
    fn frame(&mut self) {
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.frames += 1;
        std::thread::sleep(Duration::from_millis(16));
    }

    /// Draws frames until the pages in view are there, or the patience runs out.
    fn wait_drawn(&mut self) -> bool {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            self.frame();
            if self.shell.page_drawn() {
                return true;
            }
        }
        false
    }

    /// Draws frames while the pages stay drawn, so that the text layers and the thumbnails of
    /// the side panel arrive.
    fn settle(&mut self) {
        let deadline = Instant::now() + PATIENCE;
        let mut quiet = 0;
        while Instant::now() < deadline && quiet < SETTLE {
            self.frame();
            quiet = if self.shell.page_drawn() { quiet + 1 } else { 0 };
        }
    }

    /// Presses at `from`, moves to `to` and releases, as the pointer would.
    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.ctx.input.pointer = Some(from);
        (self.ctx.input.pressed, self.ctx.input.down) = (true, true);
        self.frame();
        self.ctx.input.pressed = false;
        const STEPS: u32 = 8;
        for step in 1..=STEPS {
            let at = step as f32 / STEPS as f32;
            self.ctx.input.pointer = Some((from.0 + (to.0 - from.0) * at, from.1 + (to.1 - from.1) * at));
            self.frame();
        }
        (self.ctx.input.released, self.ctx.input.down) = (true, false);
        self.frame();
        self.ctx.input.released = false;
    }

    /// Runs a command by its registry id, as a menu item or a shortcut would.
    fn run_command(&mut self, id: &str) {
        // The shell queues the ids of its own registry, which are static.
        self.shell.ask(Box::leak(id.to_string().into_boxed_str()));
        self.frame();
    }

    /// Presses and releases at a point, without moving: a click.
    fn click_at(&mut self, at: (f32, f32)) {
        self.ctx.input.pointer = Some(at);
        (self.ctx.input.pressed, self.ctx.input.down) = (true, true);
        self.frame();
        self.ctx.input.pressed = false;
        (self.ctx.input.released, self.ctx.input.down) = (true, false);
        self.frame();
        self.ctx.input.released = false;
    }

    /// Types into whatever input has the focus.
    fn type_text(&mut self, text: &str) {
        self.ctx.input.text.push_str(text);
        self.frame();
    }

    fn press_enter(&mut self) {
        self.ctx.input.push_key(Key::Enter);
        self.frame();
    }

    /// What the options ask for, applied once the document is open.
    fn apply(&mut self, options: &Options) {
        let shell = &mut self.shell;
        if let Some(layout) = options.layout {
            shell.set_layout(layout);
        }
        if let Some(zoom) = options.zoom {
            shell.zoom_mode(zoom);
        }
        for _ in 0..options.turns {
            shell.turn_view(true);
        }
        if let Some(page) = options.page {
            shell.go_to_page(page.saturating_sub(1));
        }
        if let Some(group) = options.group.as_deref() {
            match pdfcraft_engine::catalog::TOOL_GROUPS.iter().find(|known| known.id == group) {
                Some(known) => shell.open_tool_group(known.id),
                None => eprintln!("no such group: {group}"),
            }
        }
        if let Some(panel) = options.panel {
            shell.show_panel(panel);
        }
        if let Some(tool) = options.tool {
            shell.set_tool(tool);
        }
        if let Some(query) = &options.find {
            shell.find(query);
        }
    }

    fn write(&self, out: &str) -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = self.target.snapshot();
        let mut rgba = Vec::with_capacity(snapshot.pixels.len() * 4);
        for &pixel in &snapshot.pixels {
            rgba.extend_from_slice(&[(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8, (pixel >> 24) as u8]);
        }
        let file = std::fs::File::create(out)?;
        let mut encoder = png::Encoder::new(file, snapshot.width, snapshot.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgba)?;
        println!("{out}: {}x{} after {} frames; status: {}", snapshot.width, snapshot.height, self.frames, self.shell.status());
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var_os("PDFCRAFT_CPU_NO_SETTINGS").is_none() {
        return Err("set PDFCRAFT_CPU_NO_SETTINGS so the capture leaves the settings alone".into());
    }
    let options = Options::parse(std::env::args().skip(1))?;
    let mut shell = Shell::new();
    if options.source == "--sample" {
        shell.open_bytes("sample.pdf".to_string(), sample()?);
    } else {
        shell.open_path(PathBuf::from(&options.source));
    }
    if options.dark {
        shell.set_appearance("dark");
    }
    let theme = if options.dark { Theme::dark() } else { Theme::light() };
    let mut driver = Driver { ctx: Context::new(theme), target: Offscreen::new(options.width, options.height, options.scale)?, shell, frames: 0 };

    let drawn = driver.wait_drawn();
    driver.apply(&options);
    driver.settle();
    for id in &options.commands {
        driver.run_command(id);
        driver.settle();
    }
    if let Some((x1, y1, x2, y2)) = options.drag {
        let rect: Rect = driver.shell.page_rect();
        let at = |fx: f32, fy: f32| (rect.x + rect.w * fx, rect.y + rect.h * fy);
        driver.drag(at(x1, y1), at(x2, y2));
        driver.settle();
    }
    if let Some((x, y)) = options.click {
        let rect: Rect = driver.shell.page_rect();
        driver.click_at((rect.x + rect.w * x, rect.y + rect.h * y));
        driver.settle();
    }
    if let Some((x, y)) = options.window_click {
        driver.click_at((options.width * x, options.height * y));
        driver.settle();
    }
    if let Some(text) = &options.typed {
        driver.type_text(text);
    }
    if options.enter {
        driver.press_enter();
        driver.settle();
    }
    driver.write(&options.out)?;
    if !drawn {
        return Err("the pages were never drawn; the capture shows what the shell had".into());
    }
    Ok(())
}
