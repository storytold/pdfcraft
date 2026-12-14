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
        if line.contains("[read-only]") {
            return self.current(key).into_iter().collect();
        }
        let choices = line.split(" [").next().unwrap_or(line).trim();
        choices.split('|').map(str::trim).filter(|s| !s.is_empty() && !s.starts_with('[')).collect()
    }

    pub fn current(&self, key: &str) -> Option<&'a str> {
        self.value(key)?.trim_end_matches(" [read-only]").rsplit_once(" [")?.1.strip_suffix(']')
    }

    pub fn writable(&self, key: &str) -> bool {
        self.value(key).is_some_and(|line| !line.contains("[read-only]"))
    }

    pub fn dpi(&self) -> (Vec<u32>, Vec<&'static str>) {
        let keys: &[&'static str] = if self.value("--resolution").is_some() { &["--resolution"] } else { &["--x-resolution", "--y-resolution"] };
        let mut domain = Dpi::Range { first: 1, last: i32::MAX as i128, step: 1 };
        let mut flags = Vec::new();
        let mut preferred = vec![75, 100, 150, 200, 300, 400, 600, 1200];
        if keys.iter().all(|key| self.value(key).is_none()) {
            return (vec![0], flags);
        }
        for &key in keys {
            let Some(line) = self.value(key) else {
                return (Vec::new(), Vec::new());
            };
            let current = self.current(key).unwrap_or("").trim_end_matches("dpi");
            if let Ok(v) = current.parse() {
                preferred.push(v);
            }
            let value = if self.writable(key) {
                flags.push(key);
                line
            } else {
                current
            };
            let Some(next) = Dpi::parse(value).and_then(|axis| domain.intersect(axis)) else {
                return (Vec::new(), Vec::new());
            };
            domain = next;
        }
        (domain.samples(preferred), flags)
    }

    pub fn geometry(&self) -> Option<[(f64, f64); 2]> {
        let span = |name| {
            let line = self.value(name)?;
            if !line.contains("mm") {
                return None;
            }
            if !self.writable(name) {
                let v = self.current(name)?.trim_end_matches("mm").parse::<f64>().ok()?;
                return (v.is_finite() && v > 0.0).then_some((v, v));
            }
            let (a, b) = line.trim_start_matches("auto|").split_whitespace().next()?.split_once("..")?;
            let low = a.parse::<f64>().ok()?;
            let high = b.strip_suffix("mm")?.parse::<f64>().ok()?;
            (low.is_finite() && high.is_finite() && low >= 0.0 && high > 0.0 && high >= low).then_some((low, high))
        };
        Some([span("-x")?, span("-y")?])
    }
}

enum Dpi {
    List(Vec<u32>),
    Range { first: i128, last: i128, step: i128 },
}

// Intersect two arithmetic progressions. Extended Euclid gives the inverse
// needed to find the first shared value without enumerating either range.
fn shared_range(a: i128, b: i128, low: i128, high: i128, m: i128, n: i128) -> Option<(i128, i128, i128)> {
    let (mut g, mut rem) = (m, n);
    let (mut inv, mut next) = (1, 0);
    while rem != 0 {
        let q = g / rem;
        (g, rem) = (rem, g % rem);
        (inv, next) = (next, inv - q * next);
    }
    if (b - a) % g != 0 {
        return None;
    }
    let period = m * (n / g);
    let coincident = a + m * (((b - a) / g * inv).rem_euclid(n / g));
    let first = low + (coincident - low).rem_euclid(period);
    (first <= high).then(|| (first, high - (high - first) % period, period))
}

impl Dpi {
    fn parse(line: &str) -> Option<Self> {
        let token = line.trim_start_matches("auto|").split_whitespace().next()?.trim_end_matches("dpi");
        if let Some((low, high)) = token.split_once("..") {
            // scanimage prints SANE integer or 16.16 fixed-point values.
            const UNIT: i128 = 65536;
            let fixed = |s: &str| {
                let x = s.parse::<f64>().ok()?;
                (x.is_finite() && (0.0..=f64::from(i32::MAX)).contains(&x)).then(|| (x * UNIT as f64).round() as i128)
            };
            let low = fixed(low)?;
            let high = fixed(high)?;
            let step = match line.split_once("(in steps of ") {
                Some((_, s)) => fixed(s.split_once(')')?.0)?,
                None => 0,
            };
            let (first, last, step) = shared_range(0, low, low.max(UNIT), high, UNIT, step.max(1))?;
            Some(Self::Range { first: first / UNIT, last: last / UNIT, step: step / UNIT })
        } else {
            let mut vals: Vec<_> = token
                .split('|')
                .filter_map(|s| s.trim_end_matches("dpi").parse::<f64>().ok())
                .filter(|v| v.fract() == 0.0 && (1.0..=f64::from(i32::MAX)).contains(v))
                .map(|v| v as u32)
                .collect();
            vals.sort_unstable();
            vals.dedup();
            Some(Self::List(vals))
        }
    }

    fn contains(&self, n: u32) -> bool {
        match self {
            Self::List(list) => list.binary_search(&n).is_ok(),
            Self::Range { first, last, step } => {
                let n = i128::from(n);
                n >= *first && n <= *last && (n - first) % step == 0
            }
        }
    }

    fn intersect(self, other: Self) -> Option<Self> {
        match (self, other) {
            (Self::List(mut list), axis) | (axis, Self::List(mut list)) => {
                list.retain(|n| axis.contains(*n));
                Some(Self::List(list))
            }
            (Self::Range { first: a, last: x, step: m }, Self::Range { first: b, last: y, step: n }) => {
                let (first, last, step) = shared_range(a, b, a.max(b), x.min(y), m, n)?;
                Some(Self::Range { first, last, step })
            }
        }
    }

    fn samples(self, mut preferred: Vec<u32>) -> Vec<u32> {
        match self {
            Self::List(values) => values,
            Self::Range { first, last, step } => {
                if (last - first) / step <= 32 {
                    return (0..=(last - first) / step).map(|i| (first + i * step) as u32).collect();
                }
                preferred.extend([first as u32, last as u32]);
                preferred.retain(|n| self.contains(*n));
                preferred.sort_unstable();
                preferred.dedup();
                preferred
            }
        }
    }
}

pub(super) fn source(name: &str) -> Option<Source> {
    let n = name.to_ascii_lowercase();
    if n.contains("duplex") || n.contains("both sides") || n.contains("double-sided") {
        Some(Source::Duplex)
    } else if n.contains("flatbed") || n.contains("platen") || matches!(n.as_str(), "glass" | "fb") {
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
        assert_eq!(Options("--resolution 75..300dpi (in steps of 75) [75]").dpi().0, [75, 150, 225, 300]);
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
    fn mixed_axes_and_automatic_options() {
        let opts = Options("--x-resolution 103..503dpi (in steps of 10) [103]\n--y-resolution 104..404dpi (in steps of 3) [104]");
        assert!(opts.dpi().0.contains(&113));
        let opts = Options("--resolution auto|75..600dpi (in steps of 75) [300]\n-x auto|0..216mm [210]\n-y 0..300mm [297]");
        assert!(opts.dpi().0.contains(&450));
        assert_eq!(opts.geometry().unwrap()[0].1, 216.);
        assert_eq!(Options("--resolution 300dpi [300] [read-only]").dpi(), (vec![300], vec![]));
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
