# Theme files and layout presets

PiDF's interface can be changed with two kinds of plain data file:

- **Theme files** recolour the interface over the built-in Light or Dark theme.
- **Layout presets** keep a named set of layout settings to apply in one step.

Both are TOML, versioned, and data only. No field holds a path, a URL, a command or code, and
PiDF never fetches anything for them. The rules for both live in
`crates/ui-common` (`pidf-ui-common`), which the desktop app and the automation tools share.

A theme file is drawn over the built-in Light or Dark theme named by its `base`. Choosing System,
Light or Dark in Preferences ▸ Appearance goes back to the built-in theme. Neither kind of file
changes the reading colours of documents: theme files change PiDF's own interface colours,
presets only its layout.

## Theme files (format 1)

```toml
version = 1             # required
name = "Night owl"      # required: 1-64 characters on one line
base = "dark"           # required: "light" or "dark"
radius = 4              # optional: corner radius, a whole number of points from 0 to 12

[colors]                # optional: any of the colours below, each "#RRGGBB"
panel = "#1E2230"
accent = "#4B8BF5"
page_shadow = "#00000078"   # the only colour that may add alpha: "#RRGGBBAA"
```

| Colour | Used for |
|---|---|
| `titlebar` | title and tab strip |
| `chrome` | mode bar and toolbars |
| `panel` | panels and dialogs |
| `pasteboard` | document area behind the pages |
| `card` | cards and raised surfaces |
| `border` | borders of controls |
| `divider` | lines between sections |
| `text` | body text |
| `text_muted` | secondary text |
| `text_faint` | hints and captions |
| `icon` | toolbar icons |
| `hover` | surface under the pointer |
| `pressed` | surface being pressed |
| `selected` | selected rows and items |
| `accent` | primary buttons and focus |
| `accent_text` | links and accent-coloured text |
| `accent_soft` | soft accent backgrounds |
| `field` | text fields |
| `badge_new` | the New badge |
| `page_shadow` | shadow around pages |

A colour left out keeps the base theme's. Preferences ▸ Appearance ▸ Export current theme writes
every colour of the theme in use, as a starting point.

### What is refused

The whole file is refused, and the theme drawn before stays, when any of these is true. The
problems are reported at once, each with its field, the first 20 of them and then a count.

- The file is larger than 16 KiB.
- It isn't UTF-8.
- It has brackets nested more than 8 deep.
- It isn't valid TOML.
- It has an unknown field or colour name. The message lists the allowed ones.
- `version` is missing or isn't 1. A newer version says so.
- The name is empty, longer than 64 characters, or has control or bidirectional-override
  characters.
- `base` isn't `light` or `dark`.
- `radius` isn't a whole number from 0 to 12.
- A colour is written any other way than `#RRGGBB`. That excludes names, `rgb()`, three digits
  and spaces.

### Readability

After the overrides are applied, these must hold. The ratios are WCAG 2 contrast.

| Colour | On | At least |
|---|---|---|
| `text` | `chrome`, `panel`, `card`, `pasteboard`, `titlebar`, `field`, `hover`, `pressed`, `selected`, `accent_soft` | 4.5:1 |
| `text_muted` | `chrome`, `panel`, `card`, `pasteboard`, `selected` | 4.5:1 |
| `text_faint` | `chrome`, `panel`, `card`, `pasteboard` | 4.5:1 |
| `accent_text` | `chrome`, `panel`, `card` | 4.5:1 |
| `accent_text` | `selected`, `accent_soft` | 3:1 |
| `icon` | `chrome`, `panel`, `card`, `titlebar`, `accent_soft` | 3:1 |
| white button labels | `accent` | 3:1 |

Both built-in themes meet every rule unchanged.

A colour that falls short is moved toward black or white in sixteenth steps, by the least that
makes it read on every surface it is drawn on. For the white button label, the `accent` is
darkened instead. Backgrounds are never changed.

Each change is reported as a correction: the colour, the surface, the ratio before and the new
value. You see it in the app's notice, in Preferences, in `ui.state.theme_file.corrections` and
in the tools' results.

If no such shade exists, the theme is refused. For example, text drawn on both a black chrome
and a white panel can't reach 4.5:1 on both at once.

Among these pairs, low contrast is never drawn silently. Colours drawn outside the tokens
(about 140: document colours, some previews) don't follow a theme file and aren't checked.

### In the app

- **Choosing a file.** Use Preferences ▸ Appearance ▸ Theme file ▸ Choose theme file…, the
  launch option `--theme-file <file>`, or `ui.set` `theme-file` on the control channel. The file
  is drawn at once. A file that doesn't load is refused with the reason, and nothing changes.
