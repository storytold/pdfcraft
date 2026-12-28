//! Installed CJK faces for CID fonts a PDF doesn't embed.
//!
//! Acrobat and other tools often write Chinese, Japanese or Korean text with one of the Adobe
//! collections (Adobe-Japan1, GB1, CNS1, Korea1) and a font name such as `KozGoPr6N-Medium` or
//! `MSung-Light` without embedding the font. hayro maps those CIDs to Unicode itself, but it needs
//! a face to draw them with; without one the text is blank. The craft-fonts Japanese faces come
//! first (see `japanese_fallback` in `raster.rs`); this module is the last resort: one face
//! already installed on this machine, used for the viewer only (`RenderConfig::system_fonts`, off
//! for exports, printing and OCR). It is read at runtime and never embedded or shipped
//! (docs/development.md "Fonts and attribution"), Noto CJK and Source Han are left out on purpose (clean-room.md), and
//! `PDFCRAFT_SYSTEM_FONTS=0` turns it off, as for the interface font.
//!
//! A CID font of the Identity collection (`/Identity-H`, `Adobe-Identity`) has no regional
//! collection to pick a face by: its CIDs are the glyph ids of the font it names, so only that
//! very font draws it. On Windows such a font named after an installed face (`SimSun`, as Word
//! writes Chinese it doesn't embed) is drawn with that face, and only when the face carries the
//! name (#6168); any other Identity font still gets no installed face.

use std::collections::{BinaryHeap, HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use craft_pdf::interpret::font::{FallbackFontQuery, FontData};
use craft_pdf::interpret::hayro_cmap::CidFamily;
use skrifa::MetadataProvider as _;
use skrifa::string::StringId;

/// Larger files are not read: a font path is still untrusted input. CJK system faces are big
/// collections (PingFang is tens of megabytes).
const MAX_BYTES: u64 = 96 << 20;
/// Faces tried in a collection (`.ttc`).
const MAX_FACES: u32 = 32;
/// Downloaded font assets looked at per kind on macOS.
const MAX_ASSETS: usize = 512;

/// The writing system a character collection is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Script {
    Japanese,
    SimplifiedChinese,
    TraditionalChinese,
    Korean,
}

impl Script {
    /// Map the four supported Adobe CJK collections to their writing systems. Identity and
    /// custom collections provide no regional hint and cannot select an installed face here.
    fn of(family: &CidFamily) -> Option<Self> {
        match family {
            CidFamily::AdobeJapan1 => Some(Self::Japanese),
            CidFamily::AdobeGB1 => Some(Self::SimplifiedChinese),
            CidFamily::AdobeCNS1 => Some(Self::TraditionalChinese),
            CidFamily::AdobeKorea1 => Some(Self::Korean),
            CidFamily::AdobeIdentity | CidFamily::Custom { .. } => None,
        }
    }

    /// A character the face must have to be worth using. Each is common and not shared by the
    /// other scripts' faces: 物 (Japanese; also Chinese, so it only rules out Latin-only faces),
    /// 欢 (Simplified only), 說 (Traditional only), 한 (Hangul).
    fn probe(self) -> char {
        match self {
            Self::Japanese => '\u{7269}',
            Self::SimplifiedChinese => '\u{6B22}',
            Self::TraditionalChinese => '\u{8AAA}',
            Self::Korean => '\u{D55C}',
        }
    }
}

/// One installed file and the words (in a face's family name) that pick the face for the right
/// region out of a collection that holds several (PingFang SC, TC and HK share one file).
struct Candidate {
    path: PathBuf,
    region: &'static [&'static str],
}

/// Keep named Windows body, heading, calligraphic and FangSong faces distinct. A cache keyed only
/// by script and weight would make the first Chinese font on a page stand in for all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ChineseFamily {
    Default,
    Song,
    Hei,
    Kai,
    FangSong,
}

impl ChineseFamily {
    /// The family a font name asks for: the Windows and Founder (方正) names that Chinese PDFs,
    /// CNKI papers in particular, use without embedding the font. FangSong is tested first, as
    /// its names contain "song" too. Founder PostScript names are matched by prefix (`FZSSK--GBK1-0`
    /// is 方正书宋, `FZXBSK--GBK1-0` 方正小标宋, `FZHTK--GBK1-0` 方正黑体, `FZKTK--GBK1-0` 方正楷体,
    /// `FZFSK--GBK1-0` 方正仿宋).
    fn of(name: &str) -> Self {
        // Match the actual PostScript name so Founder prefixes work for subsets too.
        let name = without_subset_tag(name).to_ascii_lowercase();
        let has = |hints: &[&str]| hints.iter().any(|hint| name.contains(hint));
        let starts = |prefixes: &[&str]| prefixes.iter().any(|p| name.starts_with(p));
        if has(&["fangsong", "simfang", "仿宋"]) || starts(&["fzfs"]) {
            Self::FangSong
        } else if has(&["simsun", "stsong", "songti", "song", "宋"]) || starts(&["fzss", "fzbs", "fzxbs", "fzcs"]) {
            Self::Song
        } else if has(&["simhei", "stheiti", "stxihei", "heiti", "黑"]) || starts(&["fzht", "fzhei", "fzlth", "fzdh"]) {
            Self::Hei
        } else if has(&["kaiti", "stkaiti", "kai", "楷"]) || starts(&["fzkt", "fzkai"]) {
            Self::Kai
        } else {
            Self::Default
        }
    }
}

/// `name` without the six uppercase ASCII letters and `+` a PDF subset name starts with.
fn without_subset_tag(name: &str) -> &str {
    match name.split_once('+') {
        Some((tag, family)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) => family,
        _ => name,
    }
}

/// Installed Windows faces an Identity CID font, or one of a producer's own collection, may name,
/// by the name a PDF gives them and the file in the Fonts folder that holds them. The file is only
/// where to look: the face drawn is the one in it that carries the name ([`named_face_in`]).
const WINDOWS_NAMED_FACES: &[(&str, &str)] = &[
    ("SimSun", "simsun.ttc"),
    ("NSimSun", "simsun.ttc"),
    ("SimHei", "simhei.ttf"),
    ("KaiTi", "simkai.ttf"),
    ("FangSong", "simfang.ttf"),
    ("MingLiU", "mingliu.ttc"),
    ("PMingLiU", "mingliu.ttc"),
    ("MingLiU_HKSCS", "mingliu.ttc"),
    ("DFKai-SB", "kaiu.ttf"),
    ("MicrosoftYaHei", "msyh.ttc"),
    ("MicrosoftYaHei-Bold", "msyhbd.ttc"),
    ("MicrosoftJhengHei", "msjh.ttc"),
    ("MicrosoftJhengHeiRegular", "msjh.ttc"),
    ("MicrosoftJhengHeiBold", "msjhbd.ttc"),
    ("MS-Mincho", "msmincho.ttc"),
    ("MS-PMincho", "msmincho.ttc"),
    ("MS-Gothic", "msgothic.ttc"),
    ("MS-PGothic", "msgothic.ttc"),
    ("MS-UIGothic", "msgothic.ttc"),
    ("MalgunGothic", "malgun.ttf"),
    ("Gulim", "gulim.ttc"),
    ("Batang", "batang.ttc"),
    ("ArialMT", "arial.ttf"),
    ("Arial", "arial.ttf"),
    ("Arial-BoldMT", "arialbd.ttf"),
    ("Arial-ItalicMT", "ariali.ttf"),
    ("Arial-BoldItalicMT", "arialbi.ttf"),
    ("TimesNewRomanPSMT", "times.ttf"),
    ("TimesNewRoman", "times.ttf"),
    ("TimesNewRomanPS-BoldMT", "timesbd.ttf"),
    ("TimesNewRomanPS-ItalicMT", "timesi.ttf"),
    ("TimesNewRomanPS-BoldItalicMT", "timesbi.ttf"),
];

/// Listed families whose bold is a face of its own, in a file of its own. Windows draws a bold
/// request for such a family (a PDF writes it as `MicrosoftJhengHei,Bold`) with that face when its
/// file is installed, so the font's CIDs are the bold face's glyph ids, which differ from the
/// regular face's. For the other listed families, bold is the regular face emboldened.
const WINDOWS_BOLD_FACES: &[(&str, &str)] = &[
    ("MicrosoftYaHei", "msyhbd.ttc"),
    ("MicrosoftJhengHei", "msjhbd.ttc"),
    ("MalgunGothic", "malgunbd.ttf"),
    ("Arial", "arialbd.ttf"),
    ("TimesNewRoman", "timesbd.ttf"),
];

