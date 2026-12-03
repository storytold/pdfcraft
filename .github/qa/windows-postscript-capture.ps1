param([string]$CmykProbe)

$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'This capture requires a disposable GitHub-hosted Windows runner.'
}
$output = New-Item -ItemType Directory captured-postscript
if ($CmykProbe) {
    $kit = Get-Item -LiteralPath $CmykProbe
    $converter = Get-Item -LiteralPath $env:CRAFT_PRINT_GHOSTSCRIPT
    $logName = 'Microsoft-Windows-PrintService/Operational'
    wevtutil sl $logName /e:true
    if ($LASTEXITCODE) { throw 'Could not enable the disposable printer trace.' }
} else {
    $kit = Get-Item -LiteralPath 'copier-kit/print_acceptance.exe'
    $digest = (Get-FileHash -LiteralPath $kit.FullName -Algorithm SHA256).Hash
    if ($digest -ne '3156EDDD8562650737BB9280DCAB3E3285692663620A215E318B948DA95D063A') {
        throw 'The downloaded kit does not match the previously captured executable.'
    }
    Copy-Item -LiteralPath 'copier-kit/revision.txt' -Destination $output
}

Start-Service Spooler
$store = Join-Path $env:SystemRoot 'System32\DriverStore\FileRepository'
$packages = @(Get-WindowsDriver -Online -All | Where-Object {
    $_.Inbox -and $_.ClassName -eq 'Printer' -and $_.ProviderName -eq 'Microsoft'
})
$models = @(
    @{ Key = 'ps-class'; Driver = 'Microsoft PS Class Driver'; Inf = 'prnms005.inf' },
    @{ Key = 'imagesetter'; Driver = 'MS Publisher Imagesetter'; Inf = 'prnge001.inf' }
)

