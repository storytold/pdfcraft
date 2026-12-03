$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows-local-port.ps1')
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Requires disposable hosted Windows' }
$out = New-Item -ItemType Directory gui-captures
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
$port = Join-Path $env:RUNNER_TEMP "pdfcraft-colour-$env:GITHUB_RUN_ID.prn"
$queue = "PdfCraft Konica Universal $env:GITHUB_RUN_ID"
Add-PrinterPort -Name $port
Add-Printer -Name $queue -PortName $port -DriverName $model
$p = Get-Printer -Name $queue
if ($p.Shared -or $p.PortName -ne $port -or $p.DriverName -ne $model) { throw 'Unexpected queue destination' }
Set-PrintConfiguration -PrinterName $queue -PaperSize Letter
Get-PrintConfiguration -PrinterName $queue | Select-Object PrinterName,Color,PaperSize,DuplexingMode | ConvertTo-Json | Set-Content "$out/defaults.json"
$desktop = @(Get-ChildItem app -Recurse -Filter pdfcraft.exe)
$releaseZip = Join-Path $env:RUNNER_TEMP 'released-0232-x64.zip'
Invoke-WebRequest -Uri 'https://github.com/storytold/pdfcraft/releases/download/v0.23.2/pdfcraft-0.23.2-windows-x64-portable.zip' -OutFile $releaseZip
$releaseHash = (Get-FileHash $releaseZip).Hash
$rcHash = (Get-FileHash $zip[0].FullName).Hash
if ($releaseHash -ne '8FF837BE2C27953DA6E22EEA943915E491352EB0C7E70440850D88712AB17F4D') { throw 'Unexpected released package' }
$verified = Get-Content pkg/build.json -Raw | ConvertFrom-Json
if ($rcHash -ne $verified.archiveHash -or $verified.appHead -ne '9697b5e23af4008d9c557896849e2eac5c40dd21' -or $verified.frameworkHead -ne '6cd53a2f0a936d76b544b13e7293392ccee19b55') { throw 'Unexpected verification package or source' }
Expand-Archive -LiteralPath $releaseZip -DestinationPath released
$releaseApp = @(Get-ChildItem released -Recurse -Filter pdfcraft.exe)
$releaseCli = @(Get-ChildItem released -Recurse -Filter pdfcraft-cli.exe)
if ($releaseApp.Count -ne 1 -or $releaseCli.Count -ne 1 -or $desktop.Count -ne 1) { throw 'Expected both desktop and CLI executables' }
@{released = $releaseHash; candidate = $rcHash; releasedDesktop = (Get-FileHash $releaseApp[0].FullName).Hash; candidateDesktop = (Get-FileHash $desktop[0].FullName).Hash; build = $verified} | ConvertTo-Json | Set-Content "$out/packages.json"
try {
    & python .github/qa/konica-gui-colour.py $source[0].FullName $queue $port $out.FullName $releaseApp[0].FullName $releaseCli[0].FullName $desktop[0].FullName $cli[0].FullName
    $testStatus = $LASTEXITCODE
} finally {
    Remove-Printer -Name $queue -ErrorAction Continue
    try { Remove-CaptureLocalPort -Name $port } catch { Write-Warning "Private port cleanup on disposable runner: $_" }
    if (Test-Path -LiteralPath $port) { Remove-Item -LiteralPath $port -Force }
}
exit $testStatus
