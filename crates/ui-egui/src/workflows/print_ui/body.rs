use super::draft::{CUSTOM_SCALE, Handling, PrintDraft, Which};
use super::{
    Binding, BookletSubset, Color32, Content, Orientation, PageOrder, Pos2, Rect, SizeMode, Stroke, Subset, Tokens, pos2, print, printer_label,
    spool, still_looking, theme, vec2, widgets,
};

/// The narrowest the title is still worth cutting: an ellipsis and a couple of pixels at the title's
/// font. Given less room than this, [`egui::Sides::truncate`] cannot cut any further and the label
/// is painted back over the buttons, which is the defect of #5545; the title is left out instead.
const TITLE_MIN_WIDTH: f32 = 16.0;

/// The panel's own header: "Printer properties" on the left, Done and Reset on the right.
///
/// The buttons take their room first, from the right (`shrink_left`), and the title gets what is
/// left of the row: [`egui::Sides::truncate`] cuts it with an ellipsis instead of letting a label wider than the row
/// spill over it. Laid out the other way round, the label is placed first at its natural width and
/// the buttons are painted back over it, which is what a translation of "Reset to printer
/// defaults" long enough to fill the row did in Italian (#5545).
///
/// The title comes back as `None` when the row is too narrow for even an ellipsis, which a catalog
/// whose two buttons nearly fill the row reaches (Bulgarian, Ukrainian, Spanish at about 450 px).
fn driver_options_header(ui: &mut egui::Ui, show: &mut bool, can_reset: bool) -> (Option<egui::Response>, egui::Response) {
    egui::Sides::new().shrink_left().truncate().show(
        ui,
        |ui| {
            let room = ui.available_width();
            (room >= TITLE_MIN_WIDTH).then(|| ui.add(egui::Label::new(egui::RichText::new(tl!("Printer properties")).font(theme::semibold(13.0)))))
        },
        |ui| {
            if ui.button(tl!("Done")).clicked() {
                *show = false;
            }
            ui.add_enabled(can_reset, egui::Button::new(tl!("Reset to printer defaults")))
        },
    )
}

/// Properties… on CUPS: the driver's options for this print, grouped as the driver groups them.
/// Only choices away from the printer's defaults are kept, and sent with the job.
fn driver_options_panel(ui: &mut egui::Ui, d: &mut PrintDraft, t: &Tokens) {
    let PrintDraft { driver_options: Some((_, options)), driver_choices: choices, show_driver_options: show, .. } = d else { return };
    egui::Frame::new().fill(t.hover).corner_radius(egui::CornerRadius::same(6)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let (_, reset) = driver_options_header(ui, show, !choices.is_empty());
        if reset.clicked() {
            choices.clear();
        }
        if options.is_empty() {
            ui.label(egui::RichText::new(tl!("This printer offers no settings of its own.")).small().color(t.text_muted));
            return;
        }
        egui::ScrollArea::vertical().id_salt("driver-options").max_height(240.0).show(ui, |ui| {
            for (n, chunk) in options.chunk_by(|a, b| a.group == b.group).enumerate() {
                let group = chunk.first().map_or("", |o| o.group.as_str());
                if !group.is_empty() {
                    ui.add_space(4.0);
                    // Option and group names are the driver's own text.
                    ui.label(egui::RichText::new(group).small().color(t.text_muted));
                }
                egui::Grid::new(("driver-group", n)).num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                    for o in chunk {
                        let current = choices.get(&o.key).cloned().unwrap_or_else(|| o.default.clone());
                        let label_of = |c: &str| o.choices.iter().find(|(k, _)| k == c).map_or_else(|| c.to_string(), |(_, l)| l.clone());
                        let mut pick = current.clone();
                        let option_label = ui.label(&o.label);
                        craft_ui::ComboBox::from_id_salt(("driver-option", &o.key))
                            .selected_text(label_of(&current))
                            .width(200.0)
                            .show_ui(ui, |ui| {
                                for (k, l) in &o.choices {
                                    ui.selectable_value(&mut pick, k.clone(), l.as_str());
                                }
                            })
                            .response
                            .labelled_by(option_label.id);
                        if pick != current {
                            if pick == o.default {
                                choices.remove(&o.key);
                            } else {
                                choices.insert(o.key.clone(), pick);
                            }
                        }
                        ui.end_row();
                    }
                });
            }
        });
    });
}

/// Draw a combo box whose accessible name does not depend on the selected value.
fn combo<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, name: &str, value: &mut T, choices: &[(T, &str)], width: f32) {
    let shown = choices.iter().find(|c| c.0 == *value).map_or("", |c| c.1);
    craft_ui::ComboBox::from_id_salt(id)
        .selected_text(shown)
        .width(width)
        .show_ui(ui, |ui| {
            for (v, label) in choices {
                ui.selectable_value(value, *v, *label);
            }
        })
        .response
        .accessible_name(name);
}

