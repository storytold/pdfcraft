use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use roxmltree::Node;

const SCAN: &str = "http://schemas.hp.com/imaging/escl/2011/05/03";
const PWG: &str = "http://www.pwg.org/schemas/2010/12/sm";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    #[cfg(target_os = "linux")]
    DeviceDefault,
    Glass,
    Feeder,
    Duplex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    #[cfg(target_os = "linux")]
    DeviceDefault,
    Colour,
    Gray,
    Mono,
}

impl Colour {
    fn wire(self) -> &'static str {
        match self {
            #[cfg(target_os = "linux")]
            Self::DeviceDefault => "",
            Self::Colour => "RGB24",
            Self::Gray => "Grayscale8",
            Self::Mono => "BlackAndWhite1",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paper {
    Letter,
    A4,
    Legal,
    Full,
}

impl Paper {
    pub(crate) fn dimensions(self, maximum: (u32, u32)) -> (u32, u32) {
        match self {
            Self::Letter => (2550, 3300),
            Self::A4 => (2480, 3508),
            Self::Legal => (2550, 4200),
            Self::Full => maximum,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Profile {
    pub(crate) mode: Source,
    pub(crate) min: (u32, u32),
    pub(crate) max: (u32, u32),
    pub(crate) colours: Vec<Colour>,
    pub(crate) resolutions: Arc<[u32]>,
}

impl Profile {
    pub(crate) fn region(&self, settings: Settings) -> Option<(u32, u32)> {
        if self.mode != settings.source || !self.colours.contains(&settings.colour) || !self.resolutions.contains(&settings.dpi) {
            return None;
        }
        let (w, h) = settings.paper.dimensions(self.max);
        ((self.min.0..=self.max.0).contains(&w) && (self.min.1..=self.max.1).contains(&h)).then_some((w, h))
    }
}

#[derive(Clone, Debug)]
pub struct Capabilities {
    pub model: String,
    pub(crate) version: String,
    pub(crate) profiles: Vec<Profile>,
}

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub source: Source,
    pub dpi: u32,
    pub colour: Colour,
    pub paper: Paper,
}

fn scan_node(node: Node<'_, '_>, name: &str) -> bool {
    node.has_tag_name((SCAN, name))
}

fn text<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.descendants().find(|n| scan_node(*n, name) || n.has_tag_name((PWG, name)))?.text().map(str::trim)
}

fn number(node: Node<'_, '_>, name: &str) -> Option<u32> {
    text(node, name)?.parse().ok()
}

#[derive(Clone, Copy)]
struct Axis {
    min: i128,
    max: i128,
    step: i128,
}

impl Axis {
    fn read(range: Node<'_, '_>, name: &str) -> Option<Self> {
        let axis = range.children().find(|n| scan_node(*n, name))?;
        let min = number(axis, "Min")?;
        let max = number(axis, "Max")?;
        let step = match axis.children().find(|n| scan_node(*n, "Step") || n.has_tag_name((PWG, "Step"))) {
            Some(step) => step.text()?.trim().parse::<u32>().ok()?,
            None => 1,
        };
        (min <= max && max > 0 && step > 0).then_some(Self { min: min.into(), max: max.into(), step: step.into() })
    }
}

// Return the common divisor and the coefficient of a in Bezout's identity.
fn gcd_coefficient(a: i128, b: i128) -> (i128, i128) {
    let (mut r, mut next, mut x, mut next_x) = (a, b, 1, 0);
    while next != 0 {
        let quotient = r / next;
        (r, next) = (next, r % next);
        (x, next_x) = (next_x, x - quotient * next_x);
    }
    (r, x)
}

fn square_resolutions(range: Node<'_, '_>, values: &mut Vec<u32>) {
    let (Some(x), Some(y)) = (Axis::read(range, "XResolutionRange"), Axis::read(range, "YResolutionRange")) else { return };
    let (gcd, inverse) = gcd_coefficient(x.step, y.step);
    let offset = y.min - x.min;
    if offset % gcd != 0 {
        return;
    }
    // The advertised fields are u32. i128 also fits the products of their step sizes.
    let stride = x.step * (y.step / gcd);
    let base = x.min + x.step * ((offset / gcd * inverse).rem_euclid(y.step / gcd));
    let lo = x.min.max(y.min).max(1);
    let hi = x.max.min(y.max);
    let first = lo + (base - lo).rem_euclid(stride);
    if first > hi {
        return;
    }
    let last = hi - (hi - first) % stride;
    if (last - first) / stride < 32 {
        let mut dpi = first;
        while dpi <= last {
            values.push(dpi as u32);
            dpi += stride;
        }
    } else {
        values.extend([first as u32, last as u32]);
        for dpi in [75, 100, 150, 200, 240, 300, 400, 600, 1200, 2400, 4800] {
            if (first..=last).contains(&dpi) && (dpi - first) % stride == 0 {
                values.push(dpi as u32);
            }
        }
    }
}

fn profile_dpi(profile: Node<'_, '_>, colour: Colour) -> Vec<u32> {
    let applies = |n: &Node<'_, '_>| {
        let Some(group) = n.ancestors().find(|g| scan_node(*g, "SupportedResolutions")) else { return true };
        let mut modes = group.children().filter(|m| scan_node(*m, "ColorMode")).peekable();
        modes.peek().is_none() || modes.any(|m| m.text().map(str::trim) == Some(colour.wire()))
    };
    let mut values: Vec<_> = profile
        .descendants()
        .filter(|n| scan_node(*n, "DiscreteResolution") && applies(n))
        .filter_map(|n| {
            let x = number(n, "XResolution")?;
            (x > 0 && number(n, "YResolution") == Some(x)).then_some(x)
        })
        .collect();
    for range in profile.descendants().filter(|n| scan_node(*n, "ResolutionRange") && applies(n)) {
        square_resolutions(range, &mut values);
    }
    values.sort_unstable();
    values.dedup();
    values
}

impl Capabilities {
    pub fn supports(&self, settings: Settings) -> bool {
        self.region(settings).is_some()
    }

    /// Add settings available through another transport for this same device.
    pub fn include(&mut self, other: &Self) {
        self.profiles.extend_from_slice(&other.profiles);
    }

    pub(crate) fn parse(xml: &str) -> Result<Self, String> {
        let doc = roxmltree::Document::parse(xml).map_err(|e| format!("Invalid scanner capabilities: {e}"))?;
        let root = doc.root_element();
        if !scan_node(root, "ScannerCapabilities") {
            return Err("The device did not return eSCL scanner capabilities.".into());
        }
        let version = text(root, "Version")
            .filter(|v| {
                v.len() <= 8
                    && v.split_once('.')
                        .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit()))
            })
            .ok_or("The scanner did not report a protocol version.")?
            .to_owned();
        let named: std::collections::BTreeMap<_, _> = root
            .descendants()
            .filter(|n| scan_node(*n, "SettingProfile"))
            .filter_map(|n| n.attribute("name").or_else(|| n.attribute("id")).map(|id| (id, n)))
            .collect();
        let mut parsed = HashMap::new();
        let mut profiles = Vec::new();
        for (name, mode) in [("PlatenInputCaps", Source::Glass), ("AdfSimplexInputCaps", Source::Feeder), ("AdfDuplexInputCaps", Source::Duplex)] {
            for source in root.descendants().filter(|n| scan_node(*n, name)) {
                let (Some(width), Some(height)) = (number(source, "MaxWidth"), number(source, "MaxHeight")) else { continue };
                let min = (number(source, "MinWidth").unwrap_or(1), number(source, "MinHeight").unwrap_or(1));
                if width < min.0.max(1) || height < min.1.max(1) {
                    continue;
                }
                let mut seen = HashSet::new();
                for profile in source.descendants().filter(|n| scan_node(*n, "SettingProfile")) {
                    let profile = if let Some(id) = profile.attribute("ref") {
                        let Some(target) = named.get(id) else { continue };
                        *target
                    } else {
                        profile
                    };
                    if !seen.insert(profile.id()) {
                        continue;
                    }
                    let settings = parsed.entry(profile.id()).or_insert_with(|| {
                        let pdf = profile.descendants().any(|n| {
                            (n.has_tag_name((PWG, "DocumentFormat")) || scan_node(n, "DocumentFormatExt"))
                                && n.text().map(str::trim) == Some("application/pdf")
                        });
                        if !pdf {
                            return Vec::new();
                        }
                        [Colour::Colour, Colour::Gray, Colour::Mono]
                            .into_iter()
                            .filter(|c| profile.descendants().any(|n| scan_node(n, "ColorMode") && n.text().map(str::trim) == Some(c.wire())))
                            .filter_map(|colour| {
                                let dpi = profile_dpi(profile, colour);
                                (!dpi.is_empty()).then(|| (colour, Arc::<[u32]>::from(dpi)))
                            })
                            .collect()
                    });
                    for (colour, dpi) in settings.iter() {
                        profiles.push(Profile { mode, min, max: (width, height), colours: vec![*colour], resolutions: dpi.clone() });
                    }
                }
            }
        }
        if profiles.is_empty() {
            return Err("This scanner has no supported PDF scan profile with a reported resolution and scan area.".into());
        }
        Ok(Self { model: text(root, "MakeAndModel").unwrap_or("Network scanner").to_owned(), version, profiles })
    }

    pub fn sources(&self) -> Vec<Source> {
        [
            Source::Glass,
            Source::Feeder,
            Source::Duplex,
            #[cfg(target_os = "linux")]
            Source::DeviceDefault,
        ]
        .into_iter()
        .filter(|s| self.profiles.iter().any(|p| p.mode == *s))
        .collect()
    }

    pub fn colours(&self, source: Source) -> Vec<Colour> {
        [
            Colour::Colour,
            Colour::Gray,
            Colour::Mono,
            #[cfg(target_os = "linux")]
            Colour::DeviceDefault,
        ]
        .into_iter()
        .filter(|c| self.profiles.iter().any(|p| p.mode == source && p.colours.contains(c)))
        .collect()
    }

    pub fn resolutions(&self, source: Source, colour: Colour) -> Vec<u32> {
        let mut values: Vec<_> =
            self.profiles.iter().filter(|p| p.mode == source && p.colours.contains(&colour)).flat_map(|p| p.resolutions.iter().copied()).collect();
        values.sort_unstable();
        values.dedup();
        values
    }

    fn region(&self, s: Settings) -> Option<(u32, u32)> {
        self.profiles.iter().find_map(|p| p.region(s))
    }

    pub fn papers(&self, source: Source, colour: Colour, dpi: u32) -> Vec<Paper> {
        [Paper::Letter, Paper::A4, Paper::Legal, Paper::Full]
            .into_iter()
            .filter(|paper| self.region(Settings { source, colour, dpi, paper: *paper }).is_some())
            .collect()
    }

    pub(crate) fn ticket(&self, s: Settings) -> Result<String, String> {
        #[cfg(target_os = "linux")]
        if s.source == Source::DeviceDefault || s.colour == Colour::DeviceDefault {
            return Err("The eSCL scan ticket needs an advertised source and colour mode.".into());
        }
        let (w, h) = self.region(s).ok_or("The scanner does not support that combination of settings.")?;
        let input = if s.source == Source::Glass { "Platen" } else { "Feeder" };
        let duplex = match s.source {
            #[cfg(target_os = "linux")]
            Source::DeviceDefault => return Err("The eSCL scan ticket needs an advertised source.".into()),
            Source::Glass => "",
            Source::Feeder => "<scan:Duplex>false</scan:Duplex>",
            Source::Duplex => "<scan:Duplex>true</scan:Duplex>",
        };
        let (version, dpi, colour) = (&self.version, s.dpi, s.colour.wire());
        Ok(format!(
            r#"<scan:ScanSettings xmlns:scan="{SCAN}" xmlns:escl="{SCAN}" xmlns:pwg="{PWG}"><pwg:Version>{version}</pwg:Version><pwg:ScanRegions><pwg:ScanRegion><pwg:Height>{h}</pwg:Height><pwg:ContentRegionUnits>escl:ThreeHundredthsOfInches</pwg:ContentRegionUnits><pwg:Width>{w}</pwg:Width><pwg:XOffset>0</pwg:XOffset><pwg:YOffset>0</pwg:YOffset></pwg:ScanRegion></pwg:ScanRegions><pwg:DocumentFormat>application/pdf</pwg:DocumentFormat><scan:DocumentFormatExt>application/pdf</scan:DocumentFormatExt><scan:ColorMode>{colour}</scan:ColorMode><scan:XResolution>{dpi}</scan:XResolution><scan:YResolution>{dpi}</scan:YResolution><pwg:InputSource>{input}</pwg:InputSource>{duplex}</scan:ScanSettings>"#
        ))
    }
}
