use super::*;
use crate::control;

impl PiDFApp {
    /// Enable the UI control channel on `ctx` (opt-in; see [`control`]). Returns a client that
    /// sends requests to this app; [`control::serve`] exposes it on loopback.
    pub fn attach_control(&mut self, ctx: &egui::Context) -> control::ControlClient {
        let (control, client) = control::attach(ctx);
        self.control = Some(control);
        client
    }

    /// Apply a named view option (`--page 3`, `--panel bookmarks`, `--theme dark`, …).
    ///
    /// This is the seed of the UI control channel (M3.9): the same verbs become `ui.set` calls.
    pub fn set_option(&mut self, key: &str, value: &str) -> Result<(), String> {
        let view = self.active.and_then(|i| self.views.get_mut(i));
        match (key, view) {
            ("language", _) => {
                let language = i18n::normalize_pref(value).ok_or_else(|| {
                    let codes: Vec<&str> = std::iter::once(i18n::AUTO).chain(i18n::Lang::all().map(i18n::Lang::code)).collect();
                    format!("language must be one of {}", codes.join(", "))
                })?;
                self.language = language.to_string();
            }
            ("theme", _) => {
                let preference = match value {
                    "system" => ThemePreference::System,
                    "light" => ThemePreference::Light,
                    "dark" => ThemePreference::Dark,
                    _ => return Err("theme must be light, dark, or system".into()),
                };
                self.set_theme_preference(preference);
            }
            ("show_page_edge_shadows", _) => {
                self.show_page_edge_shadows = value.parse::<bool>().map_err(|_| "show_page_edge_shadows must be true or false")?;
            }
            ("scroll_speed", _) => {
                self.scroll_speed = scroll_speed::ScrollSpeed::parse(value).ok_or("scroll_speed must be slow, normal, or fast")?;
            }
            ("invert_middle_drag", _) => {
                self.invert_middle_drag = value.parse::<bool>().map_err(|_| "invert_middle_drag must be true or false")?;
            }
            ("animation_effects", _) => {
                self.animation_effects = motion::AnimationEffects::parse(value).ok_or("animation_effects must be system, on, or off")?;
            }
            ("panel", _) => {
                self.right = match value {
                    "comments" => Some(RightPanel::Comments),
                    "bookmarks" => Some(RightPanel::Bookmarks),
                    "pages" => Some(RightPanel::Pages),
                    "fields" => Some(RightPanel::Fields),
                    "layers" => Some(RightPanel::Layers),
                    "attachments" => Some(RightPanel::Attachments),
                    "signatures" => Some(RightPanel::Signatures),
                    "accessibility" => Some(RightPanel::Accessibility),
                    "tags" => Some(RightPanel::Tags),
                    "search" => Some(RightPanel::Search),
                    "compare" => Some(RightPanel::Compare),
                    "none" => None,
                    other => return Err(format!("unknown panel {other}")),
                }
            }
            ("mode", _) => {
                let mode = Mode::parse(value).unwrap_or(Mode::AllTools);
                self.mode_override = Some(mode);
                self.mode = mode;
            }
            ("date-format", _) => self.session.set_date_format(value)?,
            ("date-language", _) => self.session.set_date_language(Some(value).filter(|v| *v != "auto"))?,
            ("tool", _) => {
                let g = pidf_engine::catalog::group(value).ok_or_else(|| format!("unknown tool {value}"))?;
                self.select_tool(g.id);
            }
            ("left", _) => self.left_open = value != "closed",
            ("home", _) => self.active = None,
            ("dialog", _) => {
                self.dialog = match value {
                    "properties" => Some(Dialog::Properties(PropsTab::Description)),
                    "security" => Some(Dialog::Properties(PropsTab::Security)),
                    "fonts" => Some(Dialog::Properties(PropsTab::Fonts)),
                    "custom" => Some(Dialog::Properties(PropsTab::Custom)),
                    "advanced" => Some(Dialog::Properties(PropsTab::Advanced)),
                    "space-audit" => Some(Dialog::Properties(PropsTab::SpaceAudit)),
                    "shortcuts" => Some(Dialog::Shortcuts),
                    "split" => Some(Dialog::Split),
                    "protect" => Some(Dialog::Protect),
                    "page-boxes" => Some(Dialog::PageBoxes),
                    "split-spreads" => Some(Dialog::SplitSpreads),
                    "header-footer" => Some(Dialog::Marks(pidf_engine::MarkKind::HeaderFooter)),
                    "watermark" => Some(Dialog::Marks(pidf_engine::MarkKind::Watermark)),
                    "background" => Some(Dialog::Marks(pidf_engine::MarkKind::Background)),
                    "printer-marks" => Some(Dialog::PrinterMarks),
                    "export-image" => Some(Dialog::Export(export_ui::ExportKind::Image)),
                    "word-count" => Some(Dialog::WordCount),
                    "export-text" => Some(Dialog::Export(export_ui::ExportKind::Text)),
                    "export-all-images" => Some(Dialog::Export(export_ui::ExportKind::AllImages)),
                    "accessibility-options" => Some(Dialog::AccessibilityOptions),
                    "recognize-text" => Some(Dialog::RecognizeText),
                    "enhance-scan" => Some(Dialog::EnhanceScan),
                    "js-console" => Some(Dialog::JsConsole),
                    "document-js" => Some(Dialog::DocumentJs),
                    "preferences" => Some(Dialog::Preferences),
                    "compare-files" => Some(Dialog::CompareFiles),
                    "action-wizard" => Some(Dialog::ActionWizard),
                    "pdfa" => Some(Dialog::PdfA),
                    "signature" => Some(Dialog::Signature),
                    "optimize" => Some(Dialog::Optimize),
                    "sign" | "certify" => {
                        // Sign with a Digital ID for an invisible signature on the current page.
                        let page = self.active.map_or(0, |i| self.views[i].current);
                        self.start_signing(page, None, None, (value == "certify").then_some(2));
                        Some(Dialog::Sign)
                    }
                    "number-pages" => {
                        // Same path as the menu, so the page range is seeded.
                        self.execute("page.number");
                        Some(Dialog::NumberPages)
                    }
                    "convert-colours" => Some(Dialog::ConvertColours),
                    "fix-hairlines" => {
                        // Through the command, so it is refused with no document or none that
                        // can be modified, as the menu is.
                        self.execute("prepress.hairlines");
                        return Ok(());
                    }
                    "page-properties" => {
                        // Same path as the panel, so the selected pages and their order are seeded.
                        self.execute("page.properties");
                        self.dialog
                    }
                    "none" => None,
                    _ => Some(Dialog::About),
                };
                if let Some(Dialog::Marks(kind)) = self.dialog {
                    self.marks_draft.opened(kind);
                }
                dialogs::discard_inactive_password_drafts(self);
            }
            ("palette", _) => {
                self.palette_open = true;
                self.palette_query = value.to_string();
            }
            ("page", Some(v)) => v.go_to_page(value.parse::<usize>().map_err(|e| e.to_string())?.saturating_sub(1)),
            ("zoom", Some(v)) => v.set_zoom(DocView::parse_zoom_percent(value).ok_or("zoom must be a percentage above 0")?),
            ("layout", Some(v)) => {
                let (layout, continuous) = canvas::parse_display_token(value).ok_or("layout must be single, continuous, two-up or two-page")?;
                v.set_display(layout, continuous);
            }
            ("continuous", Some(v)) => match value {
                "on" => v.set_continuous(true),
                "off" => v.set_continuous(false),
                _ => return Err("continuous must be on or off".into()),
            },
            ("page-gaps", Some(_)) => {
                let show = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("page-gaps must be on or off".into()),
                };
                self.set_active_page_gaps(show);
            }
            ("full-screen-escape", _) => {
                self.full_screen_escape_exits = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("full-screen-escape must be on or off".into()),
                };
            }
            ("full-screen-fill", _) => {
                self.view_defaults.full_screen_fill = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("full-screen-fill must be on or off".into()),
                };
            }
            ("default-page-gaps", _) => {
                self.view_defaults.show_page_gaps = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("default-page-gaps must be on or off".into()),
                };
            }
            ("recent-files", _) => {
                let max = crate::RECENT_FILES_MAX;
                let limit = value.parse().ok().filter(|n| *n <= max).ok_or_else(|| format!("recent-files must be between 0 and {max}"))?;
                self.recent_limit = limit;
                self.recent.truncate(limit);
            }
            ("cover", Some(v)) => {
                let on = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("cover must be on or off".into()),
                };
                if on && !v.cover_applies() {
                    return Err("switch to two-page view first to show the cover page".into());
                }
                v.set_cover(on);
            }
            ("default-layout", _) => {
                let (layout, continuous) =
                    canvas::parse_display_token(value).ok_or("default-layout must be single, continuous, two-up or two-page")?;
                (self.view_defaults.layout, self.view_defaults.continuous) = (layout, continuous);
            }
            ("default-continuous", _) => {
                self.view_defaults.continuous = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("default-continuous must be on or off".into()),
                };
            }
            ("default-zoom", _) => {
                self.view_defaults =
                    self.view_defaults.with_zoom(value).ok_or("default-zoom must be fit-width, fit-page or a percentage from 8 to 6400")?;
            }
            // Documents and view ▸ Show reference previews when the pointer rests on a link.
            ("link-preview-hover", _) => {
                self.link_preview_hover = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("link-preview-hover must be on or off".into()),
                };
            }
            // Documents and view ▸ Preview references the text names without a link.
            ("inferred-previews", _) => {
                self.inferred_previews = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("inferred-previews must be on or off".into()),
                };
            }
            ("always-default-view", _) => {
                self.always_default_view = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("always-default-view must be on or off".into()),
                };
            }
            ("tools-side", _) => {
                self.side_panels.tools_side = match value {
                    "left" => side_panels::ToolsSide::Left,
                    "right" => side_panels::ToolsSide::Right,
                    _ => return Err("tools-side must be left or right".into()),
                }
            }
            ("rail-side", _) => {
                self.side_panels.rail_side = match value {
                    "left" => side_panels::ToolsSide::Left,
                    "right" => side_panels::ToolsSide::Right,
                    _ => return Err("rail-side must be left or right".into()),
                }
            }
            // Widths in points, kept within what each pane allows (as dragging its edge does).
            ("tools-width" | "side-width", _) => {
                let pane = if key == "tools-width" { side_panels::Pane::Tools } else { side_panels::Pane::Side };
                let width = value.trim().parse::<f32>().ok().filter(|w| w.is_finite()).ok_or_else(|| format!("{key} must be a number of points"))?;
                self.side_panels.set_width(pane, width);
            }
            // A theme file over Light or Dark (`app/customize.rs`); an empty value goes back to the
            // built-in theme. The file is read as data only.
            ("theme-file", _) => {
                let path = value.trim();
                self.set_theme_file((!path.is_empty()).then(|| std::path::Path::new(path)))?;
            }
            // A layout preset: a preset file's path, or the name of one saved in Preferences.
            ("preset", _) => {
                let preset = self.find_preset(value.trim())?;
                self.apply_preset(&preset)?;
            }
            ("organize", Some(v)) => {
                if value == "off" {
                    v.organize = false;
                } else {
                    v.open_organize();
                }
            }
            // Inspector thumbnail size, in percent, independent of document and grid zoom.
            ("thumbnail-zoom", Some(v)) => {
                let percent = value.trim_end_matches('%').parse::<f32>().map_err(|e| e.to_string())?;
                if !percent.is_finite() || !canvas::THUMBNAIL_ZOOM_RANGE.contains(&(percent / 100.0)) {
                    return Err("thumbnail-zoom must be between 50 and 150".into());
                }
                v.set_thumbnail_zoom(percent / 100.0);
            }
            // `--grid-zoom 150`: the size of the pages in the organize grid, in percent.
            ("grid-zoom", Some(v)) => {
                let percent = value.trim_end_matches('%').parse::<f32>().map_err(|e| e.to_string())?;
                if !percent.is_finite() || !canvas::GRID_ZOOM_RANGE.contains(&(percent / 100.0)) {
                    return Err("grid-zoom must be between 50 and 300".into());
                }
                v.set_grid_zoom(percent / 100.0);
                // The grid's size is one for every document, as it is remembered.
                self.organize_zoom = v.grid_zoom();
            }
            ("rotate", Some(v)) => {
                let deg: u16 = value.parse().map_err(|_| "rotate: 0, 90, 180 or 270")?;
                if !deg.is_multiple_of(90) {
                    return Err("rotate: 0, 90, 180 or 270".into());
                }
                v.rotation = deg % 360;
            }
            ("layer", _) => {
                // `--layer "Name=off"` / `"Name=on"`
                let (name, state) = value.rsplit_once('=').ok_or("expected NAME=on|off")?;
                let (i, id) = self.active_ids().ok_or("`layer` needs an open document")?;
                let idx = self
                    .session
                    .get(id)
                    .and_then(|d| d.info.layers.iter().position(|l| l.name == name))
                    .ok_or_else(|| format!("no layer named {name}"))?;
                if self.session.set_layer_visible(id, idx, state != "off") {
                    self.views[i].invalidate_content();
                }
            }
            ("find", Some(v)) => {
                v.open_find();
                if let Some(f) = v.find.as_mut() {
                    f.query = value.to_string();
                }
                v.rerun_find();
            }
            ("fields", Some(v)) => v.highlight_fields = value != "off",
            ("select", Some(v)) => {
                // The same physical page ranges as the Organize Pages selection field.
                let pages = crate::page_selection_ui::parse(value, v.page_count()).map_err(|e| e.to_string())?;
                v.select_pages(&pages);
            }
            ("notice", Some(v)) => v.notice_dismissed = value == "off",
            ("quick", _) => {
                // `--quick select|hand|note|freetext|highlight|underline|strikeout|ink|line|arrow|square|circle`
                self.quick_tool = match value {
                    "select" => QuickTool::Select,
                    measure if measure.starts_with("measure-") => QuickTool::Measure(
                        measure_ui::Tool::from_name(measure.trim_start_matches("measure-")).ok_or_else(|| format!("unknown tool {measure}"))?,
                    ),
                    "hand" => QuickTool::Hand,
                    "crop" => QuickTool::Crop,
                    "enhance-camera" => QuickTool::EnhanceCamera,
                    "redact" => QuickTool::Redact,
                    "add-text" => QuickTool::AddText,
                    "edit-text" => QuickTool::EditText,
                    "link" => QuickTool::Link,
                    "sign" => QuickTool::SignArea { certify: false },
                    "marquee-zoom" => QuickTool::MarqueeZoom,
                    "snapshot" => QuickTool::Snapshot,
                    "column-select" => QuickTool::ColumnSelect,
                    "recognize-area" => QuickTool::RecognizeArea,
                    "certify" => QuickTool::SignArea { certify: true },
                    custom if custom.starts_with("custom-stamp-") => {
                        let i: usize = custom[13..].parse().map_err(|_| format!("bad stamp {custom}"))?;
                        if i >= self.custom_stamps.len() {
                            return Err(format!("there are {} custom stamps", self.custom_stamps.len()));
                        }
                        QuickTool::CustomStamp(i)
                    }
                    stamp if stamp.starts_with("stamp-") => QuickTool::Stamp(
                        pidf_engine::StampKind::ALL
                            .into_iter()
                            .find(|k| k.name().trim_start_matches("PC").eq_ignore_ascii_case(&stamp[6..]))
                            .ok_or_else(|| format!("unknown stamp {stamp}"))?,
                    ),
                    field if field.starts_with("field-") => QuickTool::Field(
                        prepare::FieldTool::from_command(&format!("form.add.{}", &field[6..])).ok_or_else(|| format!("unknown tool {field}"))?,
                    ),
                    fill if fill.starts_with("fill-") => {
                        let tool =
                            fill_sign::FillTool::from_command(&format!("sign.fill.{}", &fill[5..])).ok_or_else(|| format!("unknown tool {fill}"))?;
                        self.fill_tool = tool;
                        QuickTool::Fill(tool)
                    }
                    other => {
                        let t = comments::CommentTool::from_command(&format!("comment.{other}")).ok_or_else(|| format!("unknown tool {other}"))?;
                        self.comment_prefs.group_tool[t.group()] = t;
                        QuickTool::Comment(t)
                    }
                };
            }
            ("author", _) => self.comment_prefs.author = value.to_string(),
            ("folder-collapsed", _) => self.set_folder_collapsed(value)?,
            ("comment-tool-pinned", _) => {
                self.comment_prefs.pinned = match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err("comment-tool-pinned must be true or false".into()),
                };
            }
            ("hide-empty-highlight-hover", _) => {
                self.comment_prefs.hide_empty_highlight_hover = match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err("hide-empty-highlight-hover must be true or false".into()),
                };
            }
            ("text-links", _) => {
                self.text_links = match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err("text-links must be true or false".into()),
                };
            }
            ("ui-scale", _) => self.ui_scale = ui_scale::parse(value)?,
            // View ▸ Dark mode for documents, and its gamma (Preferences ▸ Reading colours).
            ("dark-mode", _) => {
                let on = match value {
                    "on" | "true" => true,
                    "off" | "false" => false,
                    _ => return Err("dark-mode must be on or off".into()),
                };
                self.set_dark_documents(on);
            }
            ("dark-gamma", _) => {
                let (lo, hi) = (pidf_render::DARK_GAMMA_RANGE.0, pidf_render::DARK_GAMMA_RANGE.1);
                let gamma = value.parse::<f64>().ok().filter(|g| g.is_finite() && (f64::from(lo) / 100.0..=f64::from(hi) / 100.0).contains(g));
                let gamma =
                    gamma.ok_or_else(|| format!("dark-gamma must be a number from {} to {}", f64::from(lo) / 100.0, f64::from(hi) / 100.0))?;
                // Within 0.5..=2.5 by the filter, so hundredths fit a u16.
                self.set_dark_gamma((gamma * 100.0).round() as u16);
            }
            // Appearance ▸ Interface font: a font PiDF ships (inter, ubuntu, biz-udp-gothic,
            // jetbrains-mono, hack), or a font installed on this device, by its family name
            // (`installed:` before it is optional).
            ("ui-font", _) => {
                use crate::theme::{INSTALLED_PREFIX, UiFont};
                let shipped = UiFont::from_saved(value).filter(|f| !matches!(f, UiFont::Installed(_)) && f.available());
                let installed = || {
                    let name = value.strip_prefix(INSTALLED_PREFIX).unwrap_or(value);
                    let family = self.installed_fonts.scan.as_ref()?.family(name)?;
                    UiFont::installed(&family.name)
                };
                self.ui_font = match shipped.or_else(installed) {
                    Some(font) => font,
                    None => {
                        let names = UiFont::offered().iter().map(UiFont::saved).collect::<Vec<_>>().join(", ");
                        // The installed fonts haven't been read yet: read them, for a second try.
                        let reading = self.installed_fonts.scan.is_none() && crate::app::installed_fonts::device_fonts_offered();
                        if reading {
                            self.start_font_scan();
                        }
                        let hint = if reading { "; the fonts on this device are still being read, try again in a moment" } else { "" };
                        return Err(format!(
                            "ui-font must be one of {names}, or the name of a font installed on this device (Preferences ▸ Appearance ▸ Interface font lists them){hint}"
                        ));
                    }
                };
            }
            // Appearance ▸ Interface text size and Documents and view ▸ Reference preview size, in percent.
            ("text-size" | "link-preview-size", _) => {
                let sizes: &[u16] = if key == "text-size" { &crate::theme::TEXT_SIZES } else { &crate::canvas::link_peek::PREVIEW_SIZES };
                let n = value.trim_end_matches('%').parse::<u16>().ok().filter(|n| sizes.contains(n));
                let n = n.ok_or_else(|| format!("{key} must be one of {}", sizes.iter().map(|n| format!("{n}%")).collect::<Vec<_>>().join(", ")))?;
                if key == "text-size" {
                    self.text_size = n;
                } else {
                    self.link_preview_size = n;
                }
            }
            // `--secured-notice false`: no notice above the pages that a document is secured.
            ("secured-notice", _) => {
                self.show_secured_notice = match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err("secured-notice must be true or false".into()),
                };
            }
            ("system-title-bar", _) => {
                self.system_title_bar = match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err("system-title-bar must be true or false".into()),
                };
            }
            ("flatten-fill-sign", _) => {
                self.flatten_fill_sign_on_save = match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err("flatten-fill-sign must be true or false".into()),
                };
            }
            ("comment", Some(v)) => {
                // `--comment 2:4` selects the 4th annotation of page 2 (1-based, as comment_list reports).
                let (p, i) = value.split_once(':').ok_or("comment: PAGE:INDEX")?;
                let (p, i): (usize, usize) =
                    (p.trim().parse().map_err(|_| "comment: PAGE:INDEX")?, i.trim().parse().map_err(|_| "comment: PAGE:INDEX")?);
                v.comments.select_only((p.saturating_sub(1), i.saturating_sub(1)));
                v.comments.reveal = true;
            }
            // `--combine-view list`: Combine files as thumbnails (grid) or as the table (list).
            ("combine-view", _) => {
                self.combine_view = combine_ui::CombineView::parse(value).ok_or("combine-view must be grid or list")?;
            }
            // `--combine-zoom 150`: the size of the cards in the Combine grid, in percent.
            ("combine-zoom", _) => {
                let percent = value.trim_end_matches('%').parse::<f32>().map_err(|e| e.to_string())?;
                if !percent.is_finite() || !combine_grid::ZOOM_RANGE.contains(&(percent / 100.0)) {
                    let (lo, hi) = (combine_grid::ZOOM_RANGE.start(), combine_grid::ZOOM_RANGE.end());
                    return Err(format!("combine-zoom must be between {} and {}", lo * 100.0, hi * 100.0));
                }
                self.set_combine_zoom(percent / 100.0);
            }
            (k, None)
                if [
                    "page",
                    "zoom",
                    "layout",
                    "continuous",
                    "page-gaps",
                    "cover",
                    "organize",
                    "grid-zoom",
                    "thumbnail-zoom",
                    "fields",
                    "find",
                    "rotate",
                    "select",
                    "notice",
                    "comment",
                ]
                .contains(&k) =>
            {
                return Err(format!("`{k}` needs an open document"));
            }
            (other, _) => return Err(format!("unknown option {other}")),
        }
        Ok(())
    }
}
