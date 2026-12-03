use pdfcraft_automation::{Automation, Content};
use serde_json::Value;
fn main() {
    let path = std::env::args_os().nth(1).expect("script");
    let steps: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut session = Automation::new();
    for step in steps {
        for reply in session.call(step["tool"].as_str().unwrap(), &step["args"]).unwrap() {
            if let Content::Json(value) = reply { println!("{}", value); }
        }
    }
}
