//! PdfCraft's six optional palettes, expressed in the shared Craft theme format.
//! See NOTICE for the Atelier and Editorial palette credits.

use serde_json::{Value, json};

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    mode: &'static str,
    surfaces: [&'static str; 8],
    foregrounds: [&'static str; 6],
    feedback: [&'static str; 4],
}

impl Preset {
    pub fn document(&self) -> Value {
        let [title, chrome, card, canvas, field, hover, pressed, selected] = self.surfaces;
        let [text, muted, faint, accent, link, on_accent] = self.foregrounds;
        let [good, warn, bad, info] = self.feedback;
        json!({
            "schema":"craft-design-theme", "schema_version":1, "version":1,
            "id":self.id, "name":self.name, "variants":self.mode, "contrast_intent":"standard",
            "seeds":{"accent":accent,"neutral":chrome,"status":{"good":good,"warn":warn,"bad":bad,"info":info}},
            "shape":null,
            (self.mode):{
                "surface.title":title, "surface.background":chrome, "surface.panel":chrome,
                "surface.chrome":chrome, "surface.raised":card, "surface.canvas":canvas, "surface.sunken":field,
                "state.hover":hover, "state.pressed":pressed, "state.selected":selected,
                "text.normal":text, "text.muted":muted, "text.faint":faint, "text.on_accent_indicator":on_accent,
                "accent.indicator":accent,"accent.text":link,"accent.soft":selected,"line.focus":accent,
                "status.good.text":good, "status.bad.text":bad, "status.warn.text":warn, "status.info.text":info
            }
        })
    }
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "catppuccin",
        name: "Atelier",
        mode: "dark",
        surfaces: ["#181825", "#1e1e2e", "#262637", "#11111b", "#181825", "#313244", "#3b3d52", "#34334c"],
        foregrounds: ["#cdd6f4", "#bac2de", "#aeb7d5", "#cba6f7", "#b4befe", "#181825"],
        feedback: ["#a6e3a1", "#f9e2af", "#f38ba8", "#89dceb"],
    },
    Preset {
        id: "solarized",
        name: "Editorial",
        mode: "dark",
        surfaces: ["#00212b", "#002b36", "#073642", "#001c24", "#00212b", "#103e49", "#164650", "#124451"],
        foregrounds: ["#eee8d5", "#bdc8c5", "#aabbb9", "#62b9d6", "#85ccd9", "#002b36"],
        feedback: ["#b0c561", "#e0bb67", "#f18b82", "#77bfd2"],
    },
    Preset {
        id: "forest",
        name: "Heritage",
        mode: "dark",
        surfaces: ["#14231d", "#1a2b23", "#20372c", "#101c16", "#14231d", "#2b4435", "#334d3d", "#314736"],
        foregrounds: ["#e9eddf", "#c5d2bb", "#b6c6ab", "#a3ce8c", "#c4daa1", "#14231d"],
        feedback: ["#9cd5a1", "#e2c384", "#efaaa0", "#9bcbd0"],
    },
    Preset {
        id: "ocean",
        name: "Executive",
        mode: "dark",
        surfaces: ["#101b30", "#14243a", "#1c2e47", "#0b1425", "#101c32", "#253c56", "#2d4560", "#21445a"],
        foregrounds: ["#e0effa", "#bad2e7", "#a8c5dd", "#67cbe7", "#91ddef", "#102438"],
        feedback: ["#82d5b5", "#f0cd86", "#f3a3aa", "#92c5fa"],
    },
    Preset {
        id: "sunset",
        name: "Sienna",
        mode: "dark",
        surfaces: ["#261a29", "#302034", "#3b293e", "#201622", "#271a2c", "#4a3247", "#563b4f", "#503448"],
        foregrounds: ["#ffece5", "#e9c8ce", "#dcbbc7", "#f3ae9a", "#f6c69c", "#302034"],
        feedback: ["#b7d4a0", "#f5d087", "#ffa9ba", "#c4b8ef"],
    },
    Preset {
        id: "paper-ink",
        name: "Paper & Ink",
        mode: "light",
        surfaces: ["#ede6d8", "#faf6ed", "#fffcf5", "#e9e2d5", "#fffdf8", "#eae3d6", "#ded5c5", "#e5ddce"],
        foregrounds: ["#292722", "#514b42", "#5d554b", "#754733", "#643924", "#fffcf5"],
        feedback: ["#356142", "#78520c", "#9d3935", "#365d78"],
    },
];
