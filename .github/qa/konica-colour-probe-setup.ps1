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
$queue = "PdfCraft Konica Color Probe $env:GITHUB_RUN_ID"
# The port is a private local file. This probe never submits a job.
$port = Join-Path $env:RUNNER_TEMP "pdfcraft-colour-probe-$env:GITHUB_RUN_ID.prn"
Add-PrinterPort -Name $port
Add-Printer -Name $queue -PortName $port -DriverName $model
try {
    & powershell.exe -NoProfile -STA -File ./.github/qa/konica-colour-probe.ps1 $queue "$($out.FullName)/colour-qnames.json"
    $probeStatus = $LASTEXITCODE
} finally {
    Remove-Printer -Name $queue
    try { Remove-CaptureLocalPort -Name $port } catch { Write-Warning 'Private port cleanup failed' }
}
exit $probeStatus
