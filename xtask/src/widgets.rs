//! `cargo xtask widgets`: the suite's design lint (craft-design-lint) over the interface sources.
//!
//! The sources `design-lint.toml` names are read for literal sizes, named colour constants, style
//! changes and stock tooltips, and each file's count per rule is held at `design-lint.baseline.toml`:
//! a count may fall, never rise. A finding that must stay carries a `// design: allow(<reason>)`
//! marker. `clippy.toml` does not carry the suite's generated block yet (#11970), so this does not
//! check it.

use anyhow::{anyhow, bail};
use craft_design_lint::{Baseline, Config, Report, check};

use crate::gates::root;

const CONFIG: &str = "design-lint.toml";
/// The findings the interface had when the check was added.
const BASELINE: &str = "design-lint.baseline.toml";

/// The comment at the top of the baseline file, naming this repository's commands.
const HEADER: &str = "# craft-design-lint baseline: finding counts per file and rule.\n# `cargo xtask widgets` fails when a count rises; after removing findings, lower it with `cargo xtask widgets --write`.\n\n";

/// The baseline `--write` may record: the counts of `report`, when none is above `recorded` and every
/// file parses. A recorded count only falls: a rise is a finding to remove, and a file that does not
/// parse would drop its counts, so either is an error: the checker's list of them.
fn lowered_baseline(recorded: &Baseline, report: &Report) -> Result<Baseline, String> {
    let result = recorded.check(report);
    if result.exit_code() == 0 { Ok(Baseline::from_report(report)) } else { Err(result.render()) }
}

pub fn run(args: &[String]) -> anyhow::Result<()> {
    let root = root();
    let config = Config::load(&root.join(CONFIG)).map_err(|e| anyhow!("{e}"))?;
    let report = check(&config, &root).map_err(|e| anyhow!("{e}"))?;
    let baseline = root.join(BASELINE);
    match args {
        [] => {
            let result = Baseline::load(&baseline).map_err(|e| anyhow!("{e}"))?.check(&report);
            // The checker names its own command line for lowering a count; this repository's is the xtask.
            print!("{}", result.render().replace("`check --write-baseline`", "`cargo xtask widgets --write`"));
            if result.exit_code() != 0 {
                bail!("design-lint findings above {BASELINE}");
            }
            Ok(())
        }
        [option] if option == "--list" => {
            print!("{}", report.render_with_table());
            Ok(())
        }
        // Records the counts again after findings were removed; a rise or a file that does not parse is refused.
        [option] if option == "--write" => {
            let recorded = Baseline::load(&baseline).map_err(|e| anyhow!("{e}"))?;
            let lowered = lowered_baseline(&recorded, &report).map_err(|rises| {
                print!("{rises}");
                anyhow!("not writing {BASELINE}: a count rose or a file does not parse")
            })?;
            std::fs::write(&baseline, lowered.to_toml_with_header(HEADER))?;
            println!("Wrote {BASELINE}: {}", report.summary_line());
            Ok(())
        }
        _ => bail!("usage: cargo xtask widgets [--list|--write]"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use craft_design_lint::{Baseline, Finding, Report};

    use super::lowered_baseline;

    fn report(findings: &[(&str, &'static str)]) -> Report {
        let findings =
            findings.iter().map(|(path, rule)| Finding { path: PathBuf::from(path), ..Finding::new(rule, 1, 1, 1, String::new()) }).collect();
        Report { findings, ..Report::default() }
    }

    #[test]
    fn write_records_a_fall_and_refuses_a_rise_or_a_file_that_does_not_parse() {
        let two = Baseline::parse(Path::new("baseline.toml"), "[\"a.rs\"]\nstyle-mutation = 2\n").unwrap();
        let fallen = lowered_baseline(&two, &report(&[("a.rs", "style-mutation")])).unwrap();
        assert_eq!(fallen.count("a.rs", "style-mutation"), 1);

        assert!(lowered_baseline(&two, &report(&[("a.rs", "style-mutation"); 3])).is_err());
        // A count that moves to another file is a rise there, though the total is unchanged.
        assert!(lowered_baseline(&two, &report(&[("a.rs", "style-mutation"), ("b.rs", "style-mutation")])).is_err());
        assert!(lowered_baseline(&two, &report(&[("a.rs", "parse")])).is_err());
    }
}
