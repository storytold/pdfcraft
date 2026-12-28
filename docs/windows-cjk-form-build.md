# Windows build: CJK AcroForm appearances (pre-release)

This note is for **operators and automation agents** who need a **Windows** binary before the change
lands in an official release. There is no runtime patch for an installed MSI or portable zip: the fix
is compiled into the engine (see [development.md](development.md) for `CRAFT_FONTS_DIR`).

Related upstream work: [PR #11403](https://github.com/storytold/pdfcraft/pull/11403) (this branch);
may be consolidated into [PR #2466](https://github.com/storytold/pdfcraft/pull/2466).

## What it fixes

Chinese and other Han covered by the embedded **Hans** document face in **Helv / WinAnsi** form fields:
saved `/AP` streams use embedded **PCCj** Type3 glyphs when `CRAFT_FONTS` was present at **build**
time.

**Traditional Chinese:** appearances still use the embedded **Hans** face (for example LXGW WenKai
Lite from craft-fonts), not a separate **Hant** embed. Many Traditional code points work; glyphs
missing from that face still fail as before.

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
2. `pdfcraft-cli run form_fill` with `name` = `签名测试` (or `簽名測試臺灣`); saved PDF contains `/PCCj` and the field appearance is not `????`.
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

```powershell
cd pdfcraft
git checkout main
git pull
git apply --check docs\patches\cjk-form-field-appearances.patch
git apply docs\patches\cjk-form-field-appearances.patch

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
copy crates\ui-egui\tests\data\form.pdf C:\temp\form-test\
cd C:\temp\form-test
.\path\to\pdfcraft-cli.exe run form_fill doc=1 "values={\"name\":\"签名测试\"}" --root .
```

Inspect the saved PDF (strings or a viewer): `/PCCj` in the appearance, Han visible in the **name** field.

## Rollback

Restore the previous executables or reinstall the official package; or check out `main` and rebuild
without the patch.