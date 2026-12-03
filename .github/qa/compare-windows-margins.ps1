param([string]$Queue, [string]$Measurements)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$settings = New-Object System.Drawing.Printing.PrinterSettings
$settings.PrinterName = $Queue
if (!$settings.IsValid) { throw "Windows cannot open the test queue" }
$page = $settings.DefaultPageSettings
$page.PaperSize = @($settings.PaperSizes | Where-Object Kind -eq Letter)[0]
if ($null -eq $page.PaperSize) { throw "Windows did not advertise Letter paper" }
$rect = $page.PrintableArea
$stock = $page.PaperSize
$expected = @($rect.X, ($stock.Height - $rect.Bottom), ($stock.Width - $rect.Right), $rect.Y) | ForEach-Object { 0.254 * $_ }
$measured = ConvertFrom-Json -InputObject (Get-Content -LiteralPath $Measurements -Raw)
if ($measured.Count -ne 4 -or $expected.Count -ne 4) { throw "expected four imageable margins" }
for ($i=0; $i -lt 4; $i++) {
    if ([Math]::Abs($expected[$i] - $measured[$i]) -gt 0.3) { throw "margin $i differs: measured $($measured[$i]) vs Windows $($expected[$i]) mm" }
}
[pscustomobject]@{ measured_mm=$measured; windows_printable_area_mm=$expected } | ConvertTo-Json