- **Live edits.** The chosen file is checked every half second, by its size and modification
  time. A good edit is drawn. A broken edit is refused with a notice, and the last good version
  stays drawn.
- **Saved by path.** The file's path is saved in `app.ron`. If the file doesn't load at the next
  start, the built-in theme is drawn, and the error is shown in Preferences and
  `ui.state.theme_file` until the file is fixed.
- **Going back.** Choosing System, Light or Dark (toolbar, View, Preferences) goes back to the
  built-in theme. So does `ui.set theme-file ""`.
- **Web version.** Theme files aren't available there.

## Layout presets (format 1)

```toml
version = 1
name = "Reading, tools on the right"

[settings]
tools-side = "right"
panel = "bookmarks"
text-size = 110
default-zoom = "fit-width"
default-page-gaps = false
```

The settings are a closed list. Each is the app's `ui.set` key, with a value `ui.set` accepts.
Values may be text, whole numbers or true/false; true/false is for the on/off settings.

| Setting | Values |
|---|---|
| `tools-side`, `rail-side` | `left`, `right` |
| `left` (Tools pane) | `open`, `closed` |
| `panel` | `comments`, `bookmarks`, `pages`, `fields`, `layers`, `attachments`, `signatures`, `accessibility`, `tags`, `search`, `compare`, `none` |
| `tools-width`, `side-width` | 100–1000 points, kept within what the pane allows |
| `ui-scale` | `auto` or 50–300 (percent) |
| `text-size` | 90, 100, 110, 120, 130 |
| `default-layout` | `single`, `continuous`, `two-up`, `two-page` |
| `default-zoom` | `fit-width`, `fit-page`, or 8–6400 (percent) |
| `default-continuous`, `default-page-gaps`, `always-default-view` | `on`/`off` (or true/false) |

`default-mode` is retired: documents always open in Read. A preset that still holds it loads,
and the setting is ignored; saving a preset no longer writes it.

The open document's own page, zoom and layout are not among the settings. Applying a preset
never changes an open document or how it is shown (fit, layout, page); the `default-*` settings
apply to documents opened later. A page fitted to the width refits when a preset opens, closes
or resizes a pane beside it, as it does when you drag the pane yourself.

A preset file is at most 8 KiB. A folder lists at most 64 presets.

### In the app

- **Saving and applying.** Preferences ▸ Appearance ▸ Layout presets saves the current layout
  under a name, in `<settings folder>/presets/`. It lists the saved presets with Apply and
  Export…, and imports a preset after checking it.
- **One step.** Applying a preset is one step. If any setting is refused, the layout goes back to
  what it was.
- **Undo.** Undo *name* (also the command `view.layout_preset.undo`) puts back the settings the
  last preset holds, as they were before it. Settings the preset doesn't hold keep their current
  values, and settings it holds that were changed by hand afterwards go back too. There is one
  level of it, it isn't kept between runs, and it is separate from Edit ▸ Undo, which belongs to
  the document.
- **No overwriting.** Saving or importing never replaces a saved preset: a preset whose file
  name is taken is refused, and a different name is needed.
- **Control channel.** `ui.set` `preset` takes a preset file's path or a saved preset's name.
  `ui.state.layout` reports every preset setting's current value, and `ui.state.preset_undo`
  names the preset Undo would put back. A default zoom that fits the page height shows as
  `fit-height`, which presets don't offer, so that one value can't be saved in a preset.

## Headless: `pidf-cli run` and MCP

These tools work on files under `--root` (and the MCP automation roots), like every other tool:

- `ui_theme_get`
- `ui_theme_validate`
- `ui_theme_set`
- `ui_preset_save`
- `ui_preset_list`
- `ui_preset_apply`

They never reach a running app. To use a file there, go through the app's own opt-in control
channel:

```sh
pidf-cli run ui_theme_set path=night.toml name='Night owl' base=dark 'colors={"panel":"#1E2230"}' --root ~/themes
pidf-cli ui --control ctl.json set key=theme-file value=$HOME/themes/night.toml
```

If the app already draws a theme file, rewriting that file with `ui_theme_set ... overwrite=true`
updates the running app through its live reload.

`ui_preset_apply` only plans. It returns the `ui.set` steps a preset makes and, given `current`
(a running app's `ui.state.layout`), which settings would change. Applying is
`ui.set key=preset`.

`crates/automation/README.md` lists the arguments and results.
