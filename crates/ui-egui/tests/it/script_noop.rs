//! A script button applies a text rise and a smaller size to any selected character, keeping the
//! original characters in the page's text.
use crate::support::AppHarness as _;
use egui_kittest::{Harness, kittest::Queryable};

fn hidden_text() -> Vec<u8> {
    let body = "BT /F1 24 Tf 3 Tr 40 150 Td (QQQ) Tj ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

#[test]
fn script_buttons_apply_rise_and_keep_the_original_text() {
    for button in ["Superscript", "Subscript"] {
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            {
                let mut app = crate::control::new_app();
                app.set_option(&egui::Context::default(), "language", "en").unwrap();
                app.open_bytes(&egui::Context::default(), "hidden.pdf", None, hidden_text()).unwrap();
                app
            }
        });
        h.run_steps(4);
        assert!(h.execute("edit.edit_text"));
        h.run_steps(3);
        let id = h.state().views[0].id;
        let block = h.state().session.get(id).unwrap().text_blocks(0).remove(0);
        assert_eq!(block.text, "QQQ");
        let page = h.state().views[0].page_screen_rect(0).unwrap();
        let x = (block.rect[0] + block.rect[2]) as f32 / 2.0;
        let y = (block.rect[1] + block.rect[3]) as f32 / 2.0;
        let at = egui::pos2(page.left() + x / 300.0 * page.width(), page.top() + (300.0 - y) / 300.0 * page.height());
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        h.drop_at(at);
        h.run_steps(3);
        // Select the second character the way a person does: Home, one step right, Shift+Right.
        h.key_press(egui::Key::Home);
        h.run_steps(1);
        h.key_press(egui::Key::ArrowRight);
        h.run_steps(1);
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowRight);
        h.run_steps(1);
        let before = h.state().session.get(id).unwrap().bytes.clone();
        assert!(h.state().session.get(id).unwrap().can_undo().is_none());
        h.get_by_label(button).click();
        h.run_steps(4);
        let doc = h.state().session.get(id).unwrap();
        assert!(doc.can_undo().is_some(), "{button} applies an edit");
        assert_ne!(doc.bytes.as_ref(), before.as_ref(), "{button} writes the rise and the smaller size");
        assert_eq!(doc.text_blocks(0)[0].text, "QQQ", "{button} keeps the original characters in the text");
        let saved = h.state_mut().session.save_bytes(id).unwrap();
        let mut reopened = crate::control::new_app();
        reopened.open_bytes(&egui::Context::default(), "reopened.pdf", None, saved.as_ref().clone()).unwrap();
        assert_eq!(reopened.session.get(reopened.views[0].id).unwrap().text_blocks(0)[0].text, "QQQ", "the saved file keeps the original characters");
    }
}