/// A wide, searchable fleet list; filtering never changes the selected destination.
fn printer_picker(ui: &mut egui::Ui, d: &mut PrintDraft) -> egui::Response {
    let filter_id = ui.make_persistent_id("printer-filter");
    // Keep the search only while the combo box renders its popup contents.
    let previous_filter = ui.data(|data| data.get_temp::<String>(filter_id));
    let opening = previous_filter.is_none();
    let mut filter = previous_filter.unwrap_or_default();
    let shown = match d.printer.as_deref() {
        Some(p) => printer_label(p),
        None if still_looking(d) => tl!("Looking for printers…").to_string(),
        None => tl!("Save as PDF").to_string(),
    };
    let screen = ui.ctx().content_rect();
    let width = 430.0_f32.min((screen.width() - 32.0).max(0.0));
    let height = 420.0_f32.min(screen.height() * 0.6);
    let response = craft_ui::ComboBox::from_id_salt("printer")
        .selected_text(&shown)
        .width(237.0)
        .truncate()
        .height(height)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            ui.set_width(width);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            let search_label = ui.label(tl!("Search printers"));
            let search = ui.add(widgets::line(&mut filter).desired_width(f32::INFINITY).char_limit(256)).labelled_by(search_label.id);
            if opening {
                search.request_focus();
            }
            let query = pdfcraft_render::text::fold_case(filter.trim());
            if d.printers_loading {
                ui.add_enabled(false, egui::Label::new(tl!("Looking for printers…")));
            }
            // Keep the search and Save as PDF visible while the devices scroll.
            // The popup's actual clip can be shorter than the requested height.
            let footer_height = ui.spacing().interact_size.y + 4.0 * ui.spacing().item_spacing.y;
            let list_height = (ui.clip_rect().bottom() - ui.cursor().top() - footer_height).clamp(0.0, height);
            let mut list = egui::ScrollArea::vertical().id_salt("printer-results").max_height(list_height);
            if search.changed() {
                list = list.vertical_scroll_offset(0.0);
            }
            list.show(ui, |ui| {
                let mut matched = false;
                for p in &d.printers {
                    let name = printer_label(&p.name);
                    if !query.is_empty() && !pdfcraft_render::text::fold_case(&name).contains(&query) {
                        continue;
                    }
                    matched = true;
                    let label = if p.default && p.name != crate::web_print::BROWSER_PRINTER {
                        crate::i18n::fmt(tl!("{name} (default)"), &[("name", &name)])
                    } else {
                        name
                    };
                    let selected = d.printer.as_deref() == Some(p.name.as_str());
                    let choice = ui.selectable_value(&mut d.printer, Some(p.name.clone()), label);
                    if opening && selected {
                        choice.scroll_to_me(Some(egui::Align::Center));
                    }
                    if choice.clicked() {
                        d.printer_picked = true;
                        ui.close();
                    }
                }
                if !matched && !query.is_empty() && !d.printers_loading {
                    ui.label(tl!("No printers match."));
                }
            });
            ui.separator();
            // An explicit choice also protects PDF from a late default-printer refresh.
            if ui.selectable_value(&mut d.printer, None, tl!("Save as PDF")).clicked() {
                d.printer_picked = true;
                ui.close();
            }
        });
    ui.data_mut(|data| {
        if response.inner.is_some() {
            data.insert_temp(filter_id, filter);
        } else {
            data.remove::<String>(filter_id);
        }
    });
    response.response.on_hover_text(shown)
}

fn section(ui: &mut egui::Ui, t: &Tokens, icon: &str, label: &str) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(19., 21.), egui::Sense::hover());
        crate::icons::paint(ui, r, icon, 17., t.accent);
        ui.label(egui::RichText::new(label).font(theme::semibold(15.)).color(t.text));
    });
}

