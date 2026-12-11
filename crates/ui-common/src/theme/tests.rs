use super::*;

const MINIMAL: &str = "version = 1\nname = \"Plain\"\nbase = \"light\"\n";

fn fields(p: &Problems) -> Vec<&str> {
    p.0.iter().map(|i| i.field.as_str()).collect()
}

#[test]
fn builtins_need_no_correction() {
    for base in [Base::Light, Base::Dark] {
        let palette = Palette::builtin(base);
        assert!(shortfalls(&palette).is_empty(), "{base:?}: {:?}", shortfalls(&palette));
        let theme = ThemeSpec { name: "x".into(), base, radius: None, colors: vec![] }.resolve().unwrap();
        assert!(theme.corrections.is_empty());
        assert_eq!(theme.palette, palette);
        assert_eq!(theme.radius, palette::DEFAULT_RADIUS);
    }
}

#[test]
fn a_minimal_and_a_full_file_read() {
    let spec = parse(MINIMAL).unwrap();
    assert_eq!(spec, ThemeSpec { name: "Plain".into(), base: Base::Light, radius: None, colors: vec![] });

    let mut full = String::from("version = 1\nname = \"Every colour\"\nbase = \"dark\"\nradius = 0\n[colors]\n");
    for key in palette::KEYS {
        let c = Palette::DARK.get(key).unwrap();
        full.push_str(&format!("{key} = \"{}\"\n", c.hex()));
    }
    let spec = parse(&full).unwrap();
    assert_eq!(spec.colors.len(), palette::KEYS.len());
    assert_eq!(spec.radius, Some(0));
    let theme = spec.resolve().unwrap();
    assert_eq!(theme.palette, Palette::DARK);
    assert_eq!(theme.radius, 0);
}

#[test]
fn unknown_fields_and_colours_are_named() {
    let p = parse("version = 1\nname = \"x\"\nbase = \"light\"\nscript = \"rm -rf\"\n[colors]\ntxt = \"#000000\"\n").unwrap_err();
    assert_eq!(fields(&p), ["script", "colors.txt"]);
    assert!(p.0[0].message.contains("allowed: version, name, base, radius, colors"));
    assert!(p.0[1].message.contains("allowed: titlebar"));
    // `kind` is decided by `base`, never set directly.
    let p = parse("version = 1\nname = \"x\"\nbase = \"light\"\n[colors]\nkind = \"dark\"\n").unwrap_err();
    assert_eq!(fields(&p), ["colors.kind"]);
    // A nested table, an include or a path field is just an unknown field.
    for extra in ["[include]\npath = \"/etc/passwd\"\n", "url = \"https://example.com/x.toml\"\n", "[colors.text]\nr = 1\n"] {
        assert!(parse(&format!("{MINIMAL}{extra}")).is_err(), "{extra}");
    }
}

#[test]
fn colours_parse_strictly() {
    for bad in ["#fff", "#GGGGGG", "red", "#1B63E0 ", "#00000022", "rgb(0,0,0)"] {
        let p = parse(&format!("{MINIMAL}[colors]\ntext = \"{bad}\"\n")).unwrap_err();
        assert_eq!(fields(&p), ["colors.text"], "{bad}");
    }
    let p = parse(&format!("{MINIMAL}[colors]\ntext = 0x222226\n")).unwrap_err();
    assert!(p.0[0].message.contains("in quotes"));
    // Only the page shadow may be translucent.
    assert!(parse(&format!("{MINIMAL}[colors]\npage_shadow = \"#00000040\"\n")).is_ok());
}

#[test]
fn version_name_base_and_radius_are_checked() {
    let cases: &[(&str, &str)] = &[
        ("name = \"x\"\nbase = \"light\"\n", "version"),
        ("version = 0\nname = \"x\"\nbase = \"light\"\n", "version"),
        ("version = 2\nname = \"x\"\nbase = \"light\"\n", "version"),
        ("version = \"1\"\nname = \"x\"\nbase = \"light\"\n", "version"),
        ("version = 1\nbase = \"light\"\n", "name"),
        ("version = 1\nname = \"\"\nbase = \"light\"\n", "name"),
        ("version = 1\nname = \"a\\nb\"\nbase = \"light\"\n", "name"),
        ("version = 1\nname = \"a\\u202Eb\"\nbase = \"light\"\n", "name"),
        ("version = 1\nname = 3\nbase = \"light\"\n", "name"),
        ("version = 1\nname = \"x\"\n", "base"),
        ("version = 1\nname = \"x\"\nbase = \"sepia\"\n", "base"),
        ("version = 1\nname = \"x\"\nbase = \"light\"\nradius = -1\n", "radius"),
        ("version = 1\nname = \"x\"\nbase = \"light\"\nradius = 13\n", "radius"),
        ("version = 1\nname = \"x\"\nbase = \"light\"\nradius = 1000000000\n", "radius"),
        ("version = 1\nname = \"x\"\nbase = \"light\"\nradius = 1.5\n", "radius"),
        ("version = 1\nname = \"x\"\nbase = \"light\"\nradius = nan\n", "radius"),
        ("version = 1\nname = \"x\"\nbase = \"light\"\nradius = inf\n", "radius"),
        ("version = 1\nname = \"x\"\nbase = \"light\"\ncolors = 3\n", "colors"),
    ];
    for (text, field) in cases {
        let p = parse(text).unwrap_err();
        assert_eq!(fields(&p), [*field], "{text}");
    }
    assert!(parse("version = 2\nname = \"x\"\nbase = \"light\"\n").unwrap_err().0[0].message.contains("newer"));
    let long = format!("version = 1\nname = \"{}\"\nbase = \"light\"\n", "n".repeat(crate::NAME_MAX + 1));
    assert_eq!(fields(&parse(&long).unwrap_err()), ["name"]);
}

