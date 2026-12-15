//! Times one whole-page render and single 1024 px tiles at growing zoom around two points of page
//! 1, one request at a time, and writes each answer's pixels so two files can be compared
//! (investigation of pre-treated heavy engineering drawings; not part of the test suite).
//!
//! Usage: `zoom_bench FILE OUTDIR [THREADS]`. Each answer is written to `OUTDIR/NAME.rgba`: the
//! width and height as little-endian u32, then premultiplied RGBA8 rows.
//!
//! `ROUNDS=n` asks for the same list n times (answers of round r > 1 are named `NAME@r`), and
//! `PRETREAT_WAIT=1` waits after each answer until the page's pre-treatment has built what it was
//! asked for, so a later round shows what the pre-treated copies cost. `PDFCRAFT_PRETREAT=off`
//! draws everything from the original.

use std::error::Error;
use std::io::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pdfcraft_render::{Pretreatment, RenderConfig, RenderPool, RenderRequest, RequestKind, Tile};

const TILE: u32 = 1024;
const TIMEOUT: Duration = Duration::from_secs(900);
/// Device pixels per point at 100 %, 400 %, 1600 %, 6400 % on a 2× display, and the tile cap.
const SCALES: [(&str, f32); 5] = [("z100", 2.666_667), ("z400", 10.666_667), ("z1600", 42.666_67), ("z6400", 170.666_67), ("zmax", 400.0)];
/// Points of interest as fractions of the rendered page.
const POINTS: [(&str, f32, f32); 2] = [("a", 0.37, 0.41), ("b", 0.62, 0.55)];

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let (Some(path), Some(out)) = (args.get(1), args.get(2)) else {
        return Err("usage: zoom_bench FILE OUTDIR [THREADS]".into());
    };
    let threads: usize = args.get(3).map(|s| s.parse()).transpose()?.unwrap_or(1);
    std::fs::create_dir_all(out)?;
    let bytes = Arc::new(std::fs::read(path)?);
    let (width, height) = {
        let pdf = hayro_syntax::Pdf::new_with_password(bytes.clone(), "").map_err(|e| format!("{e:?}"))?;
        pdf.pages().first().ok_or("no pages")?.render_dimensions()
    };
    let load = Instant::now();
    let pretreatment = Pretreatment::auto();
    let mut pool = RenderPool::new(bytes, threads, RenderConfig { pretreatment: pretreatment.clone(), ..RenderConfig::default() });
    // A deep tile of a heavy page can take longer than the pool's usual watchdog.
    pool.set_stuck_after(TIMEOUT);
    let rounds: usize = std::env::var("ROUNDS").ok().map(|s| s.parse()).transpose()?.unwrap_or(1);
    let wait = std::env::var("PRETREAT_WAIT").is_ok();
    let mut jobs: Vec<(String, RenderRequest)> = Vec::new();
    let req = |scale: f32, tile: Option<Tile>| RenderRequest {
        page: 0,
        kind: RequestKind::Pixels,
        tile,
        scale,
        tag: (f64::from(scale) * 65536.0) as u64,
        preview: false,
    };
    if std::env::var("ONLY_EXTRA").is_err() {
        jobs.push(("fit".into(), req(2800.0 / width, None)));
    }
    // More points from `EXTRA_POINTS`: `name,fx,fy` separated by spaces.
    let extra: Vec<(String, f32, f32)> = std::env::var("EXTRA_POINTS")
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|p| {
            let mut it = p.split(',');
            Some((it.next()?.to_string(), it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .collect();
    let only_extra = std::env::var("ONLY_EXTRA").is_ok();
    let points = POINTS.iter().filter(|_| !only_extra).map(|&(n, x, y)| (n.to_string(), x, y)).chain(extra);
    for (pname, fx, fy) in points {
        for (zname, scale) in SCALES {
            let cx = (fx * width * scale) as u32;
            let cy = (fy * height * scale) as u32;
            let tile = Tile { x: cx.saturating_sub(TILE / 2), y: cy.saturating_sub(TILE / 2), w: TILE, h: TILE };
            jobs.push((format!("{pname}_{zname}"), req(scale, Some(tile))));
        }
    }
    println!("page_pt={width}x{height} threads={threads}");
    let jobs: Vec<(String, RenderRequest)> =
        (1..=rounds).flat_map(|r| jobs.iter().map(move |(n, q)| (if r == 1 { n.clone() } else { format!("{n}@{r}") }, *q))).collect();
    for (name, request) in jobs {
        let start = Instant::now();
        pool.set_queue(vec![request]);
        let page = loop {
            if let Some(p) = pool.try_recv() {
                break p;
            }
            if start.elapsed() > TIMEOUT {
                return Err(format!("{name}: no answer after {TIMEOUT:?}").into());
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let wall = start.elapsed().as_millis();
        println!(
            "{name:10} scale={:8.3} {}x{} wall_ms={wall} render_ms={} warnings={:?} error={:?}",
            request.scale, page.width, page.height, page.millis, page.warnings, page.error
        );
        if let Some(e) = &page.error {
            return Err(format!("{name}: {e}").into());
        }
        let mut f = std::fs::File::create(format!("{out}/{name}.rgba"))?;
        f.write_all(&page.width.to_le_bytes())?;
        f.write_all(&page.height.to_le_bytes())?;
        f.write_all(&page.rgba[..])?;
        if wait {
            let start = Instant::now();
            if !pretreatment.wait_idle(TIMEOUT) {
                return Err(format!("{name}: the pre-treatment did not finish within {TIMEOUT:?}").into());
            }
            println!(
                "           pretreat_wait_ms={} {:?} last_failure={:?}",
                start.elapsed().as_millis(),
                pretreatment.stats(),
                pretreatment.last_failure()
            );
        }
    }
    println!("total_s={:.1}", load.elapsed().as_secs_f32());
    Ok(())
}