// A miniature of the actual arrangement, kept vector-sharp on Retina displays.
fn layout_choice(ui: &mut egui::Ui, t: &Tokens, mode: Handling, label: &str, selected: bool, w: f32) -> bool {
    let (r, response) = ui.allocate_exact_size(vec2(w, 65.), egui::Sense::click());
    let fg = t.text;
    let p = ui.painter();
    p.rect_filled(
        r,
        8.,
        if selected {
            t.accent_soft
        } else if response.hovered() {
            t.hover
        } else {
            t.panel
        },
    );
    p.rect_stroke(r, 8., Stroke::new(if selected { 1.6 } else { 1. }, if selected { t.accent } else { t.border }), egui::StrokeKind::Inside);
    let c = pos2(r.center().x, r.top() + 21.);
    let stroke = Stroke::new(1.35, if selected { t.accent } else { t.icon });
    let page = |dx: f32, dy: f32, w: f32, h: f32| {
        let b = Rect::from_center_size(c + vec2(dx, dy), vec2(w, h));
        p.rect_stroke(b, 1., stroke, egui::StrokeKind::Middle);
    };
    match mode {
        Handling::Size => {
            page(0., 0., 18., 24.);
            for y in [-5., -1., 3.] {
                p.line_segment([c + vec2(-5., y), c + vec2(if y == 3. { 1. } else { 5. }, y)], stroke);
            }
        }
        Handling::Multiple | Handling::Poster => {
            if mode == Handling::Multiple {
                page(0., 0., 20., 26.);
            }
            let k = if mode == Handling::Poster { 1.25 } else { 0.8 };
            for x in [-1., 1.] {
                for y in [-1., 1.] {
                    page(x * 5. * k, y * 6. * k, 7. * k, 9. * k);
                }
            }
        }
        Handling::Booklet => {
            for side in [-1., 1.] {
                let pts = [c + vec2(0., -8.), c + vec2(side * 13., -11.), c + vec2(side * 13., 8.), c + vec2(0., 11.), c + vec2(0., -8.)];
                p.add(egui::Shape::line(pts.to_vec(), stroke));
            }
        }
        Handling::Label => {
            page(0., 0., 29., 18.);
            for x in [-9., -6., -2., 0., 5., 9.] {
                p.line_segment([c + vec2(x, -5.), c + vec2(x, 5.)], stroke);
            }
        }
    }
    p.text(pos2(r.center().x, r.bottom() - 15.), egui::Align2::CENTER_CENTER, label, theme::semibold(12.), if selected { t.accent } else { fg });
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}
/// Draw the dialog. `thumb` gives a page's thumbnail texture when there is one. Returns
/// (print, cancel).
pub(crate) fn body(
    ui: &mut egui::Ui,
    filename: &str,
    d: &mut PrintDraft,
    t: &Tokens,
    sizes: &[(f64, f64)],
    labels: &[String],
    thumb: &mut dyn FnMut(usize) -> Option<egui::TextureId>,
) -> (bool, bool) {
    let fr = crate::i18n::current().code() == "fr";
    let width = ui.available_width();
    let height = (ui.ctx().content_rect().height() - 190.).clamp(145., 650.);
    let compact = width < 780.;
    let right = if compact { width } else { 480. };
    let preview_w = if compact { width } else { width - right - 26. };
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(38., 38.), egui::Sense::hover());
        ui.painter().rect_filled(r, 10., t.accent_soft);
        crate::icons::paint(ui, r, "printer", 22., t.accent);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.;
            ui.label(egui::RichText::new(tl!("Print")).font(theme::semibold(20.)));
            ui.add(egui::Label::new(egui::RichText::new(filename).color(t.text_muted).size(12.)).truncate());
        });
    });
    ui.add_space(10.);
    let settings = d.settings(sizes.len(), labels);
    let laid = settings.as_ref().ok().map(|s| print::layout(sizes, s));
    // Creep within its field's range can still be too much for a thick booklet.
    let too_much_creep = d.handling == Handling::Booklet && d.creep > 0.0 && matches!(laid, Some(Err(_)));
    let sheets = laid.and_then(Result::ok).unwrap_or_default();
    d.sheet = d.sheet.min(sheets.len().saturating_sub(1));

    let mut preview = |ui: &mut egui::Ui, d: &mut PrintDraft| {
        ui.set_width(preview_w);
        let size = vec2(preview_w, if compact { (height * 0.52).min(260.) } else { height - 50. });
        let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter().rect_filled(area, 12., if ui.visuals().dark_mode { t.pasteboard } else { Color32::from_rgb(235, 239, 245) });
        let box_size = area.shrink(21.).size();
        match (&settings, sheets.get(d.sheet)) {
            (Err(e), _) => {
                ui.put(area.shrink(16.0), egui::Label::new(egui::RichText::new(tl!(e)).color(t.text_muted)).wrap());
            }
            (Ok(_), None) if too_much_creep => {
                let msg = tl!("The creep moves the innermost sheet's pages too far for this many pages. Reduce Creep.");
                ui.put(area.shrink(16.0), egui::Label::new(egui::RichText::new(msg).color(t.text_muted)).wrap());
            }
            (Ok(_), Some(sheet)) => {
                let k = (box_size.x / sheet.size.0 as f32).min(box_size.y / sheet.size.1 as f32);
                let paper = Rect::from_center_size(area.center(), vec2(sheet.size.0 as f32 * k, sheet.size.1 as f32 * k));
                for spread in [6., 4., 2.] {
                    ui.painter().rect_filled(paper.translate(vec2(0., 3.)).expand(spread), spread, Color32::from_black_alpha(7));
                }
                ui.painter().rect_filled(paper, 0.0, Color32::WHITE);
                ui.painter().rect_stroke(paper, 0.0, Stroke::new(1.0, t.border), egui::StrokeKind::Outside);
                let to_screen = |x: f64, y: f64| -> Pos2 { pos2(paper.left() + x as f32 * k, paper.bottom() - y as f32 * k) };
                let painter = ui.painter().with_clip_rect(paper);
                for pl in &sheet.placed {
                    let (dw, dh) = sizes[pl.page];
                    let [x0, y0, x1, y1] = pl.clip;
                    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| {
                        let (sx, sy) = pl.matrix.apply(x, y);
                        to_screen(sx, sy)
                    });
                    // UVs of the visible part (texture y runs down from the page top).
                    let uv = |x: f64, y: f64| pos2((x / dw) as f32, (1.0 - y / dh) as f32);
                    let uvs = [uv(x0, y0), uv(x1, y0), uv(x1, y1), uv(x0, y1)];
                    match thumb(pl.page) {
                        Some(tex) => {
                            let mut mesh = egui::Mesh::with_texture(tex);
                            for (p, u) in corners.iter().zip(uvs) {
                                mesh.vertices.push(egui::epaint::Vertex {
                                    pos: *p,
                                    uv: u,
                                    color: if d.grayscale { Color32::from_gray(235) } else { Color32::WHITE },
                                });
                            }
                            mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
                            painter.add(egui::Shape::mesh(mesh));
                        }
                        None => {
                            painter.add(egui::Shape::convex_polygon(
                                corners.to_vec(),
                                Color32::from_gray(245),
                                Stroke::new(0.5, Color32::from_gray(180)),
                            ));
                            let c = corners.iter().fold(vec2(0.0, 0.0), |a, p| a + p.to_vec2()) / 4.0;
                            painter.text(
                                c.to_pos2(),
                                egui::Align2::CENTER_CENTER,
                                (pl.page + 1).to_string(),
                                theme::regular(11.0),
                                Color32::from_gray(120),
                            );
                        }
                    }
                }
                for b in &sheet.borders {
                    painter.rect_stroke(
                        Rect::from_two_pos(to_screen(b[0], b[1]), to_screen(b[2], b[3])),
                        0.0,
                        Stroke::new(0.6, Color32::BLACK),
                        egui::StrokeKind::Middle,
                    );
                }
                for l in &sheet.lines {
                    painter.line_segment([to_screen(l[0], l[1]), to_screen(l[2], l[3])], Stroke::new(0.6, Color32::BLACK));
                }
            }
            _ => {}
        }

        ui.add_space(6.);
        ui.horizontal(|ui| {
            let n = sheets.len();
            if ui.add_enabled_ui(d.sheet > 0, |ui| crate::icons::button(ui, "chevron-left", 30., false, tl!("Previous sheet"))).inner.clicked() {
                d.sheet -= 1;
            }
            let sheet_label = if n == 0 {
                tl!("No sheets").to_string()
            } else {
                crate::i18n::fmt(tl!("Sheet {s} of {n}"), &[("s", &(d.sheet + 1).to_string()), ("n", &n.to_string())])
            };
            ui.label(egui::RichText::new(sheet_label).font(theme::semibold(13.)));
            if ui.add_enabled_ui(d.sheet + 1 < n, |ui| crate::icons::button(ui, "chevron-right", 30., false, tl!("Next sheet"))).inner.clicked() {
                d.sheet += 1;
            }
            if let Some(sheet) = sheets.get(d.sheet) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut summary = d.units.size(sheet.size.0, sheet.size.1);
                    if d.handling == Handling::Size
                        && let Some(p) = sheet.placed.first()
                    {
                        let scale = p.matrix.0[0].hypot(p.matrix.0[1]) * 100.;
                        summary.push_str(&format!("   ·   {scale:.1} %"));
                    }
                    ui.label(egui::RichText::new(summary).color(t.text_muted).size(12.))
                        .on_hover_text(tl!("Printer paper and scaling may differ. Check driver settings."));
                });
            }
        });
    };
    let controls = |ui: &mut egui::Ui, d: &mut PrintDraft| {
        ui.set_width(right - 14.);
        ui.spacing_mut().item_spacing.y = 8.;
        section(ui, t, "printer", if fr { "Imprimante et copies" } else { tl!("Printer") });
        egui::Grid::new("print-top").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                let printer_caption = ui.label(if fr {"Destination"}else{tl!("Printer:")});
                let before = d.printer.clone();
                // The browser's print dialog sets copies, two-sided printing and colour itself.
                let browser = d.printer.as_deref() == Some(crate::web_print::BROWSER_PRINTER);
                ui.horizontal(|ui| {
                    printer_picker(ui, d).labelled_by(printer_caption.id);
                    let tip = if spool::HAS_PRINTER_PREFERENCES {
                        tl!("Opens the printer driver's preferences. They are saved for every print from this computer; the copies, two-sided, grayscale and paper chosen here still apply.")
                    } else {
                        tl!("The printer driver's own settings for this print: paper tray, paper type, finishing and more.")
                    };
                    let properties = ui.add_enabled(d.printer.is_some() && !browser, egui::Button::new(tl!("Properties…"))).on_hover_text(tip);
                    if properties.clicked()
                        && let Some(p) = d.printer.clone()
                    {
                        if spool::HAS_PRINTER_PREFERENCES {
                            d.driver_error = spool::open_printer_preferences(&p).err().map(|e| e.to_string());
                        } else {
                            if d.driver_options.as_ref().is_none_or(|(read_for, _)| *read_for != p) && d.driver_options_loading.as_deref() != Some(p.as_str()) {
                                // Read off the GUI thread (#1818): `poll_print` starts it next frame.
                                d.driver_options = None;
                                d.driver_choices.clear();
                                d.driver_options_loading = Some(p.clone());
                                d.read_options_for = Some(p);
                            }
                            d.show_driver_options = !d.show_driver_options;
                        }
                    }
                });
                if d.printer != before {
                    d.printer_picked = true;
                    d.show_driver_options = false;
                    d.driver_error = None;
                    // What this printer was last printed with (#2001).
                    d.apply_setup();
                    d.reset_unoverridden_custom_paper();
                    d.apply_printer_papers(Vec::new());
                    if let Some(p) = d.printer.clone() {
                        d.read_papers_for = Some(p);
                    }
                }
                ui.end_row();
                // The spooler answered with no printer at all (#160): say so, rather than
                // leaving Save as PDF looking like the only thing PdfCraft can do.
                if !d.printers_loading && d.printers.is_empty() {
                    ui.label("");
                    ui.label(
                        egui::RichText::new(tl!("No printers were found. Check that the printer is installed and the print spooler is running, then open Print again."))
                            .small()
                            .color(t.text_muted),
                    );
                    ui.end_row();
                }
                let copies_label = ui.label(tl!("Copies:"));
                ui.add_enabled_ui(!browser, |ui| {
                    ui.horizontal(|ui| {

                        if ui.add_enabled(d.copies>1,egui::Button::new("−").min_size(vec2(28.,28.))).clicked(){d.copies-=1;}
                        ui.add(egui::DragValue::new(&mut d.copies).range(1..=999)).labelled_by(copies_label.id);

                        if ui.add_enabled(d.copies<999,egui::Button::new("+").min_size(vec2(28.,28.))).clicked(){d.copies+=1;}
                        ui.add_space(6.);
                        ui.add(widgets::checkbox(&mut d.grayscale,if fr {"Niveaux de gris"}else{tl!("Print in grayscale")}));
                    });
                });
                ui.end_row();

                if d.copies>1 && !browser {ui.label("");ui.add(widgets::checkbox(&mut d.collate,tl!("Collate")));ui.end_row();}
                // A booklet decides two-sided itself (#2707), so the choice is hidden meanwhile, as
                // in Acrobat's Print dialog; it is kept for the other layouts.
                if d.handling != Handling::Booklet {
                    ui.label(tl!("Two-sided:"));
                    ui.add_enabled_ui(!browser, |ui| {
                        combo(
                            ui,
                            "duplex",
                            tl!("Two-sided:"),
                            &mut d.duplex,
                            &[
                                (None, tl!("Printer default")),
                                (Some(spool::Duplex::Off), tl!("Off")),
                                (Some(spool::Duplex::LongEdge), tl!("Flip on long edge")),
                                (Some(spool::Duplex::ShortEdge), tl!("Flip on short edge")),
                            ],
                            225.0,
                        );
                    });
                    ui.end_row();
                }
                let paper_label = ui.label(tl!("Paper:"));
                d.paper = d.paper.min(d.paper_count().saturating_sub(1));
                let before = d.paper;
                let mut paper_clicked = false;
                let detecting = d.papers_loading();
                ui.horizontal_wrapped(|ui| {
                    // A standard size's name is translated; a custom paper keeps the name it was given.
                    let shown = if d.paper_is_custom() { d.paper_name().to_string() } else { tl!(&d.paper_name()).to_string() };
                    craft_ui::ComboBox::from_id_salt("paper").selected_text(shown).width(180.0).show_ui(ui, |ui| {
                        if detecting {
                            ui.add_enabled(false, egui::Label::new(tl!("Detecting paper…")));
                        }
                        for (i, (name, _)) in d.papers.iter().enumerate() {
                            if ui.selectable_value(&mut d.paper, i, tl!(name)).clicked() {
                                paper_clicked = true;
                            }
                        }
                        if !d.custom_papers.is_empty() {
                            ui.separator();
                        }
                        for (i, p) in d.custom_papers.iter().enumerate() {
                            let label = format!("{} ({})", p.name, d.units.size(p.width, p.height));
                            if ui.selectable_value(&mut d.paper, d.papers.len() + i, label).clicked() {
                                paper_clicked = true;
                            }
                        }
                    })
                    .response
                    .labelled_by(paper_label.id);
                    if detecting {
                        ui.label(egui::RichText::new(tl!("Detecting…")).small().color(t.text_muted));
                    }
                    if ui.button(tl!("Custom…")).on_hover_text(tl!("Add a paper size of your own to the list")).clicked() {
                        d.custom_new = match d.custom_new {
                            Some(_) => None,
                            None => Some((String::new(), String::new(), String::new())),
                        };
                    }
                    if d.paper_is_custom() && ui.button(tl!("Remove")).on_hover_text(tl!("Take this paper size off the list")).clicked() {
                        d.remove_custom_paper();
                        paper_clicked = true;
                    }
                    if spool::HAS_PRINTER_PREFERENCES {let page_setup_tip = if spool::HAS_PRINTER_PREFERENCES {
                        tl!("Selects paper size and orientation from the printer driver. For paper tray, print quality or other driver defaults, use Properties…")
                    } else {
                        tl!("Page setup dialog is not available on this system.")
                    };
                    let page_setup = ui
                        .add_enabled(d.printer.is_some() && !browser && spool::HAS_PRINTER_PREFERENCES, egui::Button::new(tl!("Page Setup…")))
                        .on_hover_text(page_setup_tip);
                    if page_setup.clicked()
                        && let Some(p) = d.printer.clone()
                    {
                        d.driver_error = None;
                        #[cfg(windows)]
                        let parent = winsafe::HWND::GetActiveWindow().map(|h| h.ptr() as isize);
                        #[cfg(not(windows))]
                        let parent = None;
                        match spool::show_printer_properties(&p, parent) {
                            Ok(Some((name, size))) => {
                                d.apply_driver_paper(name, size);
                            }
                            Ok(None) => {}
                            Err(e) => d.driver_error = Some(e.to_string()),
                        }
                    }
                } });
                if paper_clicked || d.paper != before {
                    d.paper_overridden = true;
                }
                // Label stock gets the label layout (cut, turned upright, fitted).
                if paper_clicked && d.paper != before && d.paper == print::LABEL_PAPER && d.which != Which::Area {
                    d.paper_before_label = Some(before);
                    d.handling = Handling::Label;
                    d.sheet = 0;
                }
                ui.end_row();
                if d.custom_new.is_some() {
                    ui.label("");
                    custom_paper_row(ui, d, t);
                    ui.end_row();
                }
            });
        // Windows says which drivers can't print two-sided as they're asked; they keep their
        // own setting, even when Two-sided is Off, and for a booklet's both sides.
        if d.printer_two_sided() == Some(false) {
            ui.label(
                egui::RichText::new(tl!(
                    "This printer's driver doesn't take two-sided settings from other programs, so its own setting applies. Change it in Properties…"
                ))
                .small()
                .color(t.text_muted),
            );
        }
        if d.printer.as_deref() == Some(crate::web_print::BROWSER_PRINTER) {
            ui.label(
                egui::RichText::new(tl!("Copies, two-sided printing and colour are chosen in the browser's print dialog."))
                    .small()
                    .color(t.text_muted),
            );
        }
        if let Some(e) = &d.driver_error {
            ui.label(
                egui::RichText::new(crate::i18n::fmt(tl!("Couldn't open the printer's preferences: {e}"), &[("e", e)])).small().color(t.text_muted),
            );
        }
        if d.show_driver_options {
            if d.driver_options.is_none() && d.driver_options_loading.is_some() {
                ui.label(egui::RichText::new(tl!("Reading the printer's settings…")).small().color(t.text_muted));
            } else {
                driver_options_panel(ui, d, t);
            }
        }

        ui.separator();
        section(ui, t, "files", if fr { "Pages à imprimer" } else { tl!("Pages to Print") });
        ui.horizontal_wrapped(|ui| {
            for (choice, label) in [
                (Which::All, if fr { "Toutes" } else { tl!("All") }),
                (Which::Current, if fr { "Page actuelle" } else { tl!("Current page") }),
                (Which::Range, if fr { "Plage" } else { tl!("Pages") }),
            ] {
                if ui.add(egui::Button::new(label).selected(d.which == choice).corner_radius(6.).min_size(vec2(78., 31.))).clicked() {
                    d.which = choice;
                    d.sheet = 0;
                }
            }
            let r =
                ui.add(crate::widgets::line(&mut d.range).hint_text(format!("1-{}", sizes.len())).desired_width(100.)).accessible_name(tl!("Pages"));
            if r.gained_focus() || r.changed() {
                d.which = Which::Range;
                d.sheet = 0;
            }
        });
        // Offered only when an area was chosen with Snapshot (its menu's Print area…).
        if let Some((page, a)) = d.area {
            let label = crate::i18n::fmt(
                tl!("Selected area (page {page}, {size})"),
                &[("page", &(page + 1).to_string()), ("size", &d.units.size(a[2] - a[0], a[3] - a[1]))],
            );
            if widgets::radio_value(ui, &mut d.which, Which::Area, label).clicked() {
                // Leaving Label this way gives back the paper it replaced, as its tabs do.
                d.set_handling(Handling::Size);
            }
        }
        // Offered only when pages were picked before the dialog opened.
        if !d.selected.is_empty() {
            let label = format!("{} ({})", tl!("Selected pages"), d.selected.len());
            widgets::radio_value(ui, &mut d.which, Which::Selected, label);
        }

        ui.separator();
        section(ui, t, "layers", if fr { "Mise en page" } else { tl!("Layout") });
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 4. * ui.spacing().item_spacing.x) / 5.;
            for (h, label) in [
                (Handling::Size, if fr { "Simple" } else { tl!("Size") }),
                (Handling::Multiple, if fr { "Multiple" } else { tl!("Multiple") }),
                (Handling::Booklet, tl!("Booklet")),
                (Handling::Poster, tl!("Poster")),
                (Handling::Label, tl!("Label")),
            ] {
                let offered = d.which != Which::Area || h == Handling::Size;
                if ui.add_enabled_ui(offered, |ui| layout_choice(ui, t, h, label, d.handling == h, w)).inner {
                    d.set_handling(h);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tl!("Orientation:"));
            for (o, label) in [(Orientation::Auto, "Auto"), (Orientation::Portrait, tl!("Portrait")), (Orientation::Landscape, tl!("Landscape"))] {
                if ui.add(egui::Button::new(label).selected(d.orientation == o).min_size(vec2(84., 30.)).corner_radius(6.)).clicked() {
                    d.orientation = o;
                }
            }
        });
        match d.handling {
            Handling::Size => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(if fr { "Échelle" } else { tl!("Scale") });
                    let custom = SizeMode::Custom(d.custom_scale);
                    if matches!(d.size, SizeMode::Custom(_)) {
                        d.size = custom;
                    }
                    combo(
                        ui,
                        "scale-mode",
                        tl!("Scale"),
                        &mut d.size,
                        &[
                            (SizeMode::Optimized(None), if fr { "Optimisé pour votre imprimante" } else { "Optimize for printer" }),
                            (SizeMode::Fit, if fr { "Ajuster à la feuille" } else { tl!("Fit") }),
                            (SizeMode::Actual, tl!("Actual size")),
                            (SizeMode::Shrink, tl!("Shrink oversized pages")),
                            (custom, tl!("Custom scale")),
                        ],
                        280.,
                    );
                    if matches!(d.size, SizeMode::Custom(_)) {
                        ui.add(egui::DragValue::new(&mut d.custom_scale).range(CUSTOM_SCALE).suffix(" %")).accessible_name(tl!("Custom scale"));
                    }
                });
            }
            Handling::Label => {
                ui.add(widgets::checkbox(&mut d.label_flip, tl!("Turn upside down (180°)")));
                ui.label(
                    egui::RichText::new(tl!(
                        "Cuts each page to its printed area, turns it upright and fits it to the sheet without stretching. One label per sheet."
                    ))
                    .small()
                    .color(t.text_muted),
                );
            }
            Handling::Poster => {
                ui.horizontal(|ui| {
                    let scale_label = ui.label(tl!("Tile scale:"));
                    ui.add(egui::DragValue::new(&mut d.poster_scale).range(10.0..=1000.0).suffix(" %")).labelled_by(scale_label.id);
                    let overlap_label = ui.label(tl!("Overlap:"));
                    ui.add(egui::DragValue::new(&mut d.overlap).range(0.0..=144.0).suffix(" pt")).labelled_by(overlap_label.id);
                    ui.add(widgets::checkbox(&mut d.cut_marks, tl!("Cut marks")));
                });
            }
            Handling::Multiple => {
                let page_order = |ui: &mut egui::Ui, order: &mut PageOrder| {
                    ui.label(tl!("Page order:"));
                    combo(
                        ui,
                        "order",
                        tl!("Page order:"),
                        order,
                        &[
                            (PageOrder::Horizontal, tl!("Horizontal")),
                            (PageOrder::HorizontalReversed, tl!("Horizontal reversed")),
                            (PageOrder::Vertical, tl!("Vertical")),
                            (PageOrder::VerticalReversed, tl!("Vertical reversed")),
                            (PageOrder::CutStack, tl!("Cut and stack")),
                        ],
                        150.0,
                    );
                };
                ui.horizontal(|ui| {
                    ui.label(tl!("Pages per sheet:"));
                    // `None` is Custom: columns by rows, typed in.
                    let mut per_sheet = (!d.custom_grid).then_some(d.per_sheet);
                    combo(
                        ui,
                        "per-sheet",
                        tl!("Pages per sheet:"),
                        &mut per_sheet,
                        &[(Some(2), "2"), (Some(4), "4"), (Some(6), "6"), (Some(9), "9"), (Some(16), "16"), (None, tl!("Custom"))],
                        70.0,
                    );
                    d.custom_grid = per_sheet.is_none();
                    if let Some(n) = per_sheet {
                        d.per_sheet = n;
                        page_order(ui, &mut d.order);
                    } else {
                        let max = print::MAX_GRID;
                        ui.add(egui::DragValue::new(&mut d.cols).range(1..=max)).accessible_name(tl!("Columns"));
                        ui.label(tl!("by"));
                        ui.add(egui::DragValue::new(&mut d.rows).range(1..=max)).accessible_name(tl!("Rows"));
                    }
                });
                if d.custom_grid {
                    // The grid's fields take the room the page order had.
                    ui.horizontal(|ui| page_order(ui, &mut d.order));
                }
                ui.horizontal(|ui| {
                    ui.add(widgets::checkbox(&mut d.border, tl!("Print page border")));
                    ui.add(widgets::checkbox(&mut d.auto_rotate, tl!("Auto-rotate pages")));
                });
                if d.order == PageOrder::CutStack {
                    ui.label(tl!(
                        "Print single-sided. Keep the sheets in order, cut at the marks, then stack the piles left to right, top to bottom."
                    ));
                }
            }
            Handling::Booklet => {
                ui.horizontal(|ui| {
                        ui.label(tl!("Booklet subset:"));
                        combo(
                            ui,
                            "booklet",
                            tl!("Booklet subset:"),
                            &mut d.booklet_subset,
                            &[
                                (BookletSubset::BothSides, tl!("Both sides")),
                                (BookletSubset::FrontOnly, tl!("Front side only")),
                                (BookletSubset::BackOnly, tl!("Back side only")),
                            ],
                            130.0,
                        );
                        ui.label(tl!("Binding:"));
                        combo(ui, "binding", tl!("Binding:"), &mut d.binding, &[(Binding::Left, tl!("Left")), (Binding::Right, tl!("Right"))], 80.0);
                        let creep_label = ui.label(tl!("Creep:"));
                        ui.add(egui::DragValue::new(&mut d.creep).range(0.0..=print::MAX_CREEP).speed(0.05).suffix(" pt"))
                            .labelled_by(creep_label.id)
                            .on_hover_text(tl!("Moves each sheet's pages toward the fold by this much more than the sheet outside it, so the margins match once the booklet is folded and trimmed."));
                    });
            }
        }

        if d.handling == Handling::Size && matches!(d.size, SizeMode::Optimized(_)) {
            let tip = if d.papers_loading() {
                if fr { "Lecture des marges de l’imprimante…" } else { "Reading printer margins…" }.to_owned()
            } else if let Some([l, b, r, t]) = d.printable_area() {
                let mm = |x: f64| format!("{:.1}", x * 25.4 / 72.);
                let (a, c) = if sheets.get(d.sheet).is_some_and(|s| s.size.0 > s.size.1) { (t - b, r - l) } else { (r - l, t - b) };
                if fr {
                    format!("Zone imprimable du pilote  ·  {} × {} mm", mm(a).replace('.', ","), mm(c).replace('.', ","))
                } else {
                    format!("Driver printable area  ·  {} × {} mm", mm(a), mm(c))
                }
            } else {
                if fr { "Marges indisponibles. « Ajuster à la feuille » sera utilisé." } else { "Printer margins unavailable. Using Fit." }.to_owned()
            };
            ui.label(egui::RichText::new(tip).size(12.).color(t.text_muted));
        } else if fr && d.handling == Handling::Size && d.printer.is_some() {
            let tip = match d.size {
                SizeMode::Fit | SizeMode::Optimized(_) => "La page entière tient dans les marges prévues par PDFcraft.",
                SizeMode::Actual => "Taille réelle à 100 %. Les éléments proches des bords peuvent être coupés.",
                SizeMode::Shrink => "Seules les pages qui dépassent la zone imprimable sont réduites.",
                SizeMode::Custom(_) => "Vérifiez que le contenu reste dans les marges de votre imprimante.",
            };
            ui.label(egui::RichText::new(tip).size(12.).color(t.text_muted));
        }

        // Use the sheet currently on display, including custom ranges.
        if d.handling == Handling::Size
            && d.which != Which::Area
            && let Some(page) = sheets.get(d.sheet).and_then(|s| s.placed.first()).map(|p| p.page)
            && let Some(&size) = sizes.get(page)
            && let Some(paper) = d.matching_paper(size)
            && paper != d.paper
            && !d.papers_loading()
        {
            let name = tl!(&d.paper_name_at(paper)).to_string();
            egui::Frame::new().fill(t.accent_soft).inner_margin(10.).corner_radius(8.).show(ui, |ui| {
                ui.set_width((right - 36.).max(200.));
                ui.horizontal_wrapped(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(18., 22.), egui::Sense::hover());
                    crate::icons::paint(ui, r, "file-text", 17., t.accent);
                    ui.label(if fr { format!("Format du PDF  ·  {name}") } else { format!("PDF  ·  {name}") });
                    let action = if fr { format!("Utiliser le format {name}") } else { format!("{} {name}", tl!("Paper:")) };
                    if ui.button(action).clicked() {
                        d.paper = paper;
                        d.paper_overridden = true;
                        d.paper_before_label = None;
                    }
                });
            });
        }
        ui.separator();
        egui::CollapsingHeader::new(egui::RichText::new(if fr {"Options avancées"}else{tl!("Advanced")}).font(theme::semibold(14.)))
        .id_salt("print-advanced").default_open(d.as_image || d.reverse || d.subset!=Subset::All).show(ui,|ui|{
            if let Some(&source) = sizes.get(d.current_page) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(crate::i18n::fmt(tl!("PDF page: {size}"), &[("size", &d.units.size(source.0, source.1))]));
                    let matched = d.matching_paper(source);
                    if ui.add_enabled(matched.is_some(), egui::Button::new(tl!("Match page at 100%"))).clicked()
                        && let Some(paper) = matched
                    {
                        d.paper = paper;
                        d.paper_overridden = true;
                        // A paper picked outright: nothing for leaving Label to give back.
                        d.paper_before_label = None;
                        d.handling = Handling::Size;
                        d.size = SizeMode::Actual;
                        d.orientation = Orientation::Auto;
                        d.sheet = 0;
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(tl!("More options:"));
                combo(
                    ui,
                    "subset",
                    tl!("More options:"),
                    &mut d.subset,
                    &[(Subset::All, tl!("All pages in range")), (Subset::Odd, tl!("Odd pages only")), (Subset::Even, tl!("Even pages only"))],
                    150.0,
                );
                ui.add(widgets::checkbox(&mut d.reverse, tl!("Reverse pages")));
            });
            ui.add_space(6.0);
            widgets::section_title(ui, tl!("Comments & Forms"));
            combo(
                ui,
                "content",
                tl!("Comments & Forms"),
                &mut d.content,
                &[
                    (Content::Document, tl!("Document")),
                    (Content::DocumentAndMarkups, tl!("Document and markups")),
                    (Content::DocumentAndStamps, tl!("Document and stamps")),
                    (Content::FormFieldsOnly, tl!("Form fields only")),
                ],
                220.0,
            );
                    ui.horizontal(|ui| {
                        ui.add(widgets::checkbox(&mut d.as_image, tl!("Print as image")));
                        ui.add_enabled_ui(d.as_image, |ui| {
                            ui.label(tl!("Resolution:"));
                            let mut dpi = d.dpi.round() as u32;
                            combo(ui, "print-dpi", tl!("Resolution:"), &mut dpi, &[(150, "150 dpi"), (300, "300 dpi"), (600, "600 dpi")], 100.0);
                            d.dpi = f64::from(dpi);
                        });
                    });
                    ui.label(
                        egui::RichText::new(tl!(
                            "Use it when a printer skips text, shading or transparency. The print is no longer searchable text; with Print in grayscale, the pictures are grey."
                        ))
                        .small()
                        .color(t.text_muted),
                    );
                });
    };
    let scroll = egui::ScrollArea::vertical().id_salt("print-options").max_height(height).min_scrolled_height(height).auto_shrink([false, false]);
    if compact {
        scroll.show(ui, |ui| {
            ui.vertical(|ui| preview(ui, d));
            controls(ui, d);
        });
    } else {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| preview(ui, d));
            ui.add_space((26. - 2. * ui.spacing().item_spacing.x).max(0.));
            ui.vertical(|ui| {
                ui.set_width(right);
                scroll.show(ui, |ui| controls(ui, d));
            });
        });
    }
    ui.add_space(5.);
    ui.separator();
    ui.add_space(6.);
    let (mut go, mut cancel) = (false, false);
    ui.allocate_ui_with_layout(vec2(width, 32.), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let looking = still_looking(d);
        let waiting_paper = d.papers_loading();
        let label = if d.printer.is_some() || looking { tl!("Print") } else { tl!("Save as PDF") };
        if ui
            .add_enabled_ui(settings.is_ok() && !sheets.is_empty() && !looking && !waiting_paper, |ui| widgets::pill_button(ui, label, true))
            .inner
            .clicked()
        {
            go = true;
        }
        if widgets::pill_button(ui, tl!("Cancel"), false).clicked() {
            cancel = true;
        }

        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            if !sheets.is_empty() {
                let count = sheets.len();
                let copies = if d.printer.is_some() && d.printer.as_deref() != Some(crate::web_print::BROWSER_PRINTER) { d.copies } else { 1 };
                let summary = if fr {
                    let pages = if d.handling == Handling::Size { "page" } else { "face" };
                    format!("{count} {pages}{}   ·   {copies} exemplaire{}", if count > 1 { "s" } else { "" }, if copies > 1 { "s" } else { "" })
                } else {
                    format!("{} × {copies}", tl!("Copies"))
                };
                ui.label(egui::RichText::new(summary).color(t.text_muted));
            }
        });
    });
    (go, cancel)
}