function Capture-File($Port, $Queue, $Destination) {
    $deadline = [DateTime]::UtcNow.AddSeconds(50)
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


function Completed-Jobs($Queue, $Since, $After) {
    # The disposable queue is exclusive to this script. Some print policies redact document names,
    # and the XPS path uses the PDF file name, so correlate using this exact queue and event record IDs.
    @(Get-WinEvent -FilterHashtable @{ LogName = $logName; Id = 307; StartTime = $Since } -ErrorAction SilentlyContinue |
        Where-Object { $_.RecordId -gt $After -and $_.Properties.Value -contains $Queue } |
        ForEach-Object { $_.Properties[0].Value })
}

function Capture-Cmyk($Port, $Queue, $Folder) {
    # The third case deliberately expects a nonzero exit from the capture probe.
    $PSNativeCommandUseErrorActionPreference = $false
    $fixture = Join-Path $Folder 'chart.pdf'
    & $kit.FullName fixture $fixture
    if ($LASTEXITCODE) { throw 'Generating the synthetic chart failed.' }
    $results = @()
    foreach ($case in 'passthrough', 'fallback', 'aborted') {
        if ((Test-Path -LiteralPath $Port) -or (Get-PrintJob -PrinterName $Queue)) { throw 'The private queue is not empty.' }
        $title = "Craft CMYK $env:GITHUB_RUN_ID $case"
        $since = (Get-Date).AddSeconds(-5)
        $after = (Get-WinEvent -LogName $logName -MaxEvents 1 -ErrorAction SilentlyContinue).RecordId
        $env:CRAFT_PRINT_GHOSTSCRIPT = if ($case -eq 'fallback') { $kit.FullName } else { $converter.FullName }
        $env:CRAFT_QA_ABORT_POSTSCRIPT = if ($case -eq 'aborted') { '1' } else { $null }
        $receipt = Join-Path $Folder "$case-receipt.log"
        & $kit.FullName submit $Queue $title 2>&1 | ForEach-Object ToString | Tee-Object -FilePath $receipt
        $code = $LASTEXITCODE
        $trace = Get-Content -LiteralPath $receipt -Raw
        $nativeIds = @([regex]::Matches($trace, 'QA native PostScript StartDoc job (\d+)') | ForEach-Object { [int]$_.Groups[1].Value })
        if ($case -eq 'aborted') {
            if (!$code -or $nativeIds.Count -ne 1 -or $trace -notmatch "AbortDoc job $($nativeIds[0]) result [1-9]\d*" -or
                $trace -notmatch 'QA native PostScript refused after StartDoc' -or $trace -match 'using XPS|spooled \d') {
                throw 'Expected a native job ID and abort with no XPS retry.'
            }
            Start-Sleep -Seconds 3
            if (Get-PrintJob -PrinterName $Queue) { throw 'A job remained after the native abort.' }
            if ((Test-Path -LiteralPath $Port) -and (Get-Item -LiteralPath $Port).Length) { throw 'The aborted case unexpectedly wrote output.' }
            $completed = @(Completed-Jobs $Queue $since $after)
            if ($completed.Count) { throw 'The aborted title unexpectedly completed in the spooler.' }
        } else {
            if ($code -or $trace -notmatch 'spooled 1 sheet') { throw "Submission failed: $case" }
            if ($case -eq 'passthrough' -and ($nativeIds.Count -ne 1 -or $trace -notmatch 'submitting via PostScript passthrough')) {
                throw 'The candidate did not reach native PostScript.'
            }
            if ($case -eq 'fallback' -and ($nativeIds.Count -or $trace -notmatch 'preparation failed before submission; using XPS')) {
                throw 'The converter refusal did not use the single XPS fallback.'
            }
            Capture-File $Port $Queue (Join-Path $Folder "$case.prn")
            $deadline = (Get-Date).AddSeconds(10)
            do {
                $completed = @(Completed-Jobs $Queue $since $after)
                if ($completed.Count) { break }
                Start-Sleep -Milliseconds 250
            } while ((Get-Date) -lt $deadline)
            if ($completed.Count -ne 1) { throw "Expected one completed spool job for $case, found $($completed.Count)." }
            if ($case -eq 'passthrough' -and $completed[0] -ne $nativeIds[0]) {
                throw 'The printed job ID differs from the native StartDoc job ID.'
            }
        }
        $results += [pscustomobject]@{ Case = $case; Title = $title; Exit = $code; NativeJobs = $nativeIds; CompletedJobs = $completed }
        $results | ConvertTo-Json -AsArray -Depth 4 | Set-Content -LiteralPath (Join-Path $Folder 'submission.json')
    }
    $env:CRAFT_QA_ABORT_POSTSCRIPT = $null
    $env:CRAFT_PRINT_GHOSTSCRIPT = $converter.FullName
}

$failed = @()
if ($CmykProbe) { $models = @($models | Where-Object Key -eq 'imagesetter') }
foreach ($model in $models) {
    $folder = New-Item -ItemType Directory (Join-Path $output.FullName $model.Key)
    $port = Join-Path $folder.FullName 'incoming.prn'
    $queue = "Craft PS capture $($model.Key) $env:GITHUB_RUN_ID-$env:GITHUB_RUN_ATTEMPT"
    $driverName = $model.Driver
    $portAdded = $false
    $queueAdded = $false
    $driverAdded = $false
    try {
        $inbox = @($packages | Where-Object { [IO.Path]::GetFileName($_.OriginalFileName) -eq $model.Inf })
        if ($inbox.Count -ne 1) { throw "Expected one inbox package for $($model.Inf), got $($inbox.Count)" }
        $inf = $inbox[0].OriginalFileName
        if (!$inf.StartsWith("$store\", [StringComparison]::OrdinalIgnoreCase) -or !(Test-Path -LiteralPath $inf -PathType Leaf)) {
            throw 'The printer INF is not inside the local Driver Store.'
        }
        if (!(Select-String -LiteralPath $inf -Pattern $driverName -SimpleMatch -Quiet)) {
            throw "OS package $($model.Inf) does not declare $driverName"
        }
        $signature = @(Get-ChildItem -LiteralPath (Split-Path -Parent $inf) -Filter '*.cat' | ForEach-Object {
            $auth = Get-AuthenticodeSignature -LiteralPath $_.FullName
            [pscustomobject]@{ Catalog = $_.Name; Status = $auth.Status.ToString(); Signer = $auth.SignerCertificate.Subject }
        })
        $signature | ConvertTo-Json -AsArray | Set-Content -LiteralPath (Join-Path $folder.FullName 'catalog-signatures.json')
        if (!($signature | Where-Object { $_.Status -eq 'Valid' -and $_.Signer -like 'CN=Microsoft Windows,*' })) {
            throw "No valid Microsoft Windows catalog signature for $($model.Inf)"
        }
        # Only the OS inbox package above is eligible. Install it through the
        # standard spooler package path and leave signature enforcement enabled.
        if (!(Get-PrinterDriver -Name $driverName -ErrorAction SilentlyContinue)) {
            Add-PrinterDriver -Name $driverName -InfPath $inf
            $driverAdded = $true
        }
        $driver = Get-PrinterDriver -Name $driverName
        [pscustomobject]@{
            Model = $driver.Name
            Manufacturer = $driver.Manufacturer
            Version = $driver.MajorVersion
            Package = $model.Inf
            Inbox = $inbox[0].Inbox
            DriverFile = [IO.Path]::GetFileName($driver.DriverPath)
            DataFile = [IO.Path]::GetFileName($driver.DataFile)
        } | ConvertTo-Json | Tee-Object -FilePath (Join-Path $folder.FullName 'driver.json')
        if (Test-Path -LiteralPath $port) { throw 'The private port already has an output file.' }
        Add-PrinterPort -Name $port
        $portAdded = $true
        Add-Printer -Name $queue -DriverName $driverName -PortName $port
        $queueAdded = $true
        $created = Get-Printer -Name $queue
        if ($created.PortName -ne $port -or $created.Shared -or $created.DriverName -ne $driverName) {
            throw 'The queue is not bound exclusively to the file port and expected driver.'
        }
        Set-PrintConfiguration -PrinterName $queue -PaperSize Letter
        Get-PrintConfiguration -PrinterName $queue | Select-Object Color, PaperSize |
            ConvertTo-Json | Tee-Object -FilePath (Join-Path $folder.FullName 'configuration.json')
        if ($CmykProbe) {
            if ($driver.MajorVersion -ne 3) { throw 'Expected the signed v3 Imagesetter driver.' }
            Capture-Cmyk $port $queue $folder.FullName
            continue
        }
        foreach ($case in 'baseline', 'range') {
            if ((Test-Path -LiteralPath $port) -or (Get-PrintJob -PrinterName $queue)) { throw 'The private queue is not empty.' }
            & $kit.FullName submit $case $queue | Tee-Object -FilePath (Join-Path $folder.FullName "$case-receipt.log")
            if ($LASTEXITCODE) { throw "Submission failed: $case" }
            Capture-File $port $queue (Join-Path $folder.FullName "$case.prn")
        }
    } catch {
        $failed += "$($model.Key): $_"
        $_ | Out-String | Set-Content -LiteralPath (Join-Path $folder.FullName 'failure.txt')
    } finally {
        try {
            if ($queueAdded) { Remove-Printer -Name $queue }
            if ($portAdded) {
                # The name overload parses backslashes as a server qualifier.
                $localPort = Get-PrinterPort | Where-Object Name -eq $port
                if ($localPort) { Remove-PrinterPort -InputObject $localPort }
            }
            if ($driverAdded) { Remove-PrinterDriver -Name $driverName }
        } catch {
            # The disposable runner is deprovisioned. Record any teardown
            # failure and keep the independent captures available.
            Write-Warning "Private queue teardown failed: $_"
            $_ | Out-String | Set-Content -LiteralPath (Join-Path $folder.FullName 'cleanup.txt')
        }
    }
}
if ($failed.Count) { throw ($failed -join [Environment]::NewLine) }
if ($CmykProbe) {
    # The deliberately aborted child is the last probe and exits nonzero. Its
    # response was checked above, so let PowerShell report the suite's result.
    exit 0
}
