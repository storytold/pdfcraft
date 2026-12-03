param([Parameter(Mandatory)][string]$TestBinary)
$ErrorActionPreference = 'Stop'
$TestBinary = (Resolve-Path -LiteralPath $TestBinary).Path
Add-Type -AssemblyName System.Printing
$port = 'FILE:'
$testName = 'installed_queue_duplex_default_reaches_the_validated_windows_ticket'
$results = @(foreach ($model in @('Microsoft Print To PDF', 'Microsoft PS Class Driver')) {
    if (!(Get-PrinterDriver -Name $model -ErrorAction SilentlyContinue)) {
        Add-PrinterDriver -Name $model
    }
    $queueName = 'CraftDuplex-' + [guid]::NewGuid().ToString('N')
    Add-Printer -Name $queueName -PortName $port -DriverName $model
    try {
        $env:CRAFT_PRINT_TEST_PRINTER = $queueName
        Remove-Item Env:CRAFT_PRINT_TEST_DUPLEX -ErrorAction SilentlyContinue
        & $TestBinary $testName --ignored --nocapture | Out-Host
        if ($LASTEXITCODE) { throw "Failed to verify default on $model" }
        $server = [System.Printing.LocalPrintServer]::new()
        $queue = $server.GetPrintQueue($queueName)
        try { $choices = @($queue.GetPrintCapabilities().DuplexingCapability | ForEach-Object { $_.ToString() }) }
        finally { $queue.Dispose(); $server.Dispose() }
        foreach ($mode in @('TwoSidedLongEdge','TwoSidedShortEdge')) {
            if ($mode -notin $choices) { continue }
            Set-PrintConfiguration -PrinterName $queueName -DuplexingMode $mode
            if ((Get-PrintConfiguration -PrinterName $queueName).DuplexingMode -ne $mode) {
                throw "$model did not keep $mode"
            }
            $env:CRAFT_PRINT_TEST_DUPLEX = if ($mode -eq 'TwoSidedLongEdge') { 'Some(LongEdge)' } else { 'Some(ShortEdge)' }
            & $TestBinary $testName --ignored --nocapture | Out-Host
            if ($LASTEXITCODE) { throw "Failed to verify $mode on $model" }
        }
        if (@(Get-PrintJob -PrinterName $queueName).Count) { throw 'Read-only driver check submitted a job' }
        [pscustomobject]@{ Driver = $model; DuplexCapabilities = $choices; Jobs = 0 }
    } finally { Remove-Printer -Name $queueName }
})
$results | Set-Content -LiteralPath duplex-driver-results.txt
