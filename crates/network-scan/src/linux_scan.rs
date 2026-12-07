//! SANE acquisition through the system's scanimage frontend.
mod options;
mod process;
mod transfer;

use crate::{Capabilities, Colour, Settings, Source};
use options::{Mode, Options};
pub use transfer::{SaneJob, SaneScan};

pub fn installed_until(cancelled: impl Fn() -> bool) -> Result<Vec<(String, String)>, String> {
    let text = process::query(&["--formatted-device-list=%d\t%v\t%m%n".into()], &cancelled)?;
    let mut devices: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        let (Some(id), Some(vendor), Some(model)) = (fields.next(), fields.next(), fields.next()) else { continue };
        if fields.next().is_some() || id.is_empty() || id.len() > 2048 || devices.iter().any(|(i, _)| i == id) {
            continue;
        }
        let (vendor, model) = (vendor.trim(), model.trim());
        let name = if vendor.is_empty()
            || ["escl", "wsd", "noname"].contains(&vendor.to_ascii_lowercase().as_str())
            || model.to_lowercase().starts_with(&vendor.to_lowercase())
        {
            model.to_string()
        } else {
            format!("{vendor} {model}").trim().to_owned()
        };
        devices.push((id.to_owned(), if name.is_empty() { id.into() } else { name }));
    }
    let mut names = std::collections::HashMap::new();
    for (_, name) in &devices {
        *names.entry(name.to_lowercase()).or_insert(0usize) += 1;
    }
    for (id, name) in &mut devices {
        if names[&name.to_lowercase()] > 1 {
            *name = format!("{name} ({id})");
        }
    }
    Ok(devices)
}

pub struct SaneScanner {
    id: String,
    modes: Vec<Mode>,
}

fn options(id: &str, args: &[String], cancelled: &impl Fn() -> bool) -> Result<String, String> {
    let mut read = vec![format!("--device-name={id}"), "--all-options".into(), "--format=png".into()];
    read.extend_from_slice(args);
    process::query(&read, cancelled)
}

impl SaneScanner {
    pub fn open(id: &str, name: &str) -> Result<(Self, Capabilities), String> {
        Self::open_until(id, name, || false)
    }

    pub fn open_until(id: &str, name: &str, cancelled: impl Fn() -> bool) -> Result<(Self, Capabilities), String> {
        let inspect = |args: &[String]| {
            if cancelled() {
                return Err("Scanner inspection timed out.".into());
            }
            options(id, args, &cancelled)
        };
        let listing = inspect(&[])?;
        let first = Options(&listing);
        let mut sources = Vec::new();
        for n in first.choices("--source") {
            if let Some(source) = options::source(n)
                && !sources.iter().any(|(s, _)| *s == source)
            {
                sources.push((source, Some(n)));
            }
        }
        if sources.is_empty() {
            sources.push((Source::DeviceDefault, None));
        }
        let mut modes = Vec::new();
        let mut last_error = None;
        let explicit_duplex = sources.iter().any(|(s, _)| *s == Source::Duplex);
        for (source, token) in sources {
            let args: Vec<String> = token.filter(|_| first.writable("--source")).into_iter().map(|v| format!("--source={v}")).collect();
            let source_listing = if token == first.current("--source") || token.is_none() {
                listing.clone()
            } else {
                match inspect(&args) {
                    Ok(s) => s,
                    Err(e) => {
                        last_error = Some(e);
                        continue;
                    }
                }
            };
            let src = Options(&source_listing);
            let fixed_duplex = (!src.writable("--duplex") && src.current("--duplex").is_some_and(|v| v.eq_ignore_ascii_case("yes")))
                || (!src.writable("--adf-mode") && src.current("--adf-mode").is_some_and(|v| v.eq_ignore_ascii_case("duplex")));
            let mode = if source == Source::Feeder && fixed_duplex { Source::Duplex } else { source };
            let mut variants = vec![(mode, args.clone(), source_listing.clone())];
            if source == Source::Feeder
                && let Some((off, on)) = duplex_args(&src)
            {
                let mut simplex = args.clone();
                simplex.push(off);
                variants.clear();
                match inspect(&simplex) {
                    Ok(text) => variants.push((source, simplex, text)),
                    Err(error) => last_error = Some(error),
                }
                if !explicit_duplex {
                    let mut both = args;
                    both.push(on);
                    if let Ok(text) = inspect(&both) {
                        variants.push((Source::Duplex, both, text));
                    }
                }
            }
            for (mode, base, description) in variants {
                let opts = Options(&description);
                let mut colours = Vec::new();
                for v in opts.choices("--mode") {
                    if let Some(colour) = options::colour(v)
                        && !colours.iter().any(|(c, _)| *c == colour)
                    {
                        colours.push((colour, Some(v)));
                    }
                }
                if colours.is_empty() {
                    colours.push((Colour::DeviceDefault, None));
                }
                for (colour, token) in colours {
                    let mut args = base.clone();
                    if let Some(t) = token
                        && opts.writable("--mode")
                    {
                        args.push(format!("--mode={t}"));
                    }
                    let other;
                    let details = if token.is_none() || token == opts.current("--mode") {
                        &description
                    } else {
                        match inspect(&args) {
                            Ok(s) => {
                                other = s;
                                &other
                            }
                            Err(e) => {
                                last_error = Some(e);
                                continue;
                            }
                        }
                    };
                    if let Some(profile) = Mode::from_options(mode, colour, args, &Options(details)) {
                        modes.push(profile);
                    }
                }
            }
        }
        if modes.is_empty() {
            return Err(last_error.unwrap_or_else(|| "SANE did not report a usable scan configuration.".into()));
        }
        let caps = Capabilities { model: name.into(), version: String::new(), profiles: modes.iter().map(|p| p.profile.clone()).collect() };
        Ok((Self { id: id.into(), modes }, caps))
    }