/// Listed names whose italic is a face of its own that a `,Italic`-style suffix asks for. The
/// italic face numbers its glyphs differently and is drawn slanted, so such a request gets no
/// installed face here and keeps the standard substitute.
const WINDOWS_SEPARATE_ITALIC: &[&str] = &["Arial", "ArialMT", "TimesNewRoman", "TimesNewRomanPSMT"];

/// How a font name is compared with a face's names: without a subset tag or a `,Bold`-style
/// suffix (which [`asks_for_bold`] reads), ASCII letters and digits only, in lower case, so
/// `MS-Mincho` is the face named `MS Mincho`. `None` when nothing is left (a name in another
/// script), which then matches no face.
fn face_key(name: &str) -> Option<String> {
    let name = without_subset_tag(name);
    let name = name.split_once(',').map_or(name, |(base, _)| base);
    let key: String = name.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect();
    (!key.is_empty()).then_some(key)
}

/// Whether `name` asks for its face in bold with a `,Bold`-style suffix (`,Bold`, `,BoldItalic`).
fn asks_for_bold(name: &str) -> bool {
    without_subset_tag(name).split_once(',').is_some_and(|(_, style)| style.to_ascii_lowercase().contains("bold"))
}

/// Whether `name` asks for its face in italic with a `,Italic`-style suffix (`,Italic`,
/// `,BoldItalic`).
fn asks_for_italic(name: &str) -> bool {
    without_subset_tag(name).split_once(',').is_some_and(|(_, style)| style.to_ascii_lowercase().contains("italic"))
}

/// The face, in `dir`, that the Identity CID font named `name` was made with, as `(bytes, face
/// index)`: the file `table` gives for the name, and in it the face whose PostScript or family
/// name is that name. A `,Bold` name of a family `bold` lists is looked for in its bold file
/// first, as the face whose family (or typographic family) is the name or whose PostScript or
/// family name is the name with `Bold`; only when that file is missing is it the regular face.
/// `None` for a name the table doesn't list, a missing or unusable file, or a file without a face
/// of that name: the font's CIDs are that face's glyph ids, so another face (another region,
/// weight or version under another name) would draw unrelated glyphs.
fn named_face_in(name: &str, dir: &Path, table: &[(&str, &str)], bold: &[(&str, &str)]) -> Option<(Arc<Vec<u8>>, u32)> {
    let key = face_key(name)?;
    let listed =
        |table: &[(&str, &str)]| table.iter().find(|(listed, _)| face_key(listed).as_deref() == Some(key.as_str())).map(|(_, file)| dir.join(file));
    if asks_for_bold(name)
        && let Some(bytes) = listed(bold).and_then(|path| file_bytes(&path))
    {
        // The bold file is installed, so it holds the face the CIDs number; the regular face
        // would draw other characters.
        let bold_key = format!("{key}bold");
        let index =
            face_named(&bytes, |id, n| n == bold_key || (n == key && matches!(id, StringId::FAMILY_NAME | StringId::TYPOGRAPHIC_FAMILY_NAME)))?;
        return Some((bytes, index));
    }
    let bytes = file_bytes(&listed(table)?)?;
    let index = face_named(&bytes, |id, n| n == key && matches!(id, StringId::POSTSCRIPT_NAME | StringId::FAMILY_NAME))?;
    Some((bytes, index))
}

/// The index of the first face in `bytes` with a PostScript, family or typographic family name
/// whose [`face_key`] `wanted` accepts for that kind of name.
fn face_named(bytes: &[u8], wanted: impl Fn(StringId, &str) -> bool) -> Option<u32> {
    (0..MAX_FACES).find(|&index| {
        let Ok(font) = skrifa::FontRef::from_index(bytes, index) else { return false };
        [StringId::POSTSCRIPT_NAME, StringId::FAMILY_NAME, StringId::TYPOGRAPHIC_FAMILY_NAME]
            .into_iter()
            .any(|id| font.localized_strings(id).any(|n| face_key(&n.chars().collect::<String>()).is_some_and(|n| wanted(id, &n))))
    })
}

/// The installed face to draw a CID font of `query`'s collection with, as `(data, face index)`.
/// `None` when it is turned off, the collection isn't one of the four, or nothing fits; for the
/// Identity collection or a producer's own, whose CIDs are glyph ids of the font they name, when
/// the font doesn't name an installed Windows face ([`named_face_in`]).
pub(crate) fn fallback(query: &FallbackFontQuery) -> Option<(FontData, u32)> {
    if cfg!(target_arch = "wasm32") || std::env::var_os("PDFCRAFT_SYSTEM_FONTS").is_some_and(|v| v == "0") {
        return None;
    }
    let collection = &query.character_collection.as_ref()?.family;
    if matches!(collection, CidFamily::AdobeIdentity | CidFamily::Custom { .. }) {
        if !cfg!(windows) {
            return None;
        }
        let name = query.post_script_name.as_deref()?;
        let key = face_key(name)?;
        // Keyed by a name the table lists and whether it asks for bold, so the cache holds at
        // most two entries per listed face, and a bold face is never taken for the regular one.
        let is_key = |listed: &str| face_key(listed).as_deref() == Some(key.as_str());
        if !WINDOWS_NAMED_FACES.iter().any(|(listed, _)| is_key(listed))
            || (asks_for_italic(name) && WINDOWS_SEPARATE_ITALIC.iter().any(|listed| is_key(listed)))
        {
            return None;
        }
        type Named = HashMap<(String, bool), Option<(Arc<Vec<u8>>, u32)>>;
        static NAMED: Mutex<Option<Named>> = Mutex::new(None);
        let mut named = NAMED.lock().unwrap_or_else(PoisonError::into_inner);
        let found = named.get_or_insert_with(HashMap::new).entry((key, asks_for_bold(name))).or_insert_with(|| {
            named_face_in(name, &windows_fonts(), WINDOWS_NAMED_FACES, WINDOWS_BOLD_FACES).inspect(|(_, index)| {
                log::info!("installed face for the Identity CID font {name}: face {index}");
            })
        });
        return found.as_ref().map(|(bytes, index)| (Arc::clone(bytes) as FontData, *index));
    }
    let script = Script::of(collection)?;
    let bold = query.is_bold || query.font_weight >= 600;
    let family = ChineseFamily::of(query.post_script_name.as_deref().unwrap_or_default());
    /// A face file and the index of the chosen face in it, or `None` when nothing fits.
    type Face = Option<(Arc<Vec<u8>>, u32)>;
    type Faces = HashMap<(Script, bool, ChineseFamily), Face>;
    static CACHE: Mutex<Option<Faces>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    let found = cache.get_or_insert_with(HashMap::new).entry((script, bold, family)).or_insert_with(|| {
        candidates(script, family, bold).iter().find_map(|c| {
            read(c, script.probe(), bold).inspect(|(_, index)| {
                log::info!("CJK font fallback for {script:?}/{family:?}: {} (face {index})", c.path.display());
            })
        })
    });
    found.as_ref().map(|(bytes, index)| (Arc::clone(bytes) as FontData, *index))
}

/// Read a candidate through the bounded file cache and select a face that maps `probe`,
/// preferring the requested region and weight. Unreadable files and unsuitable faces return
/// `None`, allowing the caller to try the next candidate without changing the PDF.
fn read(candidate: &Candidate, probe: char, bold: bool) -> Option<(Arc<Vec<u8>>, u32)> {
    let bytes = file_bytes(&candidate.path)?;
    let index = pick_face(&bytes, probe, candidate.region, bold)?;
    Some((bytes, index))
}

/// The bytes of an installed font file, read once for the whole process and shared: a collection
/// such as `PingFang.ttc` is tens of megabytes and is the candidate of several scripts and both
/// weights, so the per-script cache keeps only a handle and a face index. A file that cannot be
/// used is remembered too, so it is not tried again for every script or family.
fn file_bytes(path: &Path) -> Option<Arc<Vec<u8>>> {
    /// The bytes of each file tried, or `None` for one that cannot be used.
    type Files = HashMap<PathBuf, Option<Arc<Vec<u8>>>>;
    static FILES: Mutex<Option<Files>> = Mutex::new(None);
    let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
    files.get_or_insert_with(HashMap::new).entry(path.to_path_buf()).or_insert_with(|| read_file(path, MAX_BYTES).map(Arc::new)).clone()
}

