$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/windows-local-port.ps1"

Start-Service Spooler
$port = Join-Path $env:RUNNER_TEMP "Craft local port $([guid]::NewGuid()).pdf"
Add-PrinterPort -Name $port
try {
    if (!(Get-PrinterPort | Where-Object Name -ceq $port)) {
        throw 'The test port was not registered.'
    }
    Write-Host 'The spooler registered the disposable path-valued port.'
} finally {
    Remove-CaptureLocalPort -Name $port
}
if (Get-PrinterPort | Where-Object Name -ceq $port) {
    throw 'The path-valued port was still registered after cleanup.'
}
Write-Host 'The spooler confirmed that the disposable path-valued port was removed.'
