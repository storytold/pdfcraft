use craft_print::cups::paper_margins;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [printer, key, width, height] = args.as_slice() else { return Err("expected queue, form key, width, height".into()) };
    println!("{}", serde_json::to_string(&paper_margins(printer, key, width.parse()?, height.parse()?))?);
    Ok(())
}