/// A regular file of at most `max` bytes, or `None`: a font path is untrusted input.
fn read_file(path: &Path, max: u64) -> Option<Vec<u8>> {
    // Reject special files before opening them (in particular a FIFO can block on open).
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    // Bound the actual read too: the file can grow after the metadata check.
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1)).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// The best face of the file that parses and maps `probe`: the region's face when the file has
/// one, then the regular (or, for bold text, the semibold or bold) weight, then the first.
fn pick_face(bytes: &[u8], probe: char, region: &[&str], bold: bool) -> Option<u32> {
    let mut best: Option<(u32, u32)> = None;
    for index in 0..MAX_FACES {
        let Ok(font) = skrifa::FontRef::from_index(bytes, index) else { continue };
        if font.charmap().map(probe).is_none() {
            continue;
        }
        let names = |id: StringId| font.localized_strings(id).map(|s| s.chars().collect::<String>()).collect::<Vec<_>>();
        let family = names(StringId::FAMILY_NAME).join(" ");
        let style = names(StringId::SUBFAMILY_NAME).join(" ").to_ascii_lowercase();
        let mut score = 1;
        if region.iter().any(|r| family.split_whitespace().any(|w| w == *r)) {
            score += 4;
        }
        let weighty = style.contains("bold") || style.contains("semibold") || style.contains("heavy");
        let plain = style.is_empty() || style.contains("regular") || style.contains("normal") || style.contains("medium") && !bold;
        if (bold && weighty) || (!bold && plain && !weighty) {
            score += 2;
        }
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((index, score));
        }
    }
    best.map(|(index, _)| index)
}

/// List installed-font paths in preference order, with regional face-name hints for collections.
/// Windows Simplified Chinese first tries the named document family; its generic list also
/// prefers a bold face for bold requests. macOS includes bounded downloaded-font locations. Linux
/// also finds those fixed names, and the Windows ones, anywhere in the font folders (bounded).
/// Only fixed platform filenames are used: a PDF font name never becomes a filesystem path.
fn candidates(script: Script, family: ChineseFamily, bold: bool) -> Vec<Candidate> {
    let region: &'static [&'static str] = match script {
        Script::Japanese => &["JP", "Japanese"],
        Script::SimplifiedChinese => &["SC", "GB"],
        Script::TraditionalChinese => &["TC", "HK", "CNS"],
        Script::Korean => &["KR", "Korean"],
    };
    let files: Vec<PathBuf> = if cfg!(windows) {
        let dir = windows_fonts();
        let names: &[&str] = match script {
            Script::Japanese => &["YuGothR.ttc", "meiryo.ttc", "msgothic.ttc"],
            Script::SimplifiedChinese => match family {
                ChineseFamily::Song => &["simsun.ttc", "msyh.ttc", "msjh.ttc"],
                ChineseFamily::Hei => &["simhei.ttf", "msyh.ttc", "simsun.ttc", "msjh.ttc"],
                ChineseFamily::Kai => &["simkai.ttf", "simsun.ttc", "msyh.ttc", "msjh.ttc"],
                ChineseFamily::FangSong => &["simfang.ttf", "simsun.ttc", "msyh.ttc", "msjh.ttc"],
                ChineseFamily::Default if bold => &["msyhbd.ttc", "msyh.ttc", "simsun.ttc", "msjh.ttc"],
                ChineseFamily::Default => &["msyh.ttc", "simsun.ttc", "msjh.ttc"],
            },
            Script::TraditionalChinese => &["msjh.ttc", "mingliu.ttc", "msyh.ttc"],
            Script::Korean => &["malgun.ttf", "gulim.ttc"],
        };
        names.iter().map(|f| dir.join(f)).collect()
    } else if cfg!(target_os = "macos") {
        let names: &[&str] = match script {
            Script::Japanese => &["ヒラギノ角ゴシック W3.ttc", "Hiragino Sans GB.ttc", "PingFang.ttc"],
            Script::SimplifiedChinese => &["PingFang.ttc", "Hiragino Sans GB.ttc", "STHeiti Light.ttc"],
            Script::TraditionalChinese => &["PingFang.ttc", "STHeiti Light.ttc", "Hiragino Sans GB.ttc"],
            Script::Korean => &["AppleSDGothicNeo.ttc", "AppleGothic.ttf", "PingFang.ttc"],
        };
        // The system folder first, then the downloaded font assets: on recent macOS a face such as
        // PingFang lives in `/System/Library/AssetsV2/com_apple_MobileAsset_Font*/<id>.asset/AssetData`.
        let mut dirs = vec![PathBuf::from("/System/Library/Fonts")];
        dirs.extend(macos_font_asset_dirs().iter().cloned());
        names.iter().flat_map(|f| dirs.iter().map(move |d| d.join(f))).collect()
    } else {
        let names: &[&str] = match script {
            Script::Korean => {
                &["truetype/nanum/NanumGothic.ttf", "nanum/NanumGothic.ttf", "truetype/baekmuk/gulim.ttf", "truetype/unfonts-core/UnDotum.ttf"]
            }
            Script::Japanese => &[
                "truetype/fonts-japanese-gothic.ttf",
                "ipa-gothic/ipag.ttf",
                "truetype/takao-gothic/TakaoGothic.ttf",
                "truetype/vlgothic/VL-Gothic-Regular.ttf",
            ],
            Script::SimplifiedChinese | Script::TraditionalChinese => &[
                "truetype/wqy/wqy-microhei.ttc",
                "wenquanyi/wqy-microhei/wqy-microhei.ttc",
                "wqy-microhei/wqy-microhei.ttc",
                "truetype/wqy/wqy-zenhei.ttc",
                "wenquanyi/wqy-zenhei/wqy-zenhei.ttc",
                "wqy-zenhei/wqy-zenhei.ttc",
                "truetype/droid/DroidSansFallbackFull.ttf",
                "google-droid-sans-fonts/DroidSansFallbackFull.ttf",
                "truetype/arphic/uming.ttc",
                "arphic-uming/uming.ttc",
            ],
        };
        let fixed = ["/usr/share/fonts", "/usr/local/share/fonts"].iter().flat_map(|dir| names.iter().map(move |f| Path::new(dir).join(f)));
        let mut files = unix_named(script, family, unix_installed());
        files.extend(fixed);
        files.extend(unix_found(names.iter().filter_map(|n| n.rsplit('/').next()), unix_installed()));
        files.extend(unix_found(windows_names(script, family, bold).iter().copied(), unix_installed()));
        files
    };
    // The same file can come from several lists (a fixed path the scan also finds, a name both the
    // family and the script list); trying it again would only parse its faces again.
    let mut seen = HashSet::new();
    files.into_iter().filter(|path| seen.insert(path.clone())).map(|path| Candidate { path, region }).collect()
}

/// Windows file names of the faces a Chinese document family names, which Linux users often copy
/// into a font folder (#7285). They come before the generic list, as on Windows.
fn windows_family_names(script: Script, family: ChineseFamily) -> &'static [&'static str] {
    match (script, family) {
        (Script::SimplifiedChinese, ChineseFamily::Song) => &["simsun.ttc", "simsun.ttf"],
        (Script::SimplifiedChinese, ChineseFamily::Hei) => &["simhei.ttf"],
        (Script::SimplifiedChinese, ChineseFamily::Kai) => &["simkai.ttf"],
        (Script::SimplifiedChinese, ChineseFamily::FangSong) => &["simfang.ttf"],
        _ => &[],
    }
}

/// Windows file names of a script's faces, tried on Linux after the distribution's own faces. As
/// on Windows, a bold request with no named Chinese family tries YaHei Bold's file first.
fn windows_names(script: Script, family: ChineseFamily, bold: bool) -> &'static [&'static str] {
    match script {
        Script::Japanese => &["YuGothR.ttc", "meiryo.ttc", "msgothic.ttc"],
        Script::SimplifiedChinese if bold && family == ChineseFamily::Default => {
            &["msyhbd.ttc", "msyh.ttc", "simsun.ttc", "simsun.ttf", "simhei.ttf", "simkai.ttf", "simfang.ttf", "msjh.ttc"]
        }
        Script::SimplifiedChinese => &["msyh.ttc", "simsun.ttc", "simsun.ttf", "simhei.ttf", "simkai.ttf", "simfang.ttf", "msjh.ttc"],
        Script::TraditionalChinese => &["msjh.ttc", "mingliu.ttc", "msyh.ttc"],
        Script::Korean => &["malgun.ttf", "gulim.ttc"],
    }
}

