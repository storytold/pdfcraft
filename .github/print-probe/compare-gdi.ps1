$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/windows-local-port.ps1"
Start-Service Spooler
$driver = 'Microsoft Print To PDF'
if (!(Get-PrinterDriver -Name $driver -ErrorAction SilentlyContinue)) {
    $feature = Get-WindowsOptionalFeature -Online -FeatureName Printing-PrintToPDFServices-Features -ErrorAction SilentlyContinue
    if ($feature -and $feature.State -ne 'Enabled') {
        Enable-WindowsOptionalFeature -Online -FeatureName $feature.FeatureName -NoRestart | Out-Host
    }
    Add-PrinterDriver -Name $driver
}
$output = New-Item -ItemType Directory -Path captured
$port = Join-Path $output.FullName 'incoming.pdf'
$queue = "Craft capture $env:GITHUB_RUN_ID-$env:GITHUB_RUN_ATTEMPT"
Add-PrinterPort -Name $port
try {
    Add-Printer -Name $queue -DriverName $driver -PortName $port
    try {
        Set-PrintConfiguration -PrinterName $queue -PaperSize Letter
        foreach ($case in 'four-sheets') {
            if (Test-Path -LiteralPath $port) { throw 'Output from previous job is still present' }
            $bin = Join-Path $env:CARGO_TARGET_DIR 'debug/examples/compare_gdi.exe'
            & $bin $queue (Resolve-Path fixture/numbered.pdf).Path
            if ($LASTEXITCODE) { throw "Submission failed: $case" }
            $deadline = [DateTime]::UtcNow.AddSeconds(50)
            $complete = $false
            while ([DateTime]::UtcNow -lt $deadline) {
                try {
                    $bytes = [IO.File]::ReadAllBytes($port)
                    if ($bytes.Length -ge 5) {
                        $offset = [Math]::Max(0, $bytes.Length - 40)
                        $complete = [Text.Encoding]::ASCII.GetString($bytes, $offset, $bytes.Length - $offset).TrimEnd().EndsWith('%%EOF')
                    }
                    if ($complete) {
                        Move-Item -LiteralPath $port -Destination (Join-Path $output.FullName "$case.pdf")
                        break
                    }
                } catch [IO.IOException] { $complete = $false }
                Start-Sleep -Milliseconds 250
            }
            if (!$complete) { throw "No complete PDF arrived: $case" }
        }
    } finally { Remove-Printer -Name $queue }
} finally { Remove-CaptureLocalPort -Name $port }
