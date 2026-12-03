$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Private Windows test queue requires a disposable runner' }
$output = New-Item -ItemType Directory rc-smoke
$zip = @(Get-ChildItem app/dist/release/*-portable.zip)
if ($zip.Count -ne 1) { throw 'Expected one portable archive' }
Expand-Archive -LiteralPath $zip[0].FullName -DestinationPath extracted
$cli = @(Get-ChildItem extracted -Recurse -Filter pdfcraft-cli.exe)
if ($cli.Count -ne 1) { throw 'Expected the packaged CLI' }
$driver = 'Microsoft Print to PDF'
Start-Service Spooler
if (!(Get-PrinterDriver -Name $driver -ErrorAction SilentlyContinue)) { Add-PrinterDriver -Name $driver }
$port = Join-Path $output.FullName 'printed.pdf'
$name = "PdfCraft RC $env:GITHUB_RUN_ID"
Add-PrinterPort -Name $port
try {
    Add-Printer -Name $name -DriverName $driver -PortName $port
    try {
        $queue = Get-Printer -Name $name
        if ($queue.PortName -ne $port -or $queue.Shared -or $queue.DriverName -ne $driver) { throw 'Private queue mismatch' }
        python .github/qa/pdfcraft-print-rc-smoke.py $cli[0].Directory.FullName $output.FullName $name
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
        $deadline = (Get-Date).AddSeconds(90)
        while (!(Test-Path -LiteralPath $port) -or (Get-PrintJob -PrinterName $name)) {
            if ((Get-Date) -gt $deadline) { throw 'Timed out awaiting private queue output' }
            Start-Sleep -Seconds 1
        }
    } finally { Remove-Printer -Name $name }
} finally { Get-PrinterPort | Where-Object Name -eq $port | Remove-PrinterPort }
