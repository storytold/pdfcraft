use crate::capabilities::Profile;
use crate::{Colour, Source};

/// The active options that scanimage prints for a particular source and colour mode.
pub(super) struct Options<'a>(pub &'a str);

impl<'a> Options<'a> {
    pub fn value(&self, key: &str) -> Option<&'a str> {
        self.0.lines().find_map(|line| {
            let rest = line.trim_start().strip_prefix(key)?;
            if rest.ends_with("[inactive]") || !(rest.starts_with(' ') || rest.starts_with("[=")) {
                return None;
            }
            Some(rest.trim())
        })
    }

    pub fn choices(&self, key: &str) -> Vec<&'a str> {
        let Some(line) = self.value(key) else { return Vec::new() };
        let choices = line.split(" [").next().unwrap_or(line).trim();
        choices.split('|').map(str::trim).filter(|s| !s.is_empty() && !s.starts_with('[')).collect()
    }

    pub fn current(&self, key: &str) -> Option<&'a str> {
        self.value(key)?.rsplit_once(" [")?.1.strip_suffix(']')
    }

    pub fn dpi(&self) -> (Vec<u32>, Vec<&'static str>) {
        if let Some(line) = self.value("--resolution") {
            return (resolutions(line), vec!["--resolution"]);
        }
        match (self.value("--x-resolution"), self.value("--y-resolution")) {
            (Some(x), Some(y)) => {
                let ys = resolutions(y);
                (resolutions(x).into_iter().filter(|v| ys.contains(v)).collect(), vec!["--x-resolution", "--y-resolution"])
            }
            (None, None) => (vec![0], Vec::new()), // The backend sets its own resolution.
            _ => (Vec::new(), Vec::new()),
        }
    }

    pub fn geometry(&self) -> Option<[(f64, f64); 2]> {
        let span = |name| {
            let line = self.value(name)?;
            if !line.contains("mm") {
                return None;
            }
            let (a, b) = line.split_whitespace().next()?.split_once("..")?;
            let low = a.parse::<f64>().ok()?;
            let high = b.strip_suffix("mm")?.parse::<f64>().ok()?;
            (low.is_finite() && high.is_finite() && low >= 0.0 && high > 0.0 && high >= low).then_some((low, high))
        };
        Some([span("-x")?, span("-y")?])
    }
}

fn resolutions(line: &str) -> Vec<u32> {
    let Some(token) = line.split_whitespace().next() else { return Vec::new() };
    let token = token.trim_end_matches("dpi");
    let mut values = if let Some((low, high)) = token.split_once("..") {
        let (Ok(low), Ok(high)) = (low.parse::<f64>(), high.parse::<f64>()) else { return Vec::new() };
        let step = line.split_once("(in steps of ").and_then(|(_, s)| s.split_once(')')).and_then(|(s, _)| s.parse::<f64>().ok()).unwrap_or(0.0);
        let default = line.rsplit_once('[').and_then(|(_, s)| s.strip_suffix(']')).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let mut candidates = vec![low.ceil() as u32, 75, 100, 150, 200, 300, 400, 600, 1200, high.floor() as u32, default];
        if step >= 1.0 && high >= low && (high - low) / step <= 32.0 {
            candidates.extend((0..=((high - low) / step).floor() as u32).map(|i| (low + f64::from(i) * step).round() as u32));
        }
        candidates
            .into_iter()
            .filter(|&n| {
                let x = f64::from(n);
                x >= low && x <= high && (step <= 0.0 || (((x - low) / step).round() - (x - low) / step).abs() < 0.0001)
            })
            .collect()
    } else {
        token
            .split('|')
            .filter_map(|s| s.trim_end_matches("dpi").parse::<f64>().ok())
            .filter(|x| x.fract() == 0.0)
            .map(|x| x as u32)
            .collect::<Vec<_>>()
    };
    values.retain(|n| *n > 0);
    values.sort_unstable();
    values.dedup();
    values
}

pub(super) fn source(name: &str) -> Option<Source> {
    let n = name.to_ascii_lowercase();
    if n.contains("duplex") || n.contains("both sides") || n.contains("double-sided") {
        Some(Source::Duplex)
    } else if n.contains("flatbed") || n.contains("platen") || n == "glass" {
        Some(Source::Glass)
    } else if (n.contains("feeder") || n.contains("adf")) && !n.contains("back") && !n.contains("rear") {
        Some(Source::Feeder)
    } else {
        None
    }
}

pub(super) fn colour(name: &str) -> Option<Colour> {
    let n = name.to_ascii_lowercase();
    if n.contains("color") || n.contains("colour") || n == "rgb" {
        Some(Colour::Colour)
    } else if n.contains("gray") || n.contains("grey") {
        Some(Colour::Gray)
    } else if n.contains("lineart") || n.contains("line art") || n.contains("black") || n.contains("binary") || n.contains("monochrome") {
        Some(Colour::Mono)
    } else {
        None
    }
}

pub(super) struct Mode {
    pub profile: Profile,
    pub args: Vec<String>,
    pub dpi_flags: Vec<&'static str>,
    pub area: Option<[(f64, f64); 2]>,
}

impl Mode {
    pub fn from_options(source: Source, colour: Colour, args: Vec<String>, opts: &Options<'_>) -> Option<Self> {
        let (resolutions, dpi_flags) = opts.dpi();
        if resolutions.is_empty() {
            return None;
        }
        let area = opts.geometry();
        let units = |mm: f64| (mm * 300.0 / 25.4).round() as u32;
        // A driver without cropping offers Full only. It receives no geometry arguments.
        let (min, max) = area.map_or(((0, 0), (0, 0)), |[w, h]| ((units(w.0), units(h.0)), (units(w.1), units(h.1))));
        Some(Self { profile: Profile { mode: source, min, max, colours: vec![colour], resolutions: resolutions.into() }, args, dpi_flags, area })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Paper, Settings};
    #[test]
    fn advertised_settings_exclude_inactive_options_and_unsupported_dpi() {
        assert_eq!(resolutions("75..300dpi (in steps of 75) [75]"), [75, 150, 225, 300]);
        let opts = Options(
            "    --source Flatbed|ADF|ADF Duplex [Flatbed]\n    --mode Color|Gray [Color]\n    --resolution 100|200|300|600dpi [300]\n    --duplex[=(yes|no)] [inactive]\n    -x 0..215.9mm [210]\n    -y 0..355.6mm [297]",
        );
        assert_eq!(opts.choices("--source").iter().filter_map(|s| source(s)).collect::<Vec<_>>(), [Source::Glass, Source::Feeder, Source::Duplex]);
        assert!(opts.value("--duplex").is_none());
        let mode = Mode::from_options(Source::Feeder, Colour::Gray, vec![], &opts).unwrap();
        let s = Settings { source: Source::Feeder, colour: Colour::Gray, paper: Paper::Legal, dpi: 300 };
        assert!(mode.profile.region(s).is_some());
        assert!(mode.profile.region(Settings { dpi: 150, ..s }).is_none());
    }

    #[test]
    fn fixed_defaults_do_not_invent_paper_sizes_or_resolution_switches() {
        let mode = Mode::from_options(Source::DeviceDefault, Colour::DeviceDefault, vec![], &Options("")).unwrap();
        let s = Settings { source: Source::DeviceDefault, colour: Colour::DeviceDefault, paper: Paper::Full, dpi: 0 };
        assert!(mode.profile.region(s).is_some());
        assert!(mode.profile.region(Settings { paper: Paper::Letter, ..s }).is_none());
        assert!(mode.dpi_flags.is_empty() && mode.area.is_none());
    }
}
