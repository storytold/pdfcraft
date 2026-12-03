param([Parameter(Mandatory)][string]$Queue)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$settings = New-Object System.Drawing.Printing.PrinterSettings
$settings.PrinterName = $Queue
if (!$settings.IsValid) { throw 'Windows cannot open the test queue' }
$stock = $settings.DefaultPageSettings.PaperSize
if ($stock.Kind -ne 'Letter' -or $stock.Width -ne 850 -or $stock.Height -ne 1100) {
    throw "Unexpected Windows default '$($stock.Kind)' ($($stock.Width) x $($stock.Height) hundredths of an inch)"
}
[pscustomobject]@{
    kind = $stock.Kind.ToString()
    name = $stock.PaperName
    raw_kind = $stock.RawKind
    width_hundredths_of_inch = $stock.Width
    height_hundredths_of_inch = $stock.Height
} | ConvertTo-Json
