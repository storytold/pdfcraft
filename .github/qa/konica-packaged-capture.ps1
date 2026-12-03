$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Requires disposable hosted Windows' }
$out = New-Item -ItemType Directory captures
$archive = Join-Path $env:RUNNER_TEMP 'KM_Universal_3.9.1310.0.zip'
$url = 'https://cscsupportftp.mykonicaminolta.com/DownloadFile/Download.ashx?fileversionid=44307&productid=2479'
$referer = 'https://onyxweb.mykonicaminolta.com/OneStopProductSupport?appMode=public&productId=2479'
curl.exe --fail --location --silent --show-error --retry 2 --max-time 350 --referer $referer $url -o $archive
if ($LASTEXITCODE) { exit $LASTEXITCODE }
if ((Get-FileHash $archive).Hash -ne 'B1FB5CF22ED7937DCAA0265696828984499A335C958A2033A5210C877E1A988A') { throw 'Unexpected vendor package' }
Expand-Archive -LiteralPath $archive -DestinationPath driver
$dir = (Resolve-Path 'driver/Driver/PCL/Driver/Win_x64').Path
$signature = Get-AuthenticodeSignature (Join-Path $dir 'koawoj__.cat')
$signature | Select-Object Status,@{n='Signer';e={$_.SignerCertificate.Subject}} | ConvertTo-Json | Set-Content "$out/signature.json"
if ($signature.Status -ne 'Valid') { throw 'Invalid PCL driver catalog' }
pnputil.exe /add-driver (Join-Path $dir 'KOAWOJ__.inf') | Tee-Object "$out/staging.txt"
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$installed = @(Get-WindowsDriver -Online | Where-Object { (Split-Path -Leaf $_.OriginalFileName) -ieq 'KOAWOJ__.inf' -and $_.Version -eq '3.9.1310.0' })
if ($installed.Count -ne 1) { throw 'Expected one staged Universal PCL INF' }
$model = 'KONICA MINOLTA Universal PCL'
Start-Service Spooler
Add-PrinterDriver -Name $model -InfPath $installed[0].OriginalFileName
$driver = Get-PrinterDriver -Name $model
$driver | Select-Object Name,MajorVersion,InfPath,Manufacturer | ConvertTo-Json | Set-Content "$out/driver.json"
if ($driver.MajorVersion -ne 3) { throw 'Expected v3 driver' }
$zip = @(Get-ChildItem pkg -Recurse -Filter '*-portable.zip')
if ($zip.Count -ne 1) { throw 'Expected one portable archive' }
Expand-Archive -LiteralPath $zip[0].FullName -DestinationPath app
$cli = @(Get-ChildItem app -Recurse -Filter pdfcraft-cli.exe)
$source = @(Get-ChildItem fixture -Recurse -Filter four-pages.pdf)
if ($cli.Count -ne 1 -or $source.Count -ne 1) { throw 'Missing fixture or executable' }
$port = Join-Path $out.FullName 'incoming.prn'
$queue = "PdfCraft Konica Universal $env:GITHUB_RUN_ID"
Add-PrinterPort -Name $port
Add-Printer -Name $queue -PortName $port -DriverName $model
$p = Get-Printer -Name $queue
if ($p.Shared -or $p.PortName -ne $port -or $p.DriverName -ne $model) { throw 'Unexpected queue destination' }
Set-PrintConfiguration -PrinterName $queue -PaperSize Letter
Get-PrintConfiguration -PrinterName $queue | Select-Object PrinterName,Color,PaperSize,DuplexingMode | ConvertTo-Json | Set-Content "$out/defaults.json"
$releasedArchive = Join-Path $env:RUNNER_TEMP 'pdfcraft-0.23.2-portable.zip'
curl.exe --fail --location --silent --show-error --retry 2 --max-time 240 'https://github.com/storytold/pdfcraft/releases/download/v0.23.2/pdfcraft-0.23.2-windows-x64-portable.zip' -o $releasedArchive
if ($LASTEXITCODE) { exit $LASTEXITCODE }
if ((Get-FileHash $releasedArchive).Hash -ne '8FF837BE2C27953DA6E22EEA943915E491352EB0C7E70440850D88712AB17F4D') { throw 'Unexpected v0.23.2 release package' }
Expand-Archive $releasedArchive -DestinationPath baseline
$baselineCli = @(Get-ChildItem baseline -Recurse -Filter pdfcraft-cli.exe)
if ($baselineCli.Count -ne 1) { throw 'Missing release CLI' }
python .github/qa/konica-comparison-fixtures.py
if ($LASTEXITCODE) { exit $LASTEXITCODE }
foreach ($version in 'release', 'candidate') {
  $exe = if ($version -eq 'release') { $baselineCli[0].FullName } else { $cli[0].FullName }
  Get-FileHash $exe | Select-Object Hash | ConvertTo-Json | Set-Content "$out/$version-executable.json"
  foreach ($kind in 'text','image') {
    $case = "$version-$kind"
    if ((Test-Path -LiteralPath $port) -or (Get-PrintJob -PrinterName $queue)) { throw 'Dirty queue or capture destination' }
    $options = @{doc=1;printer=$queue;layout='actual';orientation='portrait';paper='Letter';grayscale=$false}
    $steps = @(@{tool='doc_open';args=@{path=(Join-Path $out.FullName "$kind.pdf")}}, @{tool='doc_print';args=$options})
    $script = Join-Path $out.FullName "$case-request.json"
    ConvertTo-Json -InputObject $steps -Depth 6 | Set-Content -LiteralPath $script
    & $exe run --script $script --report > "$out/$case-receipt.json" 2> "$out/$case-stderr.txt"
    if ($LASTEXITCODE) { throw "Packaged CLI failed for $case" }
    $report = Get-Content -Raw "$out/$case-receipt.json" | ConvertFrom-Json
    $sheets = 3
    if (!$report.ok -or $report.steps[-1].result[0].sheets -ne $sheets) { throw "Unexpected receipt for $case" }
    $limit = [datetime]::UtcNow.AddSeconds(90)
    do {
        if ((Test-Path -LiteralPath $port) -and !(Get-PrintJob -PrinterName $queue)) {
            try {
                $read = [IO.File]::Open($port, 'Open', 'Read', 'None')
                try { $length = $read.Length } finally { $read.Dispose() }
                if ($length -gt 0) { Move-Item -LiteralPath $port -Destination "$out/$case.prn"; break }
            } catch [IO.IOException] {}
        }
        Start-Sleep -Milliseconds 250
    } while ([datetime]::UtcNow -lt $limit)
    if (!(Test-Path -LiteralPath "$out/$case.prn")) { throw "No finished $case PCL stream" }
}
}