/// The installed files of the named Chinese family, found anywhere in the font folders.
fn unix_named(script: Script, family: ChineseFamily, found: &HashMap<String, Vec<PathBuf>>) -> Vec<PathBuf> {
    unix_found(windows_family_names(script, family).iter().copied(), found)
}

/// The installed files with these names (compared without case), in the order given. A name with
/// several copies yields each copy in search order, so a copy that can't be read falls through to
/// the next.
fn unix_found<'a>(names: impl Iterator<Item = &'a str>, found: &HashMap<String, Vec<PathBuf>>) -> Vec<PathBuf> {
    names.flat_map(|n| found.get(&n.to_lowercase()).into_iter().flatten().cloned()).collect()
}

/// Limits of the search of the Unix font folders: they can be large, and a symbolic link can loop
/// back on a folder, so the depth is bounded, and so are the entries kept for each font folder
/// searched (its root and everything below it). A folder's listing still walks all of its
/// entries, but holds at most the entries left in that budget.
const MAX_SCAN_DEPTH: u32 = 6;
const MAX_SCAN_ENTRIES: usize = 50_000;

/// The font files in the Unix font folders, searched once: lower-cased file name to its paths,
/// in search order.
fn unix_installed() -> &'static HashMap<String, Vec<PathBuf>> {
    static FOUND: OnceLock<HashMap<String, Vec<PathBuf>>> = OnceLock::new();
    FOUND.get_or_init(|| scan_font_dirs(&unix_font_dirs(), MAX_SCAN_ENTRIES))
}

/// The folders fontconfig's default configuration reads: the system and local ones, and the
/// user's (`$XDG_DATA_HOME/fonts`, else `~/.local/share/fonts`, and `~/.fonts`). Users install
/// fonts by hand into any of them, often in a subfolder of their own (#7285).
fn unix_font_dirs() -> Vec<PathBuf> {
    let absolute = |v: std::ffi::OsString| Some(PathBuf::from(v)).filter(|p| p.is_absolute());
    let home = std::env::var_os("HOME").and_then(absolute);
    let data = std::env::var_os("XDG_DATA_HOME").and_then(absolute).or_else(|| home.as_ref().map(|h| h.join(".local/share")));
    let mut dirs = vec![PathBuf::from("/usr/share/fonts"), PathBuf::from("/usr/local/share/fonts")];
    dirs.extend(data.map(|d| d.join("fonts")));
    dirs.extend(home.map(|h| h.join(".fonts")));
    dirs
}

/// Every `.ttf` and `.ttc` file under `roots`, by lower-cased file name. Paths are kept in search
/// order: roots in order, and each folder's entries sorted, so the choice doesn't depend on disk
/// order and every copy of a name can be tried. Each root has `max_entries` entries of its own,
/// so a large system folder can't leave the user's folders unsearched; a folder that runs past
/// what its root has left keeps its first entries in sorted order, so which ones are kept is
/// deterministic too.
fn scan_font_dirs(roots: &[PathBuf], max_entries: usize) -> HashMap<String, Vec<PathBuf>> {
    /// The greatest remaining depth each real folder has been explored to.
    type Explored = HashMap<PathBuf, u32>;
    /// What has been read of each real folder: its kept subfolders, how many of its first
    /// entries (in sorted order) were kept, and whether that was all of them. A listing cut short
    /// by one root's budget is continued by a later root that reaches the folder with budget left.
    type Listed = HashMap<PathBuf, Listing>;
    struct Listing {
        subdirs: Vec<PathBuf>,
        kept: usize,
        complete: bool,
    }

    /// The first `keep` entries of `dir` in sorted order, and whether those were all of its
    /// entries. Only that many paths are held at a time, however many entries the folder has, and
    /// the same ones are kept on every run whatever order the disk lists them in.
    fn first_entries(dir: &Path, keep: usize) -> (Vec<PathBuf>, bool) {
        let Ok(entries) = std::fs::read_dir(dir) else { return (Vec::new(), true) };
        let mut first = BinaryHeap::new();
        let mut complete = true;
        for path in entries.flatten().map(|entry| entry.path()) {
            if first.len() < keep {
                first.push(path);
            } else {
                complete = false;
                if first.peek().is_some_and(|last| path < *last) {
                    first.pop();
                    first.push(path);
                }
            }
        }
        (first.into_sorted_vec(), complete)
    }

    /// The real folders whose search was cut short somewhere below them, by the budget of the
    /// root that reached them: a subfolder it had no room to read, or a listing it had no room
    /// to finish. A later root with budget left searches them again.
    type Partial = HashSet<PathBuf>;
    /// The state shared by the walk of every root.
    struct Scan {
        explored: Explored,
        listed: Listed,
        partial: Partial,
        found: HashMap<String, Vec<PathBuf>>,
    }

    /// Add the font files of `dir` and its subfolders down to `depth` more levels. `false` when
    /// the budget stopped some of that: an entry or a subfolder left unread.
    fn walk(dir: &Path, depth: u32, budget: &mut usize, scan: &mut Scan) -> bool {
        // A folder reached through a symbolic link is still a folder, so a link back to one
        // already walked would read its entries again at every level and spend the budget on
        // them, leaving the rest of the root unsearched. Each real folder is read once, and
        // explored only as far as it hasn't been already: a folder a link reached with no depth
        // left is still searched from its own root, which has more.
        let Ok(real) = std::fs::canonicalize(dir) else { return true };
        // A folder cut short by an earlier root's budget is the exception: a root with budget
        // left continues it (that root's budget is what is left, so a loop within one root, whose
        // budget is spent, still stops here). The folder leaves the set while it is walked, so a
        // link back to it from below stops there; it returns to it if this walk is cut short too.
        let partial = scan.partial.contains(&real);
        if explored_to(&scan.explored, &real, depth) && !(partial && *budget > 0) {
            return !partial;
        }
        // With nothing left in the budget no entry would be kept, so a folder not yet read isn't
        // read, and isn't marked explored: another root, with a budget of its own, may reach it.
        if *budget == 0 && !scan.listed.contains_key(&real) {
            return false;
        }
        let reached = scan.explored.entry(real.clone()).or_insert(depth);
        *reached = (*reached).max(depth);
        scan.partial.remove(&real);
        let listing = scan.listed.entry(real.clone()).or_insert(Listing { subdirs: Vec::new(), kept: 0, complete: false });
        if !listing.complete {
            // The entries already kept are the first of the sorted entries, so only those after
            // them are new, and only they spend this root's budget.
            let (paths, complete) = first_entries(dir, listing.kept + *budget);
            let new = paths.get(listing.kept..).unwrap_or_default();
            *budget -= new.len();
            // One look at each new entry: a folder is walked below, anything else is a font when
            // its name says so. Each file is added once; a later, deeper visit only continues
            // below the folders.
            for path in new {
                if path.is_dir() {
                    listing.subdirs.push(path.clone());
                } else if let Some(name) = font_file_name(path) {
                    scan.found.entry(name).or_default().push(path.clone());
                }
            }
            listing.kept += new.len();
            listing.complete = complete;
        }
        let mut whole = listing.complete;
        let subdirs = listing.subdirs.clone();
        if depth > 0 {
            for path in &subdirs {
                whole &= walk(path, depth - 1, budget, scan);
            }
        }
        if !whole {
            scan.partial.insert(real);
        }
        whole
    }
    /// Whether `real` has been explored to at least `depth` remaining levels.
    fn explored_to(explored: &Explored, real: &Path, depth: u32) -> bool {
        explored.get(real).is_some_and(|&reached| reached >= depth)
    }
    let mut scan = Scan { explored: Explored::new(), listed: Listed::new(), partial: Partial::new(), found: HashMap::new() };
    for root in roots {
        let mut budget = max_entries;
        walk(root, MAX_SCAN_DEPTH, &mut budget, &mut scan);
    }
    scan.found
}

/// The lower-cased file name of `path` when it is a `.ttf` or `.ttc` file name.
fn font_file_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.to_lowercase();
    (name.ends_with(".ttf") || name.ends_with(".ttc")).then_some(name)
}