    pub fn prepare(&self, settings: Settings) -> Result<SaneJob, String> {
        self.prepare_with(settings, |args| process::query(args, &|| false))
    }

    fn prepare_with(&self, settings: Settings, validate: impl Fn(&[String]) -> Result<String, String>) -> Result<SaneJob, String> {
        let m =
            self.modes.iter().find(|m| m.profile.region(settings).is_some()).ok_or("The Linux scanner driver does not support these settings.")?;
        let mut args = vec![format!("--device-name={}", self.id)];
        args.extend_from_slice(&m.args);
        for flag in &m.dpi_flags {
            args.push(format!("{flag}={}", settings.dpi));
        }
        let mut integer_alternatives = Vec::new();
        if let Some([x, y]) = m.area {
            let (w, h) = settings.paper.dimensions(m.profile.max);
            let mm = |n: u32, range: (f64, f64)| (f64::from(n) * 25.4 / 300.).clamp(range.0, range.1);
            for (flag, size, range) in [("-x", w, x), ("-y", h, y)] {
                if range.0 != range.1 {
                    let value = mm(size, range);
                    let decimal = format!("{value:.3}");
                    let operand = decimal.trim_end_matches('0').trim_end_matches('.');
                    args.extend([flag.into(), operand.to_owned()]);
                    if operand.contains('.') && range.0.ceil() <= range.1.floor() {
                        integer_alternatives.push((args.len() - 1, value.round().clamp(range.0.ceil(), range.1.floor()).to_string()));
                    }
                }
            }
        }
        // scanimage prints integer and fixed millimetre ranges alike. Validate the exact
        // operands first, then try integer operands only on the axes that need them.
        let mut first_error = None;
        for mask in 0..1 << integer_alternatives.len() {
            let mut check = args.clone();
            for (bit, (index, integer)) in integer_alternatives.iter().enumerate() {
                if mask & (1 << bit) != 0 {
                    check[*index].clone_from(integer);
                }
            }
            check.extend(["--dont-scan".into(), "--format=png".into()]);
            match validate(&check) {
                Ok(_) => {
                    check.truncate(args.len());
                    return Ok(SaneJob { args: check, feeder: matches!(settings.source, Source::Feeder | Source::Duplex), dpi: settings.dpi });
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        Err(first_error.unwrap_or_else(|| "Invalid scan geometry.".into()))
    }
}

#[cfg(test)]
mod geometry_tests {
    use super::*;
    #[test]
    fn integer_width_and_fractional_height_survive_driver_validation() {
        let opts = Options("--source FB|ADF [FB]\n-x 0..216mm [210]\n-y 0..350.5mm [297.5]");
        let fb = opts.choices("--source")[0];
        assert_eq!(options::source(fb), Some(Source::Glass));
        assert_eq!(options::source("FB2"), None);
        let mode = Mode::from_options(Source::Glass, Colour::DeviceDefault, vec![format!("--source={fb}")], &opts).unwrap();
        let scanner = SaneScanner { id: "test".into(), modes: vec![mode] };
        let settings = Settings { source: Source::Glass, colour: Colour::DeviceDefault, dpi: 0, paper: crate::Paper::Letter };
        let job = scanner
            .prepare_with(settings, |args| {
                let value = |flag| &args[args.iter().position(|a| a == flag).unwrap() + 1];
                value("-x").parse::<u32>().map_err(|_| "width requires an integer".to_owned())?;
                assert_eq!(value("-y"), "279.4");
                Ok(String::new())
            })
            .unwrap();
        assert!(job.args.iter().any(|arg| arg == "--source=FB"));
    }
}

fn duplex_args(opts: &Options<'_>) -> Option<(String, String)> {
    if opts.writable("--duplex") && opts.value("--duplex").is_some_and(|v| v.contains("yes|no")) {
        return Some(("--duplex=no".into(), "--duplex=yes".into()));
    }
    if !opts.writable("--adf-mode") {
        return None;
    }
    let modes = opts.choices("--adf-mode");
    let off = modes.iter().find(|s| s.eq_ignore_ascii_case("simplex"))?;
    let on = modes.iter().find(|s| s.eq_ignore_ascii_case("duplex"))?;
    Some((format!("--adf-mode={off}"), format!("--adf-mode={on}")))
}