#[test]
fn every_problem_is_reported_at_once() {
    let p = parse("version = 9\nname = \"\"\nbase = \"blue\"\nradius = 99\nextra = 1\n[colors]\ntext = \"bad\"\n").unwrap_err();
    assert_eq!(p.0.len(), 6, "{p}");
}

#[test]
fn size_nesting_and_encoding_are_capped() {
    let padded = format!("{MINIMAL}#{}\n", "x".repeat(MAX_BYTES));
    assert!(parse(&padded).unwrap_err().to_string().contains("the most is"));
    let exact = format!("{MINIMAL}#{}\n", "x".repeat(MAX_BYTES - MINIMAL.len() - 2));
    assert_eq!(exact.len(), MAX_BYTES);
    assert!(parse(&exact).is_ok());
    // 16 KiB of brackets would recurse deep in a parser; refused before parsing.
    let deep = format!("{MINIMAL}x = {}", "[".repeat(MAX_BYTES - MINIMAL.len() - 8));
    assert!(parse(&deep).unwrap_err().to_string().contains("nested"));
    let deep = format!("{MINIMAL}x = {}", "{a = ".repeat(2000));
    assert!(parse(&deep).unwrap_err().to_string().contains("nested"));
    assert!(parse_bytes(&[0xFF, 0xFE, 0x00]).unwrap_err().to_string().contains("UTF-8"));
    assert!(parse("version = 1\nname = \"x\"\nname = \"y\"\nbase = \"light\"\n").unwrap_err().to_string().contains("TOML"));
}

#[test]
fn arbitrary_bytes_never_panic() {
    // Deterministic mutations of a valid file: flips, truncations and splices.
    let seed = format!("{MINIMAL}radius = 4\n[colors]\ntext = \"#101010\"\npage_shadow = \"#00000040\"\n");
    let bytes = seed.as_bytes();
    let mut state: u32 = 0x9E37_79B9;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for _ in 0..4000 {
        let mut b = bytes.to_vec();
        for _ in 0..(next() % 6 + 1) {
            let at = next() as usize % b.len().max(1);
            match next() % 4 {
                0 => b[at] = next() as u8,
                1 => b.truncate(at),
                2 => b.insert(at, b"[{\"'#=\n\\"[next() as usize % 8]),
                _ => {
                    let from = next() as usize % bytes.len();
                    b.splice(at..at, bytes[from..].iter().copied().take(12));
                }
            }
            if b.is_empty() {
                break;
            }
        }
        let _ = load(&b);
    }
}

#[test]
fn low_contrast_is_corrected_and_reported() {
    // Light grey text on the light theme's white panels.
    let spec = parse(&format!("{MINIMAL}[colors]\ntext = \"#CCCCCC\"\n")).unwrap();
    let theme = spec.resolve().unwrap();
    assert_eq!(theme.corrections.len(), 1, "{:?}", theme.corrections);
    let c = &theme.corrections[0];
    assert_eq!((c.key, c.from), ("text", Rgba::rgb(0xCC, 0xCC, 0xCC)));
    assert!(c.ratio < TEXT_RATIO && c.needed == TEXT_RATIO);
    assert_ne!(c.to, c.from);
    assert!(shortfalls(&theme.palette).is_empty());
    assert!(c.message().contains("#CCCCCC") && c.message().contains("using"));
    // The corrected spec reads back with nothing left to correct.
    let again = parse(&theme.corrected_spec().to_toml()).unwrap().resolve().unwrap();
    assert!(again.corrections.is_empty());
    assert_eq!(again.palette, theme.palette);

    // A pale accent under the white button label is darkened.
    let theme = parse(&format!("{MINIMAL}[colors]\naccent = \"#BBDDFF\"\n")).unwrap().resolve().unwrap();
    assert_eq!(theme.corrections.iter().map(|c| c.key).collect::<Vec<_>>(), ["accent"]);
    assert!(contrast(Rgba::WHITE, theme.palette.accent) >= ICON_RATIO);

    // A new surface (card) can make a colour the file never set (text_faint) fall short; that one
    // is corrected and reported too.
    let theme = parse(&format!("{MINIMAL}[colors]\ncard = \"#D0D0D0\"\n")).unwrap().resolve().unwrap();
    assert!(theme.corrections.iter().any(|c| c.key == "text_faint" && c.against == "card"), "{:?}", theme.corrections);
    assert!(shortfalls(&theme.palette).is_empty());

    // Light text on a light card and dark panels at once can't be fixed: refused.
    let theme = parse("version = 1\nname = \"x\"\nbase = \"dark\"\n[colors]\ncard = \"#E0EFFA\"\n").unwrap().resolve();
    assert!(theme.is_err());
}

