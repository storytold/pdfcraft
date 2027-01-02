# PdfCraft themes

In Preferences → Appearance, choose a light theme and a dark theme, then Apply.
The toolbar still switches between Light, Dark and System. The document's own
colours and the Reading colours preference stay separate.

**Install PdfCraft presets** adds the missing presets to the Craft library immediately.
It leaves an existing theme with the same ID alone. Paper & Ink (`paper-ink`) is
a light theme. Atelier (`catppuccin`), Editorial (`solarized`), Heritage (`forest`),
Executive (`ocean`) and Sienna (`sunset`) are dark themes. See [NOTICE](../NOTICE)
for the palette credits. Installed presets are ordinary library entries. Clone one
before editing to keep its original colours.

## Local CLI

```sh
pdfcraft-cli run theme_list
pdfcraft-cli run theme_inspect id=ocean
pdfcraft-cli run theme_activate id=ocean
pdfcraft-cli run theme_create name="Night sky" base_theme_id=ocean palette='{"accent.indicator":"#62C8FA"}'
```

Use the returned ID for subsequent commands. Activation installs a missing preset
and sets only the supported PdfCraft slots. To see a dark theme while the OS is
light, switch PdfCraft to Dark. Other applications keep their own selections.

```sh
pdfcraft-cli run theme_clone id="$id" name="Working copy"
pdfcraft-cli run theme_update id="$id" palette='{"surface.panel":"#182839","text.normal":"#FAFAFA"}'
pdfcraft-cli run theme_rename id="$id" name="Midnight"
pdfcraft-cli run theme_export id="$id"
pdfcraft-cli run theme_import document="$document"
pdfcraft-cli run theme_delete id="$id"
```

For import, pass the `document` object from export as JSON. The Craft theme
format includes its schema version and variants. Inspection and edits return
contrast diagnostics. Palette keys are Craft colour roles, and values are
`#RRGGBB` or `#RRGGBBAA`. Edits use the PdfCraft scope. Built-ins are immutable.

The desktop app follows the shared library and the local CLI uses the same
store. Set `CRAFT_SUITE_DIR` to an absolute folder to isolate a library.
Portable and nightly desktop profiles use their own `themes` folder. To target
one, point the CLI at that folder. MCP and commands restricted with `--root`
use temporary libraries. Export before the session ends to keep a theme.
