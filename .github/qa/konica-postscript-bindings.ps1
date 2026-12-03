$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Printing
Add-Type -AssemblyName ReachFramework
$psf = 'http://schemas.microsoft.com/windows/2003/08/printing/printschemaframework'
$psk = 'http://schemas.microsoft.com/windows/2003/08/printing/printschemakeywords'
$name = 'Craft A3 duplex characterization ' + [guid]::NewGuid().ToString('N')
function Capture-File($Port, $Queue, $Destination) {
    $deadline = [DateTime]::UtcNow.AddSeconds(140)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ((Test-Path -LiteralPath $Port -PathType Leaf) -and !(Get-PrintJob -PrinterName $Queue)) {
            try {
                # The local port must have closed its file before it can be opened exclusively.
                $file = [IO.File]::Open($Port, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::None)
                try { $length = $file.Length } finally { $file.Dispose() }
                if ($length -gt 0) {
                    Move-Item -LiteralPath $Port -Destination $Destination
                    return
                }
            } catch [IO.IOException] {
                # The spooler can release the job record before the last handle closes.
            }
        }
        Start-Sleep -Milliseconds 250
    }
    throw "No complete file arrived on the private port for $Queue"
}


if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') { throw 'Requires disposable hosted Windows' }
Add-Type -AssemblyName PresentationFramework
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
$km = 'http://www.konicaminolta.com/printschema/2006'
$folder = New-Item -ItemType Directory -Path konica-postscript
$port = Join-Path $folder.FullName incoming.prn
Add-PrinterPort -Name $port
try {
    Add-Printer -Name $name -DriverName 'KONICA MINOLTA A3 Multi Model PS-PPD' -PortName $port
    try {
        $created = Get-Printer -Name $name
        if ($created.Shared -or $created.PortName -ne $port -or $created.DriverName -ne 'KONICA MINOLTA A3 Multi Model PS-PPD') { throw 'Unexpected printer' }
        $server = [System.Printing.LocalPrintServer]::new()
        $queue = $server.GetPrintQueue($name)
        try {
            foreach ($orientation in 'Portrait','Landscape') {
                foreach ($choice in 'simplex','long','short') {
                    $sides = if ($choice -eq 'simplex') { '_1Sided' } else { '_2Sided' }
                    $binding = if ($choice -eq 'simplex') { '' } elseif (($choice -eq 'long') -eq ($orientation -eq 'Landscape')) { 'TopBinding' } else { 'LeftBinding' }
                    $features = "<psf:Feature name='psk:PageOrientation'><psf:Option name='psk:$orientation'/></psf:Feature><psf:Feature name='km:DocumentKMDuplex'><psf:Option name='km:$sides'/></psf:Feature>"
                    if ($binding) { $features += "<psf:Feature name='km:DocumentBinding'><psf:Option name='km:$binding'/></psf:Feature>" }
                    $xml = "<psf:PrintTicket version='1' xmlns:psf='$psf' xmlns:psk='$psk' xmlns:km='$km'>$features</psf:PrintTicket>"
                    $stream = [IO.MemoryStream]::new([Text.Encoding]::UTF8.GetBytes($xml))
                    try { $delta = [System.Printing.PrintTicket]::new($stream) } finally { $stream.Dispose() }
                    $validated = $queue.MergeAndValidatePrintTicket($queue.UserPrintTicket,$delta).ValidatedPrintTicket
                    $doc = [System.Windows.Documents.FixedDocument]::new()
                    $width = if ($orientation -eq 'Portrait') { 816 } else { 1056 }
                    $height = if ($orientation -eq 'Portrait') { 1056 } else { 816 }
                    $doc.DocumentPaginator.PageSize = [System.Windows.Size]::new($width,$height)
                    foreach ($number in 1,2,3) {
                        $page = [System.Windows.Documents.FixedPage]::new()
                        $page.Width = $width
                        $page.Height = $height
                        $mark = [System.Windows.Controls.TextBlock]::new()
                        $mark.Text = "Konica $orientation $choice page $number"
                        $mark.FontSize = 26
                        [System.Windows.Documents.FixedPage]::SetTop($mark,64)
                        [System.Windows.Documents.FixedPage]::SetLeft($mark,80)
                        $null = $page.Children.Add($mark)
                        $content = [System.Windows.Documents.PageContent]::new()
                        $content.Child = $page
                        $doc.Pages.Add($content)
                    }
                    $stem = "$orientation-$choice"
                    $writer = [System.Printing.PrintQueue]::CreateXpsDocumentWriter($queue)
                    $writer.Write($doc.DocumentPaginator,$validated)
                    Capture-File $port $name (Join-Path $folder.FullName "$stem.ps")
                    Write-Host "Captured $stem, private sides=$sides binding=$binding"
                }
            }
        } finally { $queue.Dispose(); $server.Dispose() }
    } finally { Remove-Printer -Name $name }
} finally { Remove-PrinterPort -Name $port }
