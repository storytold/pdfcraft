//! What the expansion check refuses and what it lets through. All of these stop at the check, so
//! a rule that is gone fails its test at once instead of building the drawing.

use super::expand::check;

const HEAD: &str =
    r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:o="urn:other" width="200" height="100">"#;

fn checked(body: &str) -> Result<(), String> {
    check(&format!("{HEAD}{body}</svg>"), 500_000).map_err(|e| e.to_string())
}

#[track_caller]
fn refused(what: &str, body: &str) {
    let started = std::time::Instant::now();
    let done = checked(body);
    assert!(matches!(&done, Err(why) if why.contains("expands")), "{what}: {done:?}");
    assert!(started.elapsed().as_secs() < 20, "{what}: {:?}", started.elapsed());
}

#[track_caller]
fn accepted(what: &str, body: &str) {
    let started = std::time::Instant::now();
    assert_eq!(checked(body), Ok(()), "{what}");
    assert!(started.elapsed().as_secs() < 20, "{what}: {:?}", started.elapsed());
}

/// Ten levels of `tag`, each holding ten rectangles that carry `link(level below)`.
fn levels(tag: &str, link: &dyn Fn(usize) -> String) -> String {
    let mut body = format!(r#"<{tag} id="t0"><rect width="1" height="1"/></{tag}>"#);
    for level in 1..=10 {
        let shapes = format!(r#"<rect width="1" height="1" {}/>"#, link(level - 1)).repeat(10);
        body.push_str(&format!(r#"<{tag} id="t{level}">{shapes}</{tag}>"#));
    }
    body
}

/// Six levels of markers with a six-vertex path in each, whose links are written by `link`.
fn markers(link: &dyn Fn(usize) -> String) -> String {
    let d = "M0 0L1 1L2 2L3 3L4 4L5 5";
    let mut body = format!(r#"<marker id="m0"><path d="{d}"/></marker>"#);
    for level in 1..=6 {
        body.push_str(&format!(r#"<marker id="m{level}"><path d="{d}" {}/></marker>"#, link(level - 1)));
    }
    body.push_str(&format!(r#"<path d="{d}" {}/>"#, link(6)));
    body
}

#[test]
fn masks_chained_through_classes_multiply_at_every_level() {
    let css: String = (0..=10).map(|k| format!(".c{k}{{mask:url(#t{k})}}")).collect();
    let chain = levels("mask", &|k| format!(r#"class="c{k}""#));
    refused("chained class masks", &format!(r#"<style>{css}</style>{chain}<rect class="c10" width="9" height="9"/>"#));
}

#[test]
fn a_target_that_is_too_large_is_refused_not_counted_as_nothing() {
    let mut body = String::from(r#"<g id="g0"><rect width="1" height="1"/></g>"#);
    for level in 1..=7 {
        body.push_str(&format!(r#"<g id="g{level}">{}</g>"#, format!(r##"<use href="#g{}"/>"##, level - 1).repeat(10)));
    }
    refused("only a mask reaches the bomb", &format!(r##"<mask id="m"><use href="#g7"/></mask>{body}<rect width="1" height="1" mask="url(#m)"/>"##));
}

#[test]
fn an_inherited_mask_is_refused_when_there_are_masks() {
    let mask = r#"<mask id="m"><rect width="1" height="1"/></mask>"#;
    for link in [r#"mask="inherit""#, r#"style="filter: inherit""#, r#"clip-path=" inherit ""#] {
        refused(link, &format!(r##"{mask}<g mask="url(#m)"><rect width="1" height="1" {link}/></g>"##));
        accepted(link, &format!(r#"<rect width="1" height="1" {link}/>"#));
    }
}

#[test]
fn the_content_a_pattern_or_filter_takes_from_another_is_counted() {
    for (tag, link) in [("pattern", "fill"), ("filter", "filter")] {
        let big = format!(r#"<{tag} id="big">{}</{tag}>"#, r#"<rect width="1" height="1"/>"#.repeat(3_000));
        let shapes = |id: &str| format!(r##"<rect width="1" height="1" {link}="url(#{id})"/>"##).repeat(1_000);
        refused(tag, &format!(r##"{big}<{tag} id="p" href="#big"/>{}"##, shapes("p")));
        accepted(tag, &format!(r##"{big}<{tag} id="p"/>{}"##, shapes("p")));
    }
}

#[test]
fn gradient_stops_are_counted_for_every_shape() {
    let stops = r#"<stop offset="0"/>"#.repeat(8_000);
    let shapes = |n: usize| r##"<rect width="1" height="1" fill="url(#g)"/>"##.repeat(n);
    let gradient = format!(r##"<linearGradient id="s">{stops}</linearGradient><linearGradient id="g" xlink:href="#s"/>"##);
    refused("stops copied per shape", &format!("{gradient}{}", shapes(20_000)));
    accepted("a few shapes", &format!("{gradient}{}", shapes(50)));
    let plain = r#"<linearGradient id="g"><stop offset="0"/><stop offset="1"/></linearGradient>"#;
    accepted("an ordinary gradient on many shapes", &format!("{plain}{}", shapes(50_000)));
}

#[test]
fn references_that_lead_back_are_refused() {
    let path = |link: &str| format!(r#"<path d="M0 0L1 1L2 2" {link}/>"#);
    let a = |link: &str| format!(r#"<marker id="a">{}</marker>"#, path(link));
    refused("two markers", &format!(r##"{}<marker id="b">{}</marker>"##, a(r#"marker-mid="url(#b)""#), path(r#"marker-mid="url(#a)""#)));
    refused("a marker below its own user", &format!(r#"<g marker-mid="url(#a)">{}</g>"#, a("")));
    refused("a pattern", r##"<pattern id="p"><rect width="1" height="1" fill="url(#p)"/></pattern>"##);
    refused("a pattern that inherits itself", r##"<g fill="url(#p)"><pattern id="p"><rect width="1" height="1"/></pattern></g>"##);
    let hollow = r##"<pattern id="p"><g fill="url(#p)"/></pattern>"##;
    refused("a pattern with nothing drawn in it", hollow);
    refused("the same by inheritance", r##"<g fill="url(#p)"><pattern id="p"><g fill="inherit"/></pattern></g>"##);
    refused("a group", r##"<g id="g"><use href="#g"/></g>"##);
    accepted("one marker used all over", &format!(r#"{}{}"#, a(""), path(r#"marker="url(#a)" marker-mid="url(#a)""#).repeat(50)));
}

#[test]
fn paints_of_empty_groups_are_counted() {
    let body = |n: usize| {
        let (painted, empty) = (r##"<g fill="url(#l)"/>"##.repeat(n), "<g/>".repeat(n));
        format!(r#"<pattern id="p">{painted}</pattern><g id="l">{empty}</g>"#)
    };
    refused("each painted group is followed to all the empty ones", &body(2_000));
    accepted("a few", &body(200));
}

#[test]
fn text_a_tref_copies_is_counted() {
    let body = |n: usize, text: usize| {
        let refs = r##"<tref href="#a"/>"##.repeat(n);
        format!(r#"<text>{refs}</text><text id="a">{}</text>"#, "x".repeat(text))
    };
    refused("a long text copied often", &body(3_000, 256_000));
    refused("a target looked for in vain through many elements", &body(20_000, 0));
    accepted("ordinary references", &body(100, 2_000));
}

#[test]
fn stylesheets_are_bounded_before_they_are_parsed() {
    // A later count of rule matches refuses this too, but only after every sheet was parsed.
    let many = checked(&"<style>a{b:c}</style>".repeat(13_000));
    assert!(matches!(&many, Err(why) if why.contains("copies of its rules")), "{many:?}");
    let list = |n: usize| format!("<style>{}a{{{}}}</style>", "a,".repeat(n), "b:c;".repeat(n));
    refused("a declaration list copied for each selector", &list(5_000));
    accepted("a list of some length", &list(500));
    let sheet: String = (0..1_000).map(|k| format!(".a{k},.b{k}{{fill:red;stroke:none;font-family:A,B}}")).collect();
    accepted("a thousand rules with lists", &format!(r#"<style>{sheet}</style><rect class="a7" width="1" height="1"/>"#));
}

#[test]
fn a_huge_radius_is_counted_by_the_curves_it_takes() {
    let circles = |r: &str, more: &str| format!(r#"<circle {r} {more}/>"#).repeat(400);
    refused("arcs", &format!(r#"<path d="M0 0{}"/>"#, "A1e30 1e30 0 1 1 1 1".repeat(400)));
    refused("short radii scaled up", &format!(r#"<path d="M0 0{}"/>"#, "A1e-4 1e-4 0 1 1 1e30 1".repeat(400)));
    refused("circles", &circles(r#"r="1e30""#, ""));
    refused("by style", &circles("", r#"style="r:1e30""#));
    refused("a share of a huge box", &format!(r#"<svg viewBox="0 0 1e30 1e30">{}</svg>"#, circles(r#"r="50%""#, "")));
    refused("a share of growing boxes", &format!(r#"<svg width="900%">{}</svg>"#, circles(r#"r="50%""#, "")));
    refused("a share of growing text", &format!(r#"<g font-size="900%">{}</g>"#, circles(r#"r="1em""#, "")));
    accepted("ordinary arcs", &format!(r#"<path d="M0 0{}"/>"#, "A500 300 0 0 1 900 20".repeat(5_000)));
    accepted("ordinary circles", &circles(r#"r="50%""#, r#"style="font-size:120%""#));
}

#[test]
fn growing_text_or_boxes_elsewhere_do_not_make_a_relative_radius_endless() {
    let circles = |r: &str| format!(r#"<circle r="{r}" font-size="12px"/>"#).repeat(400);
    accepted("text growing in a sibling", &format!(r#"{}<g font-size="120%"/>"#, circles("1em")));
    accepted("a box growing in a sibling", &format!(r#"{}<svg width="900%"/>"#, circles("50%")));
    refused("text growing in what a use copies", &format!(r##"<g id="t">{}</g><use href="#t" font-size="900%"/>"##, circles("1em")));
    refused("a box growing in what a use copies", &format!(r##"<g id="t">{}</g><use href="#t" width="900%"/>"##, circles("50%")));
    let marker = format!(r##"<marker id="m">{}</marker><svg width="900%"><path d="M0 0L1 1" marker-end="url(#m)"/></svg>"##, circles("50%"));
    refused("a box growing around what a marker is drawn for", &marker);
    let pattern = format!(r##"<pattern id="p">{}</pattern><svg width="900%"><rect width="1" height="1" fill="url(#p)"/></svg>"##, circles("50%"));
    refused("a box growing around what a pattern fills", &pattern);
    let symbol = format!(r##"<symbol id="s">{}</symbol><use href="#s" width="900%"/>"##, circles("50%"));
    refused("a box growing on the use of a symbol", &symbol);
    let clip = format!(r##"<clipPath id="c">{}</clipPath><svg width="900%"><rect width="1" height="1" clip-path="url(#c)"/></svg>"##, circles("50%"));
    refused("a box growing around what a clip path clips", &clip);
    let grown = format!(r#"{}<svg width="1em" height="1em">{}</svg>{}"#, r#"<g font-size="900%">"#.repeat(35), circles("50%"), "</g>".repeat(35));
    refused("a box in em under growing text", &grown);
    let copied = format!(r##"<g id="t"><svg width="1em" height="1em">{}</svg></g><use href="#t" font-size="900%"/>"##, circles("50%"));
    refused("a box in em in what a growing use copies", &copied);
    accepted("a box in em under plain text", &format!(r#"<svg width="1em" height="1em">{}</svg>"#, circles("50%")));
    let marked = |size: &str| {
        let marker = r#"<marker id="m"><circle r="50%"/></marker>"#;
        let target = r##"<svg id="t" width="1em" height="1em"><path d="M0 0L1 1" marker-start="url(#m)"/></svg>"##;
        format!(r##"{marker}{target}<use href="#t" font-size="{size}"/>"##)
    };
    refused("a marker in a box in em in what a growing use copies", &marked("1e34em"));
    accepted("the same under a fixed font size", &marked("12px"));
    let sheet = format!(r##"<style>g{{font-size:900%}}</style><g>{}</g>"##, circles("1em"));
    refused("text growing by a rule", &sheet);
}

#[test]
fn selectors_are_bounded_by_the_parts_they_join() {
    let chain = |n: usize, join: &str| format!("<style>{}z{{fill:red}}</style>", "g".to_owned() + &format!("{join}g").repeat(n));
    for join in ["+", ">", " ", " + ", " > "] {
        let long = checked(&chain(1_000, join));
        assert!(matches!(&long, Err(why) if why.contains("selector")), "{join:?}: {long:?}");
        accepted(&format!("a short chain joined by {join:?}"), &chain(20, join));
    }
    // `simplecss` skips what it cannot read; the count is of what it kept.
    let long = chain(1_000, "+");
    let skipped = ["a'{}", "a[{}", "/*,*/", "a\\{}"];
    for skip in skipped {
        let sheet = long.replace("<style>", &format!("<style>{skip} "));
        let done = checked(&sheet);
        assert!(matches!(&done, Err(why) if why.contains("selector")), "{skip:?}: {done:?}");
    }
    let split = "g+".repeat(40) + "/*,*/" + &"g+".repeat(40) + "g";
    let done = checked(&format!("<style>{split}{{fill:red}}</style>"));
    assert!(matches!(&done, Err(why) if why.contains("selector")), "a comment between parts: {done:?}");
    let split = "g+".repeat(40) + "[a=\",\"]+" + &"g+".repeat(40) + "g";
    let done = checked(&format!("<style>{split}{{fill:red}}</style>"));
    assert!(matches!(&done, Err(why) if why.contains("selector")), "a comma in a value between parts: {done:?}");
    accepted("a list of many selectors", &format!("<style>{}z{{fill:red}}</style>", "a b,".repeat(500)));
    accepted(
        "long values",
        &format!(r#"<style>a{{d:path("{}");stroke-dasharray:{}}} /* {} */</style>"#, "M0 0 ".repeat(500), "1 ".repeat(500), "w ".repeat(500)),
    );
}

#[test]
fn a_reference_counts_however_usvg_lets_it_be_written() {
    let attribute = [r#"marker-mid="url(#m{k})""#, r#"marker-mid="url(' #m{k}')""#, r#"xlink:marker-mid="url(#m{k})""#];
    let style = [r#"style="*marker-mid:url(#m{k})""#, r#"style="marker-mid/**/:/* ; */url(#m{k})""#, r#"style="fill:red;;marker:url( '#m{k}' )""#];
    for link in attribute.into_iter().chain(style) {
        refused(link, &markers(&|k| link.replace("{k}", &k.to_string())));
    }
}

#[test]
fn a_stylesheet_counts_whatever_namespace_it_is_in() {
    let css: String = (0..=6).map(|k| format!("/* }} */ .x, path.c{k} {{ *marker-mid /* : */ : url(#m{k}) }}")).collect();
    let chain = markers(&|k| format!(r#"class="c{k}""#));
    for tag in ["style", "o:style"] {
        refused(tag, &format!("<{tag}>{css}</{tag}>{chain}"));
    }
    accepted("no stylesheet", &chain);
}

#[test]
fn marker_shapes_are_counted_with_the_paint_they_take_from_the_host() {
    let stops = r#"<stop offset="0"/>"#.repeat(8_000);
    let body = |fill: &str| {
        let points = "1,1 ".repeat(5_000);
        format!(
            r##"<linearGradient id="g">{stops}</linearGradient><marker id="m"><path d="M0 0L1 1" fill="{fill}"/></marker><polyline points="{points}" fill="url(#g)" marker-mid="url(#m)"/>"##
        )
    };
    refused("context-fill", &body("context-fill"));
    accepted("its own colour", &body("red"));
}

#[test]
fn hostile_text_is_read_in_time_that_grows_with_its_length() {
    accepted("nested urls", &format!(r#"<rect width="1" height="1" fill="{0}" mask="{0}" filter="{0}"/>"#, "url(#".repeat(200_000)));
    let dashes = "1 ".repeat(50_000);
    let shapes = r#"<rect width="1" height="1"/>"#.repeat(20_000);
    refused("a long list read for every shape", &format!(r#"<g stroke-dasharray="{dashes}">{shapes}</g>"#));
    accepted("a long attribute nothing inherits", &format!(r#"<g content="{dashes}">{shapes}</g>"#));
    let sheet: String = (0..4_000).map(|k| format!(".k{k}{{fill:red}}/* a */")).collect();
    accepted("a big sheet", &format!(r#"<style>{sheet}</style>{}"#, r#"<rect class="k7" width="1" height="1"/>"#.repeat(200)));
    let deep = format!("{}{}", "<g>".repeat(100), "</g>".repeat(100));
    refused("a selector that tries every way up", &format!("<style>{} g{{fill:red}}</style>{deep}", "z ".to_owned() + &"g ".repeat(3)));
}

#[test]
fn many_elements_with_one_id_are_looked_up_once_for_each_reference() {
    // The number of elements a pass visits, so a quadratic one shows as a ratio, not as seconds.
    let work = |n: usize| {
        let body = format!(r##"{}{}"##, r#"<g id="t"/>"#.repeat(n), r##"<use href="#t"/>"##.repeat(n));
        let started = std::time::Instant::now();
        accepted("shared ids", &body);
        started.elapsed()
    };
    let (small, large) = (work(5_000), work(40_000));
    // Eight times the input: a linear pass takes about eight times as long, a quadratic one 64.
    assert!(large < small.max(std::time::Duration::from_millis(50)) * 30, "{small:?} then {large:?}");
}

#[test]
fn a_map_that_repeats_a_large_symbol_is_accepted() {
    let symbol = "\n      <rect x=\"1\" y=\"1\" width=\"3\" height=\"2\"/>".repeat(1_500);
    let uses = "\n  <use xlink:href=\"#s\" x=\"10\" y=\"20\"/>".repeat(500);
    accepted("500 uses of 1,500 elements", &format!(r#"<symbol id="s">{symbol}</symbol>{uses}"#));
}

#[test]
fn long_lines_with_a_small_marker_are_accepted() {
    let marker = r#"<marker id="m"><g><path d="M0 0L4 2L0 4z"/><circle r="1"/></g></marker>"#;
    let points = "10.5,20.25 ".repeat(10_000);
    let line = format!(r##"<polyline points="{points}" marker-start="url(#m)" marker-mid="url(#m)" marker-end="url(#m)"/>"##);
    accepted("five lines of 10,000 vertices", &format!("{marker}{}", line.repeat(5)));
}
