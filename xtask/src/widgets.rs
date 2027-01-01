//! `cargo xtask widgets`: the suite's design lint (craft-design-lint) over the interface sources.
//!
//! The sources `design-lint.toml` names are read for literal sizes, named colour constants, style
//! changes and stock tooltips, and each file's count per rule is held at `design-lint.baseline.toml`:
//! a count may fall, never rise. A finding that must stay carries a `// design: allow(<reason>)`
//! marker. `clippy.toml` does not carry the suite's generated block yet (#11970), so this does not
//! check it.

use anyhow::{anyhow, bail};
use craft_design_lint::{Baseline, Config, check};

use crate::gates::root;

const CONFIG: &str = "design-lint.toml";
/// The findings the interface had when the check was added.
const BASELINE: &str = "design-lint.baseline.toml";

pub fn run(args: &[String]) -> anyhow::Result<()> {
    let root = root();
    let config = Config::load(&root.join(CONFIG)).map_err(|e| anyhow!("{e}"))?;
    let report = check(&config, &root).map_err(|e| anyhow!("{e}"))?;
    let baseline = root.join(BASELINE);
    match args {
        [] => {
            let result = Baseline::load(&baseline).map_err(|e| anyhow!("{e}"))?.check(&report);
            print!("{}", result.render());
            if result.exit_code() != 0 {
                bail!("design-lint findings above {BASELINE}");
            }
            Ok(())
        }
        [option] if option == "--list" => {
            print!("{}", report.render_with_table());
            Ok(())
        }
        // Use it after removing findings, never to admit one.
        [option] if option == "--write" => {
            std::fs::write(&baseline, Baseline::from_report(&report).to_toml())?;
            println!("Wrote {BASELINE}: {}", report.summary_line());
            Ok(())
        }
        _ => bail!("usage: cargo xtask widgets [--list|--write]"),
    }
}
