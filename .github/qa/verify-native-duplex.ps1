param([Parameter(Mandatory)][string]$TestBinary)
$ErrorActionPreference = 'Stop'
$TestBinary = (Resolve-Path -LiteralPath $TestBinary).Path
Add-Type -AssemblyName System.Printing
$port = 'FILE:'
$testName = 'installed_queue_duplex_default_reaches_the_validated_windows_ticket'
$model = 'KONICA MINOLTA A3 Multi Model PS-PPD'
$results = @(foreach ($model in @($model)) {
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
        Write-Host "Advertised duplex capabilities: $choices"
        foreach ($mode in @('TwoSidedLongEdge','TwoSidedShortEdge')) {
            if ($mode -notin $choices) { throw "$model does not advertise $mode on this queue" }
            Set-PrintConfiguration -PrinterName $queueName -DuplexingMode $mode
            if ((Get-PrintConfiguration -PrinterName $queueName).DuplexingMode -ne $mode) {
                throw "$model did not keep $mode"
            }
            $userServer = [System.Printing.LocalPrintServer]::new()
            $userQueue = $userServer.GetPrintQueue($queueName)
            try {
                $userTicket = $userQueue.UserPrintTicket
                $userTicket.Duplexing = [System.Printing.Duplexing]$mode
                $userQueue.UserPrintTicket = $userTicket
                $userQueue.Commit()
                $userQueue.Refresh()
                if ($userQueue.UserPrintTicket.Duplexing.ToString() -ne $mode) { throw "Per-user preference did not retain $mode" }
            } finally { $userQueue.Dispose(); $userServer.Dispose() }
            $env:CRAFT_PRINT_TEST_DUPLEX = if ($mode -eq 'TwoSidedLongEdge') { 'Some(LongEdge)' } else { 'Some(ShortEdge)' }
            & $TestBinary $testName --ignored --nocapture | Out-Host
            if ($LASTEXITCODE) { throw "Failed to verify $mode on $model" }
        }
        if (@(Get-PrintJob -PrinterName $queueName).Count) { throw 'Read-only driver check submitted a job' }
        [pscustomobject]@{ Driver = $model; DuplexCapabilities = $choices; Jobs = 0 }
    } finally { Remove-Printer -Name $queueName }
})
$results | Set-Content -LiteralPath duplex-driver-results.txt
