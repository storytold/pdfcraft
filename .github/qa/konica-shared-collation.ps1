param([string]$Candidate)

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

if (!$Candidate) {
$kit = (Resolve-Path kit).Path
if ((Get-Content "$kit/revision.txt" -Raw).Trim() -ne 'QA build from storytold/craft-libs b9c229e91bc1fd11139e93a8c738c809a09cf9af') { throw 'Unexpected QA revision' }
foreach ($line in Get-Content "$kit/SHA256SUMS") {
    $digest, $name = $line -split '  ', 2
    if ($name -notin 'acceptance.md','numbered.pdf','print_acceptance.exe','revision.txt') { throw 'Unexpected kit manifest entry' }
    if ((Get-FileHash -LiteralPath (Join-Path $kit $name)).Hash -ne $digest) { throw "Unexpected kit digest for $name" }
}
Copy-Item "$kit/revision.txt","$kit/SHA256SUMS" $out
$zip = @(Get-ChildItem pkg -Recurse -Filter '*-portable.zip')
if ($zip.Count -ne 1) { throw 'Expected one portable archive' }
Expand-Archive -LiteralPath $zip[0].FullName -DestinationPath app
$cli = @(Get-ChildItem app -Recurse -Filter pdfcraft-cli.exe)
if ($cli.Count -ne 1) { throw 'Missing packaged PdfCraft CLI' }
}

$port = Join-Path $out.FullName 'incoming.prn'
$queue = if ($Candidate) { "Letter output $env:GITHUB_RUN_ID" } else { "Shared collation Konica $env:GITHUB_RUN_ID" }
Add-PrinterPort -Name $port
Add-Printer -Name $queue -PortName $port -DriverName $model
$p = Get-Printer -Name $queue
if ($p.Shared -or $p.PortName -ne $port -or $p.DriverName -ne $model) { throw 'Unexpected queue destination' }
Set-PrintConfiguration -PrinterName $queue -PaperSize Letter
$env:KONICA_QA_QUEUE = $queue
$env:KONICA_QA_CAPABILITIES = Join-Path $out.FullName 'capabilities.xml'
powershell.exe -NoProfile -Command 'Add-Type -AssemblyName System.Printing, ReachFramework; $server = New-Object System.Printing.LocalPrintServer; $queue = $server.GetPrintQueue($env:KONICA_QA_QUEUE); try { $caps = $queue.GetPrintCapabilitiesAsXml(); $file = [IO.File]::Create($env:KONICA_QA_CAPABILITIES); try { $caps.CopyTo($file) } finally { $caps.Dispose(); $file.Dispose() } } finally { $queue.Dispose(); $server.Dispose() }'
if ($LASTEXITCODE -or !(Test-Path -LiteralPath $env:KONICA_QA_CAPABILITIES)) { throw 'Native PrintCapabilities read failed' }

$versions = @('packaged','shared')
$cases = @('collated','uncollated')
if ($Candidate) {
    $versions = @('candidate')
    $cases += @('single','single-properties','uncollated-properties','one-page-uncollated','duplex-default')
    $propertiesPath = Join-Path $env:RUNNER_TEMP "konica-properties-$env:GITHUB_RUN_ID.bin"
    powershell.exe -NoProfile -File .github/qa/konica-copy-properties.ps1 $queue $env:KONICA_QA_CAPABILITIES $propertiesPath | Set-Content "$out/settings-evidence.json"
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath $propertiesPath)) { throw 'Could not produce accepted driver Properties' }
}
foreach ($version in $versions) {
    foreach ($case in $cases) {
        $stem = "$version-$case"
        if ((Test-Path -LiteralPath $port) -or (Get-PrintJob -PrinterName $queue)) { throw 'Dirty queue or capture destination' }
        if ($case -eq 'duplex-default') {
            try {
                Set-PrintConfiguration -PrinterName $queue -DuplexingMode TwoSidedLongEdge
                if ((Get-PrintConfiguration -PrinterName $queue).DuplexingMode -ne 'TwoSidedLongEdge') { throw 'The virtual device did not retain long-edge duplex' }
            } catch {
                $_.Exception.Message | Set-Content "$out/duplex-unavailable.txt"
                continue
            }
        }
        if ($version -eq 'packaged') {
            $options = @{doc=1;printer=$queue;layout='actual';orientation='portrait';paper='Letter';copies=2;collate=($case -eq 'collated')}
            $steps = @(@{tool='doc_open';args=@{path="$kit/numbered.pdf"}}, @{tool='doc_print';args=$options})
            $request = Join-Path $out.FullName "$stem-request.json"
            ConvertTo-Json -InputObject $steps -Depth 6 | Set-Content -LiteralPath $request
            & $cli[0].FullName run --script $request --report > "$out/$stem-receipt.json" 2> "$out/$stem-stderr.txt"
            $code = $LASTEXITCODE
            $report = Get-Content -Raw "$out/$stem-receipt.json" | ConvertFrom-Json
            if ($code -or !$report.ok) { throw "Packaged CLI failed for $case" }
        } elseif ($version -eq 'shared') {
            & "$kit/print_acceptance.exe" submit $case $queue > "$out/$stem-receipt.txt" 2> "$out/$stem-stderr.txt"
            if ($LASTEXITCODE) { throw "Shared kit failed for $case; review its receipt and stderr" }
        } else {
            $params = @($case, $queue)
            if ($case.EndsWith('-properties')) { $params += $propertiesPath }
            & $Candidate @params > "$out/$stem-receipt.txt" 2> "$out/$stem-stderr.txt"
            if ($LASTEXITCODE) { throw "Candidate failed for $case; review its receipt and stderr" }
        }
        $limit = [datetime]::UtcNow.AddSeconds(90)
        do {
            if ((Test-Path -LiteralPath $port) -and !(Get-PrintJob -PrinterName $queue)) {
                try {
                    $read = [IO.File]::Open($port, 'Open', 'Read', 'None')
                    try { $length = $read.Length } finally { $read.Dispose() }
                    if ($length -gt 0) { Move-Item -LiteralPath $port -Destination "$out/$stem.prn"; break }
                } catch [IO.IOException] {}
            }
            Start-Sleep -Milliseconds 250
        } while ([datetime]::UtcNow -lt $limit)
        if (!(Test-Path -LiteralPath "$out/$stem.prn")) { throw "No finished $stem PCL stream" }
    }
}
if ($Candidate) { Remove-Item -LiteralPath $propertiesPath }
