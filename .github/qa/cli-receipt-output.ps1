$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Expected a disposable hosted worker' }
$out = New-Item -ItemType Directory evidence
$source = @(Get-ChildItem fixture -Recurse -Filter four-pages.pdf)
if ($source.Count -ne 1) { throw 'Missing numbered source' }
$driver = 'Microsoft Print to PDF'
Start-Service Spooler
if (!(Get-PrinterDriver -Name $driver -ErrorAction SilentlyContinue)) { Add-PrinterDriver -Name $driver }
function Test-FinishedPdf([string]$Path) {
    if (!(Test-Path -LiteralPath $Path)) { return $false }
    try {
        $file = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::None)
    } catch [IO.IOException] {
        return $false
    }
    try {
        if ($file.Length -lt 128) { return $false }
        [void]$file.Seek(-128, [IO.SeekOrigin]::End)
        $tail = [byte[]]::new(128)
        $file.ReadExactly($tail, 0, $tail.Length)
        return [Text.Encoding]::ASCII.GetString($tail) -match '%%EOF\s*$'
    } finally { $file.Dispose() }
}
foreach ($case in 'direct','cli','range','mcp','contract') {
    $q = "PdfCraft Receipt $case $env:GITHUB_RUN_ID"
    $port = Join-Path $out.FullName "$case.pdf"
    Add-PrinterPort -Name $port
    Add-Printer -Name $q -DriverName $driver -PortName $port -KeepPrintedJobs
    try {
        $p = Get-Printer -Name $q -Full
        if ($p.Shared -or $p.PortName -ne $port -or $p.DriverName -ne $driver) { throw 'Unexpected printer' }
        Set-PrintConfiguration -PrinterName $q -PaperSize Letter
        if ($case -eq 'contract') {
            $env:PDFCRAFT_TEST_RECEIPT_QUEUE = $q
            ./probe/it.exe --ignored print_report_keeps_the_submission_message_and_native_queue_id | Tee-Object "$out/contract.log"
            if ($LASTEXITCODE) { exit $LASTEXITCODE }
            if (!(Select-String -Quiet -LiteralPath "$out/contract.log" -Pattern 'print_report_keeps_the_submission_message_and_native_queue_id.*ok')) { throw 'Contract test not selected' }
        } else {
            $exe = if ($case -eq 'direct') { 'direct_print.exe' } else { 'pdfcraft-cli.exe' }
            python .github/qa/cli-receipt-cases.py (Join-Path (Resolve-Path probe).Path $exe) $q $case $source[0].FullName
            if ($LASTEXITCODE) { exit $LASTEXITCODE }
        }
        $deadline = [datetime]::UtcNow.AddSeconds(90)
        do {
            $entries = @(Get-PrintJob -PrinterName $q)
            if ($entries.Count -ne 1) { throw "Expected one accepted print job on $q" }
            $pages = if ($case -in 'range','mcp') { 2 } elseif ($case -eq 'contract') { 1 } else { 4 }
            if ($entries[0].TotalPages -eq $pages -and (Test-FinishedPdf $port)) { break }
            if ([datetime]::UtcNow -gt $deadline) { throw 'Expected a complete output PDF' }
            Start-Sleep -Milliseconds 200
        } while ($true)
        if ($case -in 'cli','range','mcp') {
            $receipt = Get-Content -Raw -LiteralPath "$out/$case-result.json" | ConvertFrom-Json
            if ($receipt.queue_job_id -ne $entries[0].ID) { throw 'Returned job ID did not match Windows' }
        }
        $entries | Select-Object ID,TotalPages,JobStatus | ConvertTo-Json > "$out/$case-queue.json"
    } finally {
        Get-PrintJob -PrinterName $q -ErrorAction SilentlyContinue | Remove-PrintJob -ErrorAction SilentlyContinue
        Remove-Printer -Name $q
    }
}