/// The row that adds a custom paper: name, width and height in the preferences' unit.
fn custom_paper_row(ui: &mut egui::Ui, d: &mut PrintDraft, t: &Tokens) {
    let unit = d.units;
    let Some((name, width, height)) = d.custom_new.as_mut() else { return };
    let side = |s: &str| s.trim().replace(',', ".").parse::<f64>().ok().map(|v| v / unit.per_point());
    let paper = match (side(width), side(height)) {
        (Some(w), Some(h)) => crate::print_paper::CustomPaper::new(name, w, h),
        _ => None,
    };
    let (mut add, mut cancel) = (false, false);
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(name).hint_text(tl!("Name")).desired_width(110.0)).accessible_name(tl!("Name"));
        ui.add(egui::TextEdit::singleline(width).hint_text(tl!("Width")).desired_width(52.0)).accessible_name(tl!("Width"));
        ui.label("×");
        ui.add(egui::TextEdit::singleline(height).hint_text(tl!("Height")).desired_width(52.0)).accessible_name(tl!("Height"));
        ui.label(egui::RichText::new(unit.label()).color(t.text_muted));
        add = ui.add_enabled(paper.is_some(), egui::Button::new(tl!("Add"))).clicked();
        cancel = ui.button(tl!("Cancel")).clicked();
    });
    if add && let Some(paper) = paper {
        d.add_custom_paper(paper);
        d.custom_new = None;
    } else if cancel {
        d.custom_new = None;
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::i18n::Lang;
    use crate::{Dialog, PdfCraftApp};

    /// The row the settings column really gives the header: `body` sets it to 470 px, less the
    /// frame's 10 px margins.
    const PANEL_ROW: f32 = 450.0;

    /// One frame of the header at `width`, drawn in the app's own fonts; with `hover`, the pointer
    /// is parked on the title and the frames after the first are run so that a tooltip can come up.
    /// Returns the title's rectangle (none when the title was left out), the reset button's, and
    /// whether a tooltip layer is open.
    fn header_frame(lang: &str, width: f32, hover: bool) -> (Option<egui::Rect>, egui::Rect, bool) {
        crate::i18n::set_current(Lang::from_code(lang).expect("a catalogued language"));
        let ctx = egui::Context::default();
        ctx.set_fonts(theme::font_definitions());
        // Without this the tooltip would need half a second of frames to show.
        ctx.all_styles_mut(|style| style.interaction.tooltip_delay = 0.0);
        let row = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 400.0));
        let pointer = std::cell::Cell::new(None);
        let seen = std::cell::Cell::new((None, egui::Rect::NOTHING));
        for _ in 0..3 {
            let mut input = egui::RawInput { screen_rect: Some(row), ..Default::default() };
            if let Some(at) = hover.then(|| pointer.get()).flatten() {
                input.events.push(egui::Event::PointerMoved(at));
            }
            let mut output = ctx.run_ui(input, |ui| {
                let mut show = true;
                let (title, reset) = driver_options_header(ui, &mut show, true);
                let title = title.map(|title| title.rect);
                pointer.set(title.map(|title| title.center()));
                seen.set((title, reset.rect));
            });
            // Nothing draws the frame, but epaint's deltas must be taken anyway.
            output.textures_delta.clear();
        }
        let tooltip = ctx.memory(|memory| memory.areas().visible_layer_ids().iter().any(|layer| layer.order == egui::Order::Tooltip));
        crate::i18n::set_current(Lang::EN);
        let (title, reset) = seen.get();
        (title, reset, tooltip)
    }

    fn header_at(lang: &str, width: f32) -> (Option<egui::Rect>, egui::Rect) {
        let (title, reset, _) = header_frame(lang, width, false);
        (title, reset)
    }

    /// #5545: in a long locale the reset label is wider than the row, and it used to be painted
    /// over the title. Every catalogued language is checked at the row the panel really gives the
    /// header, so the longest translation of "Reset to printer defaults" is covered by the run
    /// rather than by a guess at which locale is the worst one.
    #[test]
    fn the_reset_button_never_covers_the_title_in_any_language() {
        if !crate::i18n::needs_catalogs() {
            return;
        }
        for lang in Lang::all() {
            let (title, reset) = header_at(lang.code(), PANEL_ROW);
            assert!(
                title.is_none_or(|title| !title.intersects(reset)),
                "{} at {PANEL_ROW}px: the title {title:?} is drawn on top of the reset button {reset:?}",
                lang.code()
            );
            assert!(reset.right() <= PANEL_ROW, "{}: the reset button {reset:?} runs out of the row", lang.code());
        }
    }

    /// A row narrower than the buttons plus one ellipsis cannot be cut any further: the title is
    /// left out instead of being painted back over the buttons. Bulgarian, Ukrainian and Spanish
    /// are the catalogs that get there first, at the row's own width.
    #[test]
    fn a_row_without_room_for_a_title_leaves_it_out() {
        if !crate::i18n::needs_catalogs() {
            return;
        }
        for width in [449.0, 440.0, 400.0, 300.0] {
            for lang in ["bg", "uk", "es", "it", "en"] {
                let (title, reset) = header_at(lang, width);
                assert!(
                    title.is_none_or(|title| !title.intersects(reset)),
                    "{lang} at {width}px: the title {title:?} is drawn on top of the reset button {reset:?}"
                );
            }
        }
        let (title, reset) = header_at("bg", 440.0);
        assert!(title.is_none(), "the title is dropped, not squeezed to a sliver: {:?} next to {reset:?}", title);
    }

    /// The title is what gives way: it truncates in a narrow row while the buttons keep their
    /// size, and a wide row keeps it whole instead of cutting it for nothing.
    #[test]
    fn the_title_truncates_and_leaves_the_buttons_whole() {
        let (wide_title, wide_reset) = header_at("en", 620.0);
        let (narrow_title, narrow_reset) = header_at("en", 300.0);
        let (wide_title, narrow_title) = (wide_title.expect("the wide row keeps the title"), narrow_title.expect("the narrow row keeps a title"));
        assert!(narrow_title.width() < wide_title.width(), "the title shrinks in a narrow row");
        assert_eq!(narrow_reset.width(), wide_reset.width(), "the buttons keep their size");
        assert!(narrow_reset.right() <= 301.0, "the reset button stays inside the row");
    }

    /// The cut title stays reachable: hovering it shows the full string in a tooltip (egui's
    /// `Label` does that by itself when it elides), and a title that fits whole shows none.
    #[test]
    fn the_truncated_title_is_reachable_through_a_tooltip() {
        if !crate::i18n::needs_catalogs() {
            return;
        }
        let (whole, _, _) = header_frame("it", 620.0, false);
        let whole = whole.expect("a wide row keeps the title");
        let (cut, _, tooltip) = header_frame("it", PANEL_ROW, true);
        let cut = cut.expect("the Italian title is elided, not dropped");
        assert!(cut.width() < whole.width(), "the Italian title is cut at {PANEL_ROW}px: {} of {}", cut.width(), whole.width());
        assert!(tooltip, "hovering the elided title opens a tooltip with the full string");
        let (_, _, tooltip) = header_frame("en", 620.0, true);
        assert!(!tooltip, "a title that fits whole needs no tooltip");
    }

    /// #4252, #5317: on a short screen the settings+preview area used to grow past
    /// both the top and bottom of the screen (centered modals overflow both edges equally),
    /// taking the Cancel button with it. It must now stay reachable, scrolling instead.
    #[test]
    fn the_print_dialog_keeps_its_buttons_within_a_short_screen() {
        let screen = egui::vec2(1000.0, 480.0); // shorter than the settings+preview column alone
        let mut h = Harness::builder().with_size(screen).build_eframe(|_cc| {
            let mut app = PdfCraftApp::new();
            app.set_option("language", "en").unwrap();
            let bytes = app.session.create_blank(612.0, 792.0, 1).unwrap();
            app.open_bytes("one-page.pdf", None, bytes.as_ref().clone()).unwrap();
            app.dialog = Some(Dialog::Print);
            app
        });
        h.run_steps(4);

        let cancel = h.get_by_label("Cancel").rect();
        assert!(cancel.min.y >= 0.0 && cancel.max.y <= screen.y, "Cancel must stay within the {}×{} screen, got {cancel:?}", screen.x, screen.y);
    }
}
