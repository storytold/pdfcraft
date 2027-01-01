# CJK Helv form-field benchmarks (PR #11403)

Recorded evidence for the pseudo-random Han sample test and related oracles. Not a continuous
CI gate; re-run locally when the forms appearance path changes.

## Environment (recorded run)

| Field | Value |
|-------|--------|
| Git commit | `eb4bacfd` (`fix/cjk-form-field-appearances`) |
| UTC | 2026-12-28T13:58:56Z |
| Host | darwin, debug `cargo test` |
| `rustc` | 1.101.0 (4fe83d837 2026-12-22) |
| `CRAFT_FONTS_DIR` | `/Users/yauch/Documents/craft-fonts` (required for CJK embed) |

## Results

| Test (`pdfcraft-forms --lib`) | Cases | Cargo `finished in` | Wall (`time -p` real) | Exit |
|-------------------------------|-------|-------------------|----------------------|------|
| `thousand_embeddable_han_samples_in_helv_fields` | 1000 strings (U+4E00–U+9FFF, `cjk_has`) | 5.61s | 6.26s | 0 |
| `han_word_samples_draw_in_helv_fields_when_cjk_embedded` | 14 Hans/Hant/mixed strings | 0.03s | 0.23s | 0 |
| `comb_and_password_helv_fields_do_not_draw_han_via_pccj` | comb + password | 0.00s | 0.20s | 0 |
| `chinese_a_field_font_cannot_hold_is_drawn_from_the_cjk_face` | fixed Han phrases | 0.00s | 0.21s | 0 |

| Test (`pdfcraft-engine --lib`) | Cargo `finished in` | Wall | Exit |
|--------------------------------|---------------------|------|------|
| `the_first_signature_draws_the_fields_need_appearances_left_to_the_viewer` | 0.04s | 0.54s | 0 |

All listed tests **passed**. The 1000-sample test asserts per string: `/V` round-trip, no spurious
undrawn when every wide char is `cjk_has`, `/AP` contains `/PCCj` and no `?`.

## Windows CLI spot-check (reported)

| Case | Result (reported 2026-12-30) |
|------|------------------------------|
| `form_fill` `签名测试` / `簽名測試臺灣` | PCCj, text OK |
| `fill_sign_add` text | `????`, undrawn warning on `d937ba2c9` |
| `comment_add` textbox | same on `d937ba2c9` |
| `page_add_text` | refused |

Later branch commits (through `c11fe1818+`) add FreeText/Fill & Sign PCCj for Han and localized
CJK dates when `CRAFT_FONTS_DIR` was set at build; re-run the Windows matrix after rebasing.

Binaries for the table above were built from `d937ba2c9` with craft-fonts `1e673fe`. The docs-only
`b13813206` retest confirmed that matrix for **forms only**; see
[windows-cjk-form-build.md](windows-cjk-form-build.md) for the current surface list.

## Reproduce

```bash
export CRAFT_FONTS_DIR=/path/to/craft-fonts
cd pdfcraft
cargo test -p pdfcraft-forms --lib thousand_embeddable_han_samples_in_helv_fields
cargo test -p pdfcraft-forms --lib han_word_samples_draw_in_helv_fields_when_cjk_embedded
cargo test -p pdfcraft-engine --lib the_first_signature_draws_the_fields_need_appearances_left_to_the_viewer
```

Without `CRAFT_FONTS_DIR` at build time, `document_cjk_font()` is absent and the Han-heavy tests
return early (skip), not fail.
