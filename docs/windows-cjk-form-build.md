# Windows build: CJK AcroForm appearances (pre-release)

This note is for **operators and automation agents** who need a **Windows** binary before the change
lands in an official release. There is no runtime patch for an installed MSI or portable zip: the fix
is compiled into the engine (see [development.md](development.md) for `CRAFT_FONTS_DIR`).

Related upstream work: [PR #11403](https://github.com/storytold/pdfcraft/pull/11403) (this branch);
may be consolidated into [PR #2466](https://github.com/storytold/pdfcraft/pull/2466).

Local regression timings (1000 embeddable Han samples, 14 word lists): [cjk-form-field-benchmark.md](cjk-form-field-benchmark.md).

## What it fixes

When `CRAFT_FONTS` was present at **build** time, Chinese and other Han covered by the embedded
**Hans** document face draw with embedded **PCCj** Type3 glyphs instead of `?` in:

- **Helv / WinAnsi** plain **AcroForm text fields** (not comb cells) — saved field `/AP` streams.
- **FreeText** annotations — comment text boxes, **Fill & Sign** text and **dates** (localized
  weekday/month names such as Japanese `火曜日` when the format needs them), and related appearances.

**Traditional Chinese:** appearances still use the embedded **Hans** face (for example LXGW WenKai
Lite from craft-fonts), not a separate **Hant** embed. Many Traditional code points work; glyphs
missing from that face still fail as before.

## What this does not fix

This guide does **not** change every surface. Everything else is unchanged:

- **Comb** text fields and **password** fields (masked `*`; no `/PCCj` in comb layout).
- Builds **without** craft-fonts at compile time: FreeText Han still `?` + warning; non-WinAnsi
  **dates** are **refused** (not saved as `?`).
- With craft-fonts, **CJK and Thai** in FreeText and date marks draw when the embedded face has
  glyphs; **Latin letters outside WinAnsi** (e.g. Romanian `ț`, some Vietnamese weekdays) stay
  undrawable — use a numeric date format or WinAnsi month names.
- Page **Add text** (`page_add_text`) — still refused for characters outside the standard Latin faces.
- Live GUI typing before save — the window paints with UI/system fonts; acceptance is a **saved**
  PDF (`form_fill` or Save) whose field `/AP` contains `/PCCj`, not what you see while editing.

`CRAFT_FONTS_DIR` is read **at compile time** when building `pdfcraft-fonts` (see
[development.md](development.md)). Set it for the `cargo build` that produces both `pdfcraft-cli`
and `pdfcraft.exe`. Exporting it in one shell session does not re-embed faces into a binary that was
already built without it.

## Patch file

| Artifact | Path |
|----------|------|
| Git patch (same commit as this PR) | [docs/patches/cjk-form-field-appearances.patch](patches/cjk-form-field-appearances.patch) |

Equivalent downloads:

- `https://github.com/storytold/pdfcraft/pull/11403.patch` (updates with the PR)
- Full **code** diff vs `main` is checked into [patches/cjk-form-field-appearances.patch](patches/cjk-form-field-appearances.patch) (regenerate with `git diff main..HEAD -- crates/` before each release of this doc).

## Agent contract

**Goal:** `pdfcraft.exe` and optionally `pdfcraft-cli.exe` that pass the verification below.

**Acceptance (report with evidence):**

1. Release build with `CRAFT_FONTS_DIR` pointing at a [craft-fonts](https://github.com/storytold/craft-fonts) checkout **during** `cargo build`.
2. `pdfcraft-cli run --script ...` (`doc_open`, `form_fill`, `doc_save`; see Verification below) with `name` = `签名测试` (or `簽名測試臺灣`); saved PDF contains `/PCCj` and the field appearance is not `????`.
3. Deliverable paths stated (for example `target\release\pdfcraft.exe`).
4. If replacing an existing portable install, prior executables backed up first.

**Out of scope unless the operator expands it:** merging to `storytold/pdfcraft`, DLL drop-ins,
runtime-only `CRAFT_FONTS_DIR` on stock binaries, full [#2466](https://github.com/storytold/pdfcraft/pull/2466) (IBM Plex, Hant UI, render).

**Assumptions:** Rust **MSVC** toolchain (`x86_64-pc-windows-msvc`), Windows **x64** unless stated otherwise.

## Build procedures

### Checkout the PR branch

```powershell
git clone https://github.com/storytold/pdfcraft.git
cd pdfcraft
git fetch https://github.com/firaen22/pdfcraft fix/cjk-form-field-appearances
git checkout FETCH_HEAD

git clone https://github.com/storytold/craft-fonts.git C:\craft-fonts
$env:CRAFT_FONTS_DIR = "C:\craft-fonts"

cargo build --release -p pdfcraft -p pdfcraft-cli
```

### Apply the repository patch on `main`

The patch file lives on the PR branch, not on `main` until merge. Keep a copy **outside** the repo,
or extract it from the fetched PR revision, **before** you rely on a clean `main` tree:

```powershell
cd pdfcraft
git fetch https://github.com/firaen22/pdfcraft fix/cjk-form-field-appearances
cmd /c 'git show FETCH_HEAD:docs/patches/cjk-form-field-appearances.patch > "%TEMP%\cjk-form-field-appearances.patch"'

# If you already had the PR checked out: copy instead of git show
# Copy-Item docs\patches\cjk-form-field-appearances.patch $env:TEMP\cjk-form-field-appearances.patch

git checkout main
git pull
git apply --check $env:TEMP\cjk-form-field-appearances.patch
git apply $env:TEMP\cjk-form-field-appearances.patch

$env:CRAFT_FONTS_DIR = "C:\craft-fonts"
cargo build --release -p pdfcraft -p pdfcraft-cli
```

If `git apply` conflicts, use the PR branch checkout instead.

### MSI and portable zip

Requires WiX v5 and the Windows SDK (see `packaging/windows/package.ps1`):

```powershell
$env:CRAFT_FONTS_DIR = "C:\craft-fonts"
pwsh packaging/windows/package.ps1 -Arch x64
```

Outputs appear under `dist\release\`.

## Verification

```powershell
$work = Join-Path $env:TEMP "pdfcraft-cjk-form"
$cli = (Resolve-Path .\target\release\pdfcraft-cli.exe).Path
New-Item -ItemType Directory -Force $work | Out-Null
Copy-Item crates\ui-egui\tests\data\form.pdf (Join-Path $work form.pdf)
Push-Location $work

try {

$script = @'
[
  {"tool":"doc_open","args":{"path":"form.pdf"}},
  {"tool":"form_fill","args":{"doc":1,"values":{"name":"签名测试"}}},
  {"tool":"doc_save","args":{"doc":1,"path":"filled.pdf"}}
]
'@
[System.IO.File]::WriteAllText((Join-Path $work "fill.json"), $script, [System.Text.UTF8Encoding]::new($false))

& $cli run --script fill.json --root . --report
} finally {
    Pop-Location
}
```

Inspect `(Join-Path $work filled.pdf)` (strings or a viewer): `/PCCj` in the saved appearance, Han
visible in the **name** field. The report must show successful `doc_open`, `form_fill`, and
`doc_save` steps.

## Rollback

**Installed binaries:** restore the executables you backed up, or reinstall the official MSI/portable package.

**Source tree (patched `main` checkout):** `git checkout main` does **not** by itself undo a `git
apply` — the working tree still holds the patch until you reverse or discard it. To build stock
`main` again, use one of:

```powershell
# Reverse only this patch (when it applied cleanly and you have not committed on top)
git apply -R $env:TEMP\cjk-form-field-appearances.patch

# Or discard all local changes on main and match the remote tip
git fetch origin
git checkout main
git reset --hard origin/main

# Or build unpatched in a separate clean tree (leave the patched checkout as-is)
git worktree add ..\pdfcraft-stock origin/main
cd ..\pdfcraft-stock
cargo build --release -p pdfcraft -p pdfcraft-cli
```

If you committed the applied patch on a branch, switch away and use a clean `main` worktree or reset
that branch; reversing the patch file is only for an uncommitted apply on `main`.