#[test]
fn an_impossible_palette_is_refused_with_the_surfaces_named() {
    let p = parse(&format!("{MINIMAL}[colors]\nchrome = \"#000000\"\n")).unwrap().resolve().unwrap_err();
    assert!(p.0.iter().any(|i| i.field == "colors.text" && i.message.contains("chrome #000000")), "{p}");
}

#[test]
fn to_toml_round_trips_and_escapes_the_name() {
    let spec = ThemeSpec {
        name: "Quote \" and backslash \\ 名前".into(),
        base: Base::Dark,
        radius: Some(3),
        colors: vec![("accent", Rgba::rgb(0x40, 0x70, 0xD0)), ("page_shadow", Rgba::with_alpha(0, 0, 0, 0x60))],
    };
    assert_eq!(parse(&spec.to_toml()).unwrap(), spec);
}

#[test]
fn json_lists_every_colour_and_the_overrides() {
    let theme = parse(&format!("{MINIMAL}[colors]\naccent = \"#1A5FD6\"\n")).unwrap().resolve().unwrap();
    let j = theme.to_json();
    assert_eq!(j["colors"].as_object().unwrap().len(), palette::KEYS.len());
    assert_eq!(j["colors"]["accent"], "#1A5FD6");
    assert_eq!(j["overrides"], serde_json::json!(["accent"]));
    assert_eq!(j["base"], "light");
}

#[test]
fn json_themes_follow_the_file_rules() {
    let ok = serde_json::json!({ "version": 1, "name": "Inline", "base": "dark", "radius": 4, "colors": { "accent": "#4070D0" } });
    let spec = from_json(&ok).unwrap();
    assert_eq!((spec.name.as_str(), spec.base, spec.radius, spec.colors.len()), ("Inline", Base::Dark, Some(4), 1));
    let bad =
        serde_json::json!({ "version": 1, "name": "x", "base": "dark", "radius": 2.5, "colors": { "text": "red", "nope": "#000000" }, "exec": "x" });
    let p = from_json(&bad).unwrap_err();
    let mut f = fields(&p);
    f.sort_unstable();
    assert_eq!(f, ["colors.nope", "colors.text", "exec", "radius"]);
    assert!(from_json(&serde_json::json!([1, 2])).is_err());
    let nulls = from_json(&serde_json::json!({ "version": 1, "name": "x", "base": "dark", "colors": { "text": null } })).unwrap_err();
    assert_eq!(fields(&nulls), ["colors.text"]);
    let mut deep = serde_json::json!(1);
    for _ in 0..20 {
        deep = serde_json::json!({ "a": deep });
    }
    assert!(from_json(&serde_json::json!({ "version": 1, "name": "x", "base": "dark", "colors": deep })).is_err());
}

#[test]
fn a_flood_of_bad_keys_is_reported_briefly() {
    let mut text = String::from(MINIMAL);
    text.push_str("[colors]\n");
    let mut n = 0;
    while text.len() < MAX_BYTES - 16 {
        text.push_str(&format!("k{n} = 1\n"));
        n += 1;
    }
    let p = parse(&text).unwrap_err();
    assert_eq!(p.0.len(), crate::MAX_ISSUES + 1);
    assert!(p.0.last().unwrap().message.contains(&format!("and {} more", n - crate::MAX_ISSUES)));
    assert!(p.to_string().len() < 8 * 1024, "{} bytes", p.to_string().len());
}

#[test]
fn text_on_the_soft_accent_must_read() {
    let theme = parse(&format!("{MINIMAL}[colors]\naccent_soft = \"#1A1A1A\"\n")).unwrap().resolve();
    // Dark text on a near-black notice bar, while the panels stay white: no shade of text fits both.
    assert!(theme.is_err(), "{theme:?}");
    let p = theme.unwrap_err();
    assert!(p.0.iter().any(|i| i.message.contains("accent_soft")), "{p}");
}
