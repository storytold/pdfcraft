use std::{env, error::Error, path::PathBuf};
use winprint::printer::{GdiPdfPrinter, PrinterDevice};
use winprint::ticket::PrintTicket;

fn main() -> Result<(), Box<dyn Error>> {
    let queue = env::args().nth(1).ok_or("missing capture queue")?;
    let file = std::path::absolute(PathBuf::from(env::args_os().nth(2).ok_or("missing file")?))?;
    let device = PrinterDevice::all()?.into_iter().find(|p| p.name() == queue).ok_or("capture queue missing")?;
    let ticket = PrintTicket::default();
    let mut pages = Vec::new();
    #[cfg(provider_private_settings)]
    {
        let bytes = ticket.to_dev_mode(&device)?;
        GdiPdfPrinter::new(device).print_with_dev_mode_and_progress(&file, &bytes, |done, total| pages.push((done, total)))?;
    }
    #[cfg(not(provider_private_settings))]
    GdiPdfPrinter::new(device).print_with_progress(&file, ticket, |done, total| pages.push((done, total)))?;
    println!("GDI progress: {pages:?}");
    assert_eq!(pages.last(), Some(&(4, 4)));
    Ok(())
}
