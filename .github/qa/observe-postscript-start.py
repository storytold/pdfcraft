"""Add an abort observation to the disposable GDI capture checkout."""
from pathlib import Path
import sys

windows = Path(sys.argv[1]) / "crates/gdi/src/windows.rs"
text = windows.read_text(encoding="utf-8")
offset = text.index("pub fn print_postscript(")
before = text[:offset]
function = text[offset:]
old = '''    if unsafe { StartDocW(dc.0, &info) } <= 0 {
        return Err(last_error("starting the print job"));
    }
    let abort'''
new = '''    let qa_job_id = unsafe { StartDocW(dc.0, &info) };
    if qa_job_id <= 0 {
        return Err(last_error("starting the print job"));
    }
    eprintln!("QA native PostScript StartDoc job {qa_job_id}");
    if std::env::var_os("CRAFT_QA_ABORT_POSTSCRIPT").is_some() {
        // SAFETY: this print DC just returned its active job ID from StartDocW.
        let result = unsafe { AbortDoc(dc.0) };
        eprintln!("QA native PostScript AbortDoc job {qa_job_id} result {result}");
        return Err(PrintError::System("QA native PostScript refused after StartDoc".into()));
    }
    let abort'''
assert function.count(old) == 1, "the native StartDoc observation must match exactly once"
windows.write_text(before + function.replace(old, new), encoding="utf-8", newline="\n")