/// The `AssetData` folders of the downloaded font assets of macOS, found once. The ids in their
/// names change with each asset version, so they are listed rather than named; at most
/// [`MAX_ASSETS`] are looked at.
fn macos_font_asset_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let root = Path::new("/System/Library/AssetsV2");
        let Ok(kinds) = std::fs::read_dir(root) else { return Vec::new() };
        let mut dirs = Vec::new();
        for kind in kinds.flatten().filter(|k| k.file_name().to_string_lossy().starts_with("com_apple_MobileAsset_Font")) {
            let Ok(assets) = std::fs::read_dir(kind.path()) else { continue };
            for asset in assets.flatten().take(MAX_ASSETS) {
                let data = asset.path().join("AssetData");
                if data.is_dir() {
                    dirs.push(data);
                }
            }
        }
        dirs
    })
}

/// Locate the Windows Fonts directory using `WINDIR`, then `SystemRoot`, then `C:\Windows`.
/// This only constructs the path; candidate reads still enforce regular-file and size limits.
fn windows_fonts() -> PathBuf {
    let dir = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")).map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    dir.join("Fonts")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCRIPTS: [Script; 4] = [Script::Japanese, Script::SimplifiedChinese, Script::TraditionalChinese, Script::Korean];

    /// Standard, localized and subset-prefixed names retain their Chinese family hint;
    /// unrelated Latin names and generic YaHei requests use the default candidate list.
    #[test]
    fn chinese_family_hints_include_subset_and_localized_names() {
        for name in ["SimSun", "ABCDEF+SimSun", "STSong-Light", "宋体"] {
            assert_eq!(ChineseFamily::of(name), ChineseFamily::Song, "{name}");
        }
        for name in ["SimHei", "STHeiti", "黑体"] {
            assert_eq!(ChineseFamily::of(name), ChineseFamily::Hei, "{name}");
        }
        for name in ["KaiTi", "STKaiti", "楷体"] {
            assert_eq!(ChineseFamily::of(name), ChineseFamily::Kai, "{name}");
        }
        assert_eq!(ChineseFamily::of("Helvetica"), ChineseFamily::Default);
        assert_eq!(ChineseFamily::of("MicrosoftYaHei"), ChineseFamily::Default);
    }

    /// FangSong names contain "song" and must not become Song; Founder (方正) names in CNKI papers
    /// pick the matching installed family instead of YaHei for everything (#3587).
    #[test]
    fn fangsong_and_founder_names_pick_their_family() {
        for name in ["FangSong", "FangSong_GB2312", "STFangsong", "SimFang", "仿宋", "FZFSK--GBK1-0", "ABCDEF+FZFSK--GBK1-0"] {
            assert_eq!(ChineseFamily::of(name), ChineseFamily::FangSong, "{name}");
        }
        for name in ["FZSSK--GBK1-0", "FZBSK--GBK1-0", "FZXBSK--GBK1-0", "FZShuSong-Z01", "STZhongsong", "NSimSun", "ABCDEF+FZSSK--GBK1-0"] {
            assert_eq!(ChineseFamily::of(name), ChineseFamily::Song, "{name}");
        }
        for name in ["FZHTK--GBK1-0", "FZLTHJW--GB1-0", "STXihei", "ABCDEF+FZHTK--GBK1-0"] {
            assert_eq!(ChineseFamily::of(name), ChineseFamily::Hei, "{name}");
        }
        for name in ["FZKTK--GBK1-0", "KaiTi_GB2312", "ABCDEF+FZKTK--GBK1-0"] {
            assert_eq!(ChineseFamily::of(name), ChineseFamily::Kai, "{name}");
        }
    }

    /// Every family has a Windows list that ends in faces any Chinese Windows has, so a missing
    /// named face still draws the text.
    #[cfg(windows)]
    #[test]
    fn every_windows_chinese_family_falls_back_to_common_faces() {
        for family in [ChineseFamily::Default, ChineseFamily::Song, ChineseFamily::Hei, ChineseFamily::Kai, ChineseFamily::FangSong] {
            let list = candidates(Script::SimplifiedChinese, family, false);
            assert!(list.iter().any(|c| c.path.ends_with("msyh.ttc")), "{family:?}");
        }
        let fangsong = candidates(Script::SimplifiedChinese, ChineseFamily::FangSong, false);
        assert!(fangsong.first().is_some_and(|c| c.path.ends_with("simfang.ttf")));
    }

    /// Invalid font bytes, missing paths and directories produce no candidate face rather
    /// than preventing the resolver from trying a later installed font.
    #[test]
    fn broken_and_missing_files_are_skipped() {
        assert_eq!(pick_face(b"", '\u{7269}', &[], false), None);
        assert_eq!(pick_face(b"not a font at all", '\u{7269}', &[], false), None);
        assert_eq!(pick_face(&[0u8; 4096], '\u{7269}', &[], false), None);
        let missing = Candidate { path: PathBuf::from("definitely/not/here.ttc"), region: &[] };
        assert!(read(&missing, '\u{7269}', false).is_none());
        // A directory is not a font.
        let dir = Candidate { path: std::env::temp_dir(), region: &[] };
        assert!(read(&dir, '\u{7269}', false).is_none());
    }

    /// The files are bounded by `max`: a larger one is not read.
    #[test]
    fn a_file_over_the_cap_is_not_read() {
        let inter = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/Inter-Regular.ttf"));
        assert!(read_file(inter, MAX_BYTES).is_some());
        assert!(read_file(inter, 1024).is_none());
    }

    /// Two faces drawn from one installed file (two scripts, or regular and bold) hold the same
    /// bytes, not a copy each; a file that can't be used is remembered as unusable.
    #[test]
    fn one_installed_file_is_read_once_and_shared() {
        let inter = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/Inter-Regular.ttf"));
        let first = file_bytes(inter).expect("readable");
        let second = file_bytes(inter).expect("readable");
        assert!(Arc::ptr_eq(&first, &second), "one allocation for the file");
        let missing = Path::new("definitely/not/here.ttc");
        assert!(file_bytes(missing).is_none() && file_bytes(missing).is_none());
    }

    /// A Latin-only face fails every CJK probe even though its Latin glyph remains readable,
    /// distinguishing unsupported script coverage from an unparseable font file.
    #[test]
    fn a_latin_face_is_rejected_for_every_script() {
        let inter = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
        for script in SCRIPTS {
            assert_eq!(pick_face(inter, script.probe(), &[], false), None, "{script:?}");
        }
        assert_eq!(pick_face(inter, 'A', &[], false), Some(0));
    }

    /// Platform candidates are absolute TrueType paths and exclude the font families barred
    /// by the asset policy, independently of whether those files are installed locally.
    #[test]
    fn candidates_are_absolute_font_files_without_adobe_designs() {
        for script in SCRIPTS {
            let list = candidates(script, ChineseFamily::Default, false);
            assert!(!list.is_empty(), "{script:?}");
            for c in list {
                assert!(c.path.is_absolute(), "{}", c.path.display());
                assert!(c.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("ttc")), "{}", c.path.display());
                // The file name, which names the family: the folders above it (the home folder, a
                // subfolder a font was copied into) are the user's to choose, in the system font
                // folders as in their own, and say nothing of the family.
                let rest = c.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                assert!(
                    !["notosanscjk", "notoserifcjk", "sourcehan", "source-han", "adobe", "kozuka", "minion"].iter().any(|b| rest.contains(b)),
                    "{rest}"
                );
            }
        }
    }

    /// A font name is compared without its subset tag, its `,Bold`-style suffix, punctuation or
    /// case; a name with nothing comparable left matches nothing.
    #[test]
    fn identity_font_names_are_compared_by_their_letters_and_digits() {
        for name in ["SimSun", "ABCDEF+SimSun", "SimSun,Bold", "ABCDEF+SIMSUN,BoldItalic"] {
            assert_eq!(face_key(name).as_deref(), Some("simsun"), "{name}");
        }
        assert_eq!(face_key("MS-Mincho"), face_key("MS Mincho"));
        assert_ne!(face_key("NSimSun"), face_key("SimSun"));
        assert_ne!(face_key("MS-PMincho"), face_key("MS-Mincho"));
        // Not a subset tag: five letters, or lower case.
        assert_eq!(face_key("ABCDE+SimSun").as_deref(), Some("abcdesimsun"));
        assert_eq!(face_key("abcdef+SimSun").as_deref(), Some("abcdefsimsun"));
        for name in ["", "\u{5B8B}\u{4F53}", "ABCDEF+", ",Bold", "+-_"] {
            assert_eq!(face_key(name), None, "{name:?}");
        }
        for name in ["SimSun,Bold", "ABCDEF+SimSun,BoldItalic", "MicrosoftJhengHei,bold"] {
            assert!(asks_for_bold(name), "{name}");
        }
        for name in ["SimSun", "SimSun,Italic", "MicrosoftYaHei-Bold", "ABCDEF+SimSun"] {
            assert!(!asks_for_bold(name), "{name}");
        }
    }

    /// The face an Identity font names is drawn only when the file holds a face carrying that
    /// PostScript or family name: its CIDs are that face's glyph ids, so the same file under
    /// another name, a name the table doesn't list, or a missing file draws nothing (#6168).
    #[test]
    fn an_identity_font_is_drawn_only_with_the_installed_face_it_names() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-named-face-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("inter.ttf"), include_bytes!("../../../assets/fonts/Inter-Regular.ttf")).unwrap();
        let table = [("Inter-Regular", "inter.ttf"), ("Inter", "inter.ttf"), ("SimSun", "inter.ttf"), ("Inter-Bold", "absent.ttf")];
        for name in ["Inter-Regular", "ABCDEF+Inter-Regular", "Inter-Regular,Bold", "Inter"] {
            let (bytes, index) = named_face_in(name, &dir, &table, &[]).unwrap_or_else(|| panic!("{name}"));
            assert_eq!((bytes.len(), index), (include_bytes!("../../../assets/fonts/Inter-Regular.ttf").len(), 0), "{name}");
        }
        // The file is there, but holds no face named SimSun.
        assert!(named_face_in("SimSun", &dir, &table, &[]).is_none());
        assert!(named_face_in("Inter-Bold", &dir, &table, &[]).is_none(), "a missing file");
        assert!(named_face_in("Helvetica", &dir, &table, &[]).is_none(), "a name the table doesn't list");
        assert!(named_face_in("\u{5B8B}\u{4F53}", &dir, &table, &[]).is_none(), "nothing comparable in the name");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `,Bold` name of a family with a bold face in a file of its own is drawn with that face
    /// when the file is installed: the font's CIDs are its glyph ids, and the regular face's would
    /// be other characters. Without the file, Windows emboldened the regular face, so it is that
    /// one; a bold file without the face draws nothing rather than the regular face.
    #[test]
    fn a_bold_name_draws_the_bold_face_of_its_family_where_one_is_installed() {
        const REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
        const BOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf");
        let dir = std::env::temp_dir().join(format!("pdfcraft-bold-face-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("inter.ttf"), REGULAR).unwrap();
        std::fs::write(dir.join("interbd.ttf"), BOLD).unwrap();
        std::fs::write(dir.join("mono.ttf"), include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf")).unwrap();
        let table = [("Inter", "inter.ttf")];
        let len = |name: &str, bold: &[(&str, &str)]| named_face_in(name, &dir, &table, bold).map(|(bytes, _)| bytes.len());
        let bold = [("Inter", "interbd.ttf")];
        for name in ["Inter,Bold", "ABCDEF+Inter,BoldItalic"] {
            assert_eq!(len(name, &bold), Some(BOLD.len()), "{name}: the bold face, by its typographic family");
        }
        for name in ["Inter", "Inter,Italic"] {
            assert_eq!(len(name, &bold), Some(REGULAR.len()), "{name}: the regular face");
        }
        assert_eq!(len("Inter,Bold", &[]), Some(REGULAR.len()), "a family without a bold face");
        assert_eq!(len("Inter,Bold", &[("Inter", "absent.ttf")]), Some(REGULAR.len()), "its bold file isn't installed");
        assert_eq!(len("Inter,Bold", &[("Inter", "mono.ttf")]), None, "its bold file holds no such face");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The listed Windows faces are files of the Fonts folder (plain names, TrueType), each name
    /// comparable and listed once, and none of the families the asset policy bars.
    #[test]
    fn the_named_windows_faces_are_plain_font_files() {
        let mut keys = std::collections::HashSet::new();
        for (name, file) in WINDOWS_NAMED_FACES {
            assert!(keys.insert(face_key(name).expect("comparable")), "{name} listed twice");
            let path = Path::new(file);
            assert!(path.components().count() == 1 && path.extension().is_some_and(|e| e == "ttf" || e == "ttc"), "{file}");
            let lower = file.to_lowercase();
            assert!(!["noto", "sourcehan", "adobe", "kozuka"].iter().any(|b| lower.contains(b)), "{file}");
        }
        let mut families = std::collections::HashSet::new();
        for (family, file) in WINDOWS_BOLD_FACES {
            let key = face_key(family).expect("comparable");
            assert!(keys.contains(&key), "{family}: a bold face of an unlisted family");
            assert!(families.insert(key), "{family} listed twice");
            let path = Path::new(file);
            assert!(path.components().count() == 1 && path.extension().is_some_and(|e| e == "ttf" || e == "ttc"), "{file}");
        }
    }

    /// Each listed face whose file is installed is found in that file under its own name, so a
    /// wrong file name or a file naming its face otherwise can't leave a listed face undrawn.
    /// Files Windows installs only with optional language features may be absent.
    #[cfg(windows)]
    #[test]
    fn windows_finds_each_listed_face_in_its_installed_file() {
        let dir = windows_fonts();
        let (mut checked, mut wrong) = (0, Vec::new());
        for (name, file) in WINDOWS_NAMED_FACES.iter().filter(|(_, file)| dir.join(file).is_file()) {
            checked += 1;
            let key = face_key(name);
            let named = named_face_in(name, &dir, WINDOWS_NAMED_FACES, WINDOWS_BOLD_FACES).is_some_and(|(bytes, index)| {
                skrifa::FontRef::from_index(bytes.as_ref(), index).is_ok_and(|font| {
                    [StringId::POSTSCRIPT_NAME, StringId::FAMILY_NAME]
                        .into_iter()
                        .flat_map(|id| font.localized_strings(id))
                        .any(|n| face_key(&n.chars().collect::<String>()) == key)
                })
            });
            if !named {
                wrong.push(format!("{name} in {file}"));
            }
        }
        eprintln!("{checked} of {} listed faces installed", WINDOWS_NAMED_FACES.len());
        assert!(wrong.is_empty(), "not found under their names: {wrong:?}");
    }

    /// Each listed bold face whose file is installed is what its family's `,Bold` name draws: a
    /// face of that file, not the regular face, so a wrong file name or a bold face named
    /// otherwise can't send the name back to the regular face's glyph ids.
    #[cfg(windows)]
    #[test]
    fn windows_finds_each_listed_bold_face_in_its_installed_file() {
        let dir = windows_fonts();
        let mut wrong = Vec::new();
        for (family, file) in WINDOWS_BOLD_FACES.iter().filter(|(_, file)| dir.join(file).is_file()) {
            let name = format!("{family},Bold");
            let len = std::fs::metadata(dir.join(file)).map(|m| m.len()).ok();
            let found = named_face_in(&name, &dir, WINDOWS_NAMED_FACES, WINDOWS_BOLD_FACES);
            if found.is_none_or(|(bytes, _)| Some(bytes.len() as u64) != len) {
                wrong.push(format!("{name} in {file}"));
            }
        }
        assert!(wrong.is_empty(), "not found in their bold files: {wrong:?}");
    }

    /// Identity fonts are looked up by name only on Windows, where the faces have fixed files;
    /// elsewhere they keep the standard substitute.
    #[cfg(not(windows))]
    #[test]
    fn identity_fonts_get_no_installed_face_off_windows() {
        use hayro::hayro_interpret::hayro_cmap::CharacterCollection;
        let query = FallbackFontQuery {
            post_script_name: Some("SimSun".into()),
            character_collection: Some(CharacterCollection { family: CidFamily::AdobeIdentity, supplement: 0 }),
            ..FallbackFontQuery::default()
        };
        assert!(fallback(&query).is_none());
    }

    /// On Windows a non-embedded Identity font named SimSun is drawn with the installed SimSun
    /// face itself (#6168), and one naming no installed face gets none.
    #[cfg(windows)]
    #[test]
    fn windows_draws_an_identity_font_with_the_face_it_names() {
        use hayro::hayro_interpret::hayro_cmap::CharacterCollection;
        let query = |name: &str| FallbackFontQuery {
            post_script_name: Some(name.into()),
            character_collection: Some(CharacterCollection { family: CidFamily::AdobeIdentity, supplement: 0 }),
            ..FallbackFontQuery::default()
        };
        assert!(fallback(&query("ABCDEF+NotAnInstalledFace")).is_none());
        if std::env::var_os("PDFCRAFT_SYSTEM_FONTS").is_some_and(|v| v == "0") {
            assert!(fallback(&query("ABCDEF+SimSun")).is_none(), "installed faces are turned off");
            return;
        }
        if !windows_fonts().join("simsun.ttc").is_file() {
            eprintln!("SimSun is not installed here: skipped");
            return;
        }
        let (bytes, index) = fallback(&query("ABCDEF+SimSun")).expect("installed SimSun");
        let font = skrifa::FontRef::from_index(bytes.as_ref().as_ref(), index).unwrap();
        let names: Vec<String> = [StringId::POSTSCRIPT_NAME, StringId::FAMILY_NAME]
            .into_iter()
            .flat_map(|id| font.localized_strings(id))
            .map(|n| n.chars().collect())
            .collect();
        assert!(names.iter().any(|n| face_key(n).as_deref() == Some("simsun")), "{names:?}");
    }

    /// SimSun, SimHei and KaiTi copied by hand into a subfolder of a font folder, with whatever
    /// case their names have, are found and come first for the families a GBK invoice names;
    /// before #7285 only a few fixed distribution paths were tried, so the text drew as boxes.
    #[test]
    fn hand_installed_chinese_families_are_found_in_font_subfolders() {
        let root = std::env::temp_dir().join(format!("pdfcraft-7285-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = |rel: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"font").unwrap();
            path
        };
        let simsun = file("local/windows/SimSun.ttc");
        let simhei = file("local/windows/SIMHEI.TTF");
        let simkai = file("user/zh/simkai.ttf");
        let wqy = file("local/wqy/wqy-zenhei.ttc");
        file("local/readme.txt");
        // Below the depth bound: not looked at.
        file(&format!("user/{}/simfang.ttf", ["d"; MAX_SCAN_DEPTH as usize + 1].join("/")));
        let found = scan_font_dirs(&[root.join("local"), root.join("user"), root.join("missing")], MAX_SCAN_ENTRIES);
        let _ = std::fs::remove_dir_all(&root);

        let gb = Script::SimplifiedChinese;
        assert_eq!(unix_named(gb, ChineseFamily::Song, &found), std::slice::from_ref(&simsun));
        assert_eq!(unix_named(gb, ChineseFamily::Hei, &found), [simhei]);
        assert_eq!(unix_named(gb, ChineseFamily::Kai, &found), [simkai]);
        assert!(unix_named(gb, ChineseFamily::FangSong, &found).is_empty(), "too deep");
        assert!(unix_named(gb, ChineseFamily::Default, &found).is_empty());
        assert_eq!(unix_found(["wqy-zenhei.ttc"].into_iter(), &found), [wqy]);
        assert!(unix_found(windows_names(gb, ChineseFamily::Default, false).iter().copied(), &found).contains(&simsun));
        assert!(!found.contains_key("readme.txt"));
    }

    /// A symbolic link back to a folder already walked must not read its entries again at every
    /// level: doing so spends the entry budget, and a font in a later folder is then missed even
    /// though the distinct entries fit within it.
    #[cfg(unix)]
    #[test]
    fn a_symlink_loop_does_not_spend_the_scan_budget() {
        let root = std::env::temp_dir().join(format!("pdfcraft-7285-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let first = root.join("first");
        std::fs::create_dir_all(&first).unwrap();
        for n in 0..4 {
            std::fs::write(first.join(format!("note-{n}.txt")), b"not a font").unwrap();
        }
        std::os::unix::fs::symlink(&first, first.join("loop")).unwrap();
        // Sorts after `loop`, so it is walked once the link has been followed.
        let later = first.join("zlater");
        std::fs::create_dir_all(&later).unwrap();
        let simhei = later.join("simhei.ttf");
        std::fs::write(&simhei, b"font").unwrap();
        // `first` lists 6 entries: `loop`, `note-0..3` and `zlater`. 20 covers three full reads of
        // it (18), so a link followed again and again leaves nothing for `zlater`, while one read
        // of `first` and one of `zlater` (7) fits easily.
        let found = scan_font_dirs(&[first], 20);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(unix_named(Script::SimplifiedChinese, ChineseFamily::Hei, &found), [simhei]);
    }

    /// A folder a link reaches with no depth left is still searched from its own root, which has
    /// more: a font one level below it is found. Marking a folder as seen for good would skip it.
    #[cfg(unix)]
    #[test]
    fn a_folder_reached_early_through_a_link_is_still_searched_from_its_own_root() {
        let root = std::env::temp_dir().join(format!("pdfcraft-7285-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let second = root.join("second");
        let simhei = second.join("windows/simhei.ttf");
        std::fs::create_dir_all(simhei.parent().unwrap()).unwrap();
        std::fs::write(&simhei, b"font").unwrap();
        // Reached from `first` with no depth left: its own entries are read, but not `windows`.
        let deep = root.join("first/a/b/c/d/e");
        std::fs::create_dir_all(&deep).unwrap();
        std::os::unix::fs::symlink(&second, deep.join("local")).unwrap();
        let found = scan_font_dirs(&[root.join("first"), second.clone()], MAX_SCAN_ENTRIES);
        // The folder's entries were read through the link, so the path found is that one; it is
        // the same file.
        let expected = std::fs::canonicalize(&simhei).unwrap();
        let resolved: Vec<PathBuf> =
            unix_named(Script::SimplifiedChinese, ChineseFamily::Hei, &found).iter().filter_map(|p| std::fs::canonicalize(p).ok()).collect();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(resolved, [expected], "found below the folder the link reached with no depth left");
    }

    /// A folder reached from a root that has one entry left is listed only as far as that goes.
    /// When the folder is a root itself, its own budget continues the listing: the font the first
    /// visit had no room for is found, and what the first visit kept is not added twice.
    #[test]
    fn a_listing_cut_short_by_one_roots_budget_is_continued_by_the_next_root() {
        let root = std::env::temp_dir().join(format!("pdfcraft-7285-overlap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // A folder of `system` that is also a root of its own, as a font folder reached through a
        // link would be.
        let local = root.join("system/a-local");
        std::fs::create_dir_all(&local).unwrap();
        // `system` has two entries of its own and a budget of 3, so one is left for `a-local`.
        std::fs::write(root.join("system/b.txt"), b"not a font").unwrap();
        // Sorted, `a.txt` is the one entry the first visit keeps.
        std::fs::write(local.join("a.txt"), b"not a font").unwrap();
        std::fs::write(local.join("simhei.ttf"), b"font").unwrap();
        std::fs::write(local.join("simkai.ttf"), b"font").unwrap();
        let found = scan_font_dirs(&[root.join("system"), local.clone()], 3);
        let _ = std::fs::remove_dir_all(&root);

        let gb = Script::SimplifiedChinese;
        assert_eq!(unix_named(gb, ChineseFamily::Hei, &found), [local.join("simhei.ttf")]);
        assert_eq!(unix_named(gb, ChineseFamily::Kai, &found), [local.join("simkai.ttf")]);
    }

    /// A folder whose own listing fit the first root's budget, but whose subfolders did not, is
    /// searched again by a later root that reaches it at the same or a lower remaining depth: its
    /// subfolders were never read, so marking it explored would hide the font below them.
    #[test]
    fn subfolders_a_roots_budget_had_no_room_for_are_searched_by_the_next_root() {
        let root = std::env::temp_dir().join(format!("pdfcraft-7285-subfolders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let top = root.join("top");
        let mid = top.join("mid");
        let simhei = mid.join("sub/windows/simhei.ttf");
        std::fs::create_dir_all(simhei.parent().unwrap()).unwrap();
        std::fs::write(&simhei, b"font").unwrap();
        std::fs::write(mid.join("z.txt"), b"not a font").unwrap();
        // From `mid` with a budget of 3: `sub` and `z.txt` (2), then `windows` (1) from `sub`, so
        // nothing is left to read `windows`. Then `top` reaches `mid` and `sub` one level lower
        // than before.
        let found = scan_font_dirs(&[mid, top], 3);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(unix_named(Script::SimplifiedChinese, ChineseFamily::Hei, &found), [simhei]);
    }

    /// A folder with more entries than the budget has left keeps the first names in sorted order,
    /// not whichever entries the disk returned first, so the same files are found on every run.
    #[test]
    fn a_folder_over_the_entry_budget_keeps_the_first_names_in_sorted_order() {
        let root = std::env::temp_dir().join(format!("pdfcraft-7285-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Written in an order unlike their sorted order, so a scan that stops at the budget
        // without sorting first keeps a different set.
        for n in (1..40).chain(std::iter::once(0)) {
            std::fs::write(root.join(format!("face-{n:02}.ttf")), b"font").unwrap();
        }
        let found = scan_font_dirs(std::slice::from_ref(&root), 5);
        let _ = std::fs::remove_dir_all(&root);

        let mut names: Vec<&String> = found.keys().collect();
        names.sort();
        assert_eq!(names, ["face-00.ttf", "face-01.ttf", "face-02.ttf", "face-03.ttf", "face-04.ttf"]);
    }

    /// Two copies of a named font keep their search order, so a copy that can't be read falls
    /// through to the next instead of hiding it.
    #[test]
    fn every_copy_of_a_font_name_is_kept_in_search_order() {
        let root = std::env::temp_dir().join(format!("pdfcraft-7285-copies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = |rel: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"font").unwrap();
            path
        };
        let first = file("system/old/simhei.ttf");
        let second = file("user/simhei.ttf");
        let found = scan_font_dirs(&[root.join("system"), root.join("user")], MAX_SCAN_ENTRIES);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(unix_named(Script::SimplifiedChinese, ChineseFamily::Hei, &found), [first, second]);
    }

    /// Each font folder has an entry budget of its own: a root that uses all of its budget leaves
    /// the next root, such as the user's font folder, searched.
    #[test]
    fn a_root_that_spends_its_budget_does_not_starve_the_next_root() {
        let root = std::env::temp_dir().join(format!("pdfcraft-7285-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("system/sub")).unwrap();
        std::fs::create_dir_all(root.join("user")).unwrap();
        for n in 0..10 {
            std::fs::write(root.join(format!("system/note-{n}.txt")), b"not a font").unwrap();
        }
        std::fs::write(root.join("system/sub/simsun.ttf"), b"font").unwrap();
        let simhei = root.join("user/simhei.ttf");
        std::fs::write(&simhei, b"font").unwrap();
        let found = scan_font_dirs(&[root.join("system"), root.join("user")], 5);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(unix_named(Script::SimplifiedChinese, ChineseFamily::Hei, &found), [simhei]);
        // `sub` sorts after the notes, past the system folder's budget: not read.
        assert!(unix_named(Script::SimplifiedChinese, ChineseFamily::Song, &found).is_empty());
    }

    /// A bold request with no named family tries a hand-installed YaHei Bold file first, as on
    /// Windows; a regular request and a named family don't.
    #[test]
    fn bold_default_chinese_tries_yahei_bold_first() {
        let gb = Script::SimplifiedChinese;
        assert_eq!(windows_names(gb, ChineseFamily::Default, true).first(), Some(&"msyhbd.ttc"));
        assert_eq!(windows_names(gb, ChineseFamily::Default, false).first(), Some(&"msyh.ttc"));
        assert_eq!(windows_names(gb, ChineseFamily::Hei, true).first(), Some(&"msyh.ttc"));
    }

    /// A file named by several lists is a candidate once.
    #[test]
    fn a_candidate_file_is_listed_once() {
        for script in SCRIPTS {
            for bold in [false, true] {
                let list = candidates(script, ChineseFamily::Song, bold);
                let paths: HashSet<&PathBuf> = list.iter().map(|c| &c.path).collect();
                assert_eq!(paths.len(), list.len(), "{script:?} bold={bold}");
            }
        }
    }

    /// The four regional Adobe collections select their corresponding scripts; Identity
    /// carries no regional information and must not acquire an installed fallback by guess.
    #[test]
    fn only_the_four_adobe_collections_have_a_script() {
        assert_eq!(Script::of(&CidFamily::AdobeCNS1), Some(Script::TraditionalChinese));
        assert_eq!(Script::of(&CidFamily::AdobeGB1), Some(Script::SimplifiedChinese));
        assert_eq!(Script::of(&CidFamily::AdobeKorea1), Some(Script::Korean));
        assert_eq!(Script::of(&CidFamily::AdobeJapan1), Some(Script::Japanese));
        assert_eq!(Script::of(&CidFamily::AdobeIdentity), None);
    }

    /// A real Windows GBK book names these faces. Replacing both with YaHei hides the
    /// distinction between serif body text and sans headings even when the exact face exists.
    #[cfg(windows)]
    #[test]
    fn windows_preserves_installed_chinese_document_families() {
        use craft_pdf::interpret::hayro_cmap::CharacterCollection;
        for (name, expected, file) in [
            ("SimSun", "SimSun", "simsun.ttc"),
            ("SimHei", "SimHei", "simhei.ttf"),
            ("KaiTi", "KaiTi", "simkai.ttf"),
            ("FangSong", "FangSong", "simfang.ttf"),
            ("ABCDEF+FZSSK--GBK1-0", "SimSun", "simsun.ttc"),
            ("ABCDEF+FZHTK--GBK1-0", "SimHei", "simhei.ttf"),
            ("ABCDEF+FZKTK--GBK1-0", "KaiTi", "simkai.ttf"),
            ("ABCDEF+FZFSK--GBK1-0", "FangSong", "simfang.ttf"),
        ] {
            if !windows_fonts().join(file).is_file() {
                continue;
            }
            let query = FallbackFontQuery {
                post_script_name: Some(name.into()),
                character_collection: Some(CharacterCollection { family: CidFamily::AdobeGB1, supplement: 4 }),
                ..FallbackFontQuery::default()
            };
            let (bytes, index) = fallback(&query).expect("installed Chinese font");
            let font = skrifa::FontRef::from_index(bytes.as_ref().as_ref(), index).unwrap();
            let names: Vec<String> = font.localized_strings(StringId::POSTSCRIPT_NAME).map(|n| n.chars().collect()).collect();
            assert!(names.iter().any(|n| n.eq_ignore_ascii_case(expected)), "{name} resolved to {names:?}, expected {expected}");
        }
    }

    /// On a Mac the face for Traditional Chinese is the TC one of PingFang, not the first of the
    /// collection (which is another region's), and it maps a character only Traditional has.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_picks_the_regional_pingfang_face() {
        // Found where this macOS keeps it: the system folder, or the downloaded font assets.
        let path = candidates(Script::TraditionalChinese, ChineseFamily::Default, false)
            .into_iter()
            .map(|c| c.path)
            .find(|p| p.file_name().is_some_and(|n| n == "PingFang.ttc") && p.is_file());
        let Some(bytes) = path.and_then(|p| std::fs::read(p).ok()) else {
            eprintln!("PingFang is not installed here: skipped");
            return;
        };
        for (script, region) in [(Script::TraditionalChinese, "TC"), (Script::SimplifiedChinese, "SC")] {
            let index = pick_face(&bytes, script.probe(), &[region], false).expect("PingFang covers it");
            let font = skrifa::FontRef::from_index(&bytes, index).unwrap();
            let family: String = font.localized_strings(StringId::FAMILY_NAME).next().unwrap().chars().collect();
            assert!(family.contains(region), "{script:?} got {family:?}");
        }
    }
    /// A face that this macOS keeps only in its downloaded font assets (PingFang, on recent
    /// versions) is among the candidates. The assets are searched here on their own, not by the
    /// code under test; where there are none, nothing is checked.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_candidates_include_a_pingfang_that_lives_in_the_font_assets() {
        /// Independently locate an installed asset by filename within the test's depth limit,
        /// providing an oracle for the production candidate list without using its discovery.
        fn find(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
            for entry in std::fs::read_dir(dir).ok()?.flatten() {
                let path = entry.path();
                if path.file_name().is_some_and(|n| n == name) && path.is_file() {
                    return Some(path);
                }
                if depth > 0
                    && path.is_dir()
                    && !path.is_symlink()
                    && let Some(found) = find(&path, name, depth - 1)
                {
                    return Some(found);
                }
            }
            None
        }
        let Some(asset) = find(Path::new("/System/Library/AssetsV2"), "PingFang.ttc", 3) else {
            eprintln!("no PingFang in the font assets here: skipped");
            return;
        };
        for script in [Script::SimplifiedChinese, Script::TraditionalChinese] {
            assert!(
                candidates(script, ChineseFamily::Default, false).iter().any(|c| c.path == asset),
                "{script:?}: {} is not a candidate",
                asset.display()
            );
        }
    }
}
