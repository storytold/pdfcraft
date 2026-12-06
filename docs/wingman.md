# Wingman in PdfCraft

Enable **Preferences → General → Show Wingman pane** and select **Wingman** on the mode toolbar. Open a PDF to use page and editing tools.

From this app checkout, run `cargo build --release`. Cargo includes Wingman when `../craft-ai-integrations/integrations/wingman` is present; without it the same command builds the regular app. No feature flag, model server, or prebuilt Wingman binary is required to build.

The companion checkout contains this editor’s tool guide at `integrations/wingman/editors/pdfcraft/docs/wingman.md`.
