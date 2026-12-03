use roxmltree::Node;

const SCAN: &str = "http://schemas.hp.com/imaging/escl/2011/05/03";
const PWG: &str = "http://www.pwg.org/schemas/2010/12/sm";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Glass,
    Feeder,
    Duplex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    Colour,
    Gray,
    Mono,
}

impl Colour {
    fn wire(self) -> &'static str {
        match self {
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
    fn dimensions(self, maximum: (u32, u32)) -> (u32, u32) {
        match self {
            Self::Letter => (2550, 3300),
            Self::A4 => (2480, 3508),
            Self::Legal => (2550, 4200),
            Self::Full => maximum,
        }
    }
}

#[derive(Clone, Debug)]
struct Profile {
    mode: Source,
    min: (u32, u32),
    max: (u32, u32),
    colours: Vec<Colour>,
    resolutions: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct Capabilities {
    pub model: String,
    version: String,
    profiles: Vec<Profile>,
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

fn discrete_dpi(profile: Node<'_, '_>) -> Vec<u32> {
    let mut values: Vec<_> = profile
        .descendants()
        .filter(|n| scan_node(*n, "DiscreteResolution"))
        .filter_map(|n| {
            let x = number(n, "XResolution")?;
            (x > 0 && number(n, "YResolution") == Some(x)).then_some(x)
        })
        .collect();
    values.sort_unstable();
    values.dedup();
    values
}

impl Capabilities {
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
        let mut profiles = Vec::new();
        for (name, mode) in [("PlatenInputCaps", Source::Glass), ("AdfSimplexInputCaps", Source::Feeder), ("AdfDuplexInputCaps", Source::Duplex)] {
            for source in root.descendants().filter(|n| scan_node(*n, name)) {
                let (Some(width), Some(height)) = (number(source, "MaxWidth"), number(source, "MaxHeight")) else { continue };
                for profile in source.descendants().filter(|n| scan_node(*n, "SettingProfile")) {
                    let pdf = profile.descendants().any(|n| {
                        (n.has_tag_name((PWG, "DocumentFormat")) || scan_node(n, "DocumentFormatExt"))
                            && n.text().map(str::trim) == Some("application/pdf")
                    });
                    if !pdf {
                        continue;
                    }
                    let colours: Vec<_> = [Colour::Colour, Colour::Gray, Colour::Mono]
                        .into_iter()
                        .filter(|c| profile.descendants().any(|n| scan_node(n, "ColorMode") && n.text().map(str::trim) == Some(c.wire())))
                        .collect();
                    let resolutions = discrete_dpi(profile);
                    let min = (number(source, "MinWidth").unwrap_or(1), number(source, "MinHeight").unwrap_or(1));
                    if !colours.is_empty() && !resolutions.is_empty() && width >= min.0.max(1) && height >= min.1.max(1) {
                        profiles.push(Profile { mode, min, max: (width, height), colours, resolutions });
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
        [Source::Glass, Source::Feeder, Source::Duplex].into_iter().filter(|s| self.profiles.iter().any(|p| p.mode == *s)).collect()
    }

    pub fn colours(&self, source: Source) -> Vec<Colour> {
        [Colour::Colour, Colour::Gray, Colour::Mono]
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
        self.profiles.iter().filter(|p| p.mode == s.source && p.colours.contains(&s.colour) && p.resolutions.contains(&s.dpi)).find_map(|p| {
            let (w, h) = s.paper.dimensions(p.max);
            ((p.min.0..=p.max.0).contains(&w) && (p.min.1..=p.max.1).contains(&h)).then_some((w, h))
        })
    }

    pub fn papers(&self, source: Source, colour: Colour, dpi: u32) -> Vec<Paper> {
        [Paper::Letter, Paper::A4, Paper::Legal, Paper::Full]
            .into_iter()
            .filter(|paper| self.region(Settings { source, colour, dpi, paper: *paper }).is_some())
            .collect()
    }

    pub(crate) fn ticket(&self, s: Settings) -> Result<String, String> {
        let (w, h) = self.region(s).ok_or("The scanner does not support that combination of settings.")?;
        let input = if s.source == Source::Glass { "Platen" } else { "Feeder" };
        let duplex = match s.source {
            Source::Glass => "",
            Source::Feeder => "<scan:Duplex>false</scan:Duplex>",
            Source::Duplex => "<scan:Duplex>true</scan:Duplex>",
        };
        let (version, dpi, colour) = (&self.version, s.dpi, s.colour.wire());
        Ok(format!(
            r#"<scan:ScanSettings xmlns:scan="{SCAN}" xmlns:pwg="{PWG}"><pwg:Version>{version}</pwg:Version><pwg:ScanRegions><pwg:ScanRegion><pwg:Height>{h}</pwg:Height><pwg:Width>{w}</pwg:Width><pwg:XOffset>0</pwg:XOffset><pwg:YOffset>0</pwg:YOffset></pwg:ScanRegion></pwg:ScanRegions><pwg:DocumentFormat>application/pdf</pwg:DocumentFormat><scan:DocumentFormatExt>application/pdf</scan:DocumentFormatExt><scan:ColorMode>{colour}</scan:ColorMode><scan:XResolution>{dpi}</scan:XResolution><scan:YResolution>{dpi}</scan:YResolution><pwg:InputSource>{input}</pwg:InputSource>{duplex}</scan:ScanSettings>"#
        ))
    }
}
