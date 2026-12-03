param([string]$Queue, [string]$Output)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Printing, ReachFramework
$framework = 'http://schemas.microsoft.com/windows/2003/08/printing/printschemaframework'
$allowed = '^(?=.{1,55}$)[A-Za-z0-9_]*(?:colou?r|gray|grey|monochrome|chromatic|blackwhite|monotone)(?:[A-Za-z0-9_]*)$'

function QName([System.Xml.XmlElement]$node) {
    $name = $node.GetAttribute('name')
    if ($name -notmatch '^(?:(?<prefix>[A-Za-z][A-Za-z0-9]*):)?(?<local>[A-Za-z0-9_]+)$') { return }
    $local = $Matches.local
    $uri = $node.GetNamespaceOfPrefix([string]$Matches.prefix)
    if ($uri -and $uri -notmatch '^https?://[A-Za-z0-9._/-]{1,140}$') { return }
    if ($local -match $allowed -or $local -in 'Auto','On','Off','True','False','RGB','CMYK','K','Mono','None') {
        return "{{$uri}}$local"
    }
}

function Colours($stream) {
    $document = New-Object System.Xml.XmlDocument
    $document.XmlResolver = $null
    $document.Load($stream)
    $features = $document.GetElementsByTagName('Feature', $framework)
    foreach ($feature in $features) {
        if (($feature.GetAttribute('name') -split ':')[-1] -notmatch $allowed) { continue }
        $featureName = QName $feature
        if (!$featureName) { continue }
        $options = @(foreach ($option in $feature.ChildNodes) {
            if ($option.LocalName -eq 'Option' -and $option.NamespaceURI -eq $framework) { QName $option }
        })
        [pscustomobject]@{Feature = $featureName; Options = $options}
    }
}

function DeclaredDevModeLength([byte[]]$bytes) {
    return [int][BitConverter]::ToUInt16($bytes, 68) + [int][BitConverter]::ToUInt16($bytes, 70)
}

function RetainsDevMode([byte[]]$expected, [byte[]]$returned) {
    $count = DeclaredDevModeLength $expected
    if ($count -ne (DeclaredDevModeLength $returned)) { return $false }
    for ($i = 0; $i -lt $count; $i++) {
        if ($expected[$i] -ne $returned[$i]) { return $false }
    }
    return $true
}

$server = [System.Printing.LocalPrintServer]::new()
$printer = $server.GetPrintQueue($Queue)
$converter = [System.Printing.Interop.PrintTicketConverter]::new($Queue, 1)
try {
    $default = $printer.DefaultPrintTicket
    $capabilities = @(Colours ($printer.GetPrintCapabilitiesAsXml()))
    $results = [ordered]@{
        capabilities = $capabilities
        default = @(Colours ($default.GetXmlStream()))
    }
    $raw = $converter.ConvertPrintTicketToDevMode($default, 'PrinterDefault', 'JobScope')
    $requested = $raw.Clone()
    $requested[73] = $requested[73] -bor 8
    $requested[92] = 1
    $requested[93] = 0
    $fromPublic = $converter.ConvertDevModeToPrintTicket($requested, 'JobScope')
    $results['public_dm_color_1'] = @(Colours ($fromPublic.GetXmlStream()))
    $fromPublicResult = $converter.ConvertPrintTicketToDevMode($fromPublic, 'PrinterDefault', 'JobScope')
    $results['public_1_without_merge'] = [ordered]@{
        output_dm_color = [BitConverter]::ToInt16($fromPublicResult, 92)
        round_trip = @(Colours (($converter.ConvertDevModeToPrintTicket($fromPublicResult, 'JobScope')).GetXmlStream()))
        preserves_all_bytes_after_public_colour_edit = RetainsDevMode $requested $fromPublicResult
    }
    foreach ($kind in 'Grayscale', 'Monochrome') {
        $change = [System.Printing.PrintTicket]::new()
        $change.OutputColor = $kind
        $merge = $printer.MergeAndValidatePrintTicket($default, $change, 'JobScope')
        $merged = $merge.ValidatedPrintTicket
        $mode = $converter.ConvertPrintTicketToDevMode($merged, 'PrinterDefault', 'JobScope')
        $again = $converter.ConvertDevModeToPrintTicket($mode, 'JobScope')
        $results[$kind] = [ordered]@{
            conflicts = [string]$merge.ConflictStatus
            validated = @(Colours ($merged.GetXmlStream()))
            output_dm_color = [BitConverter]::ToInt16($mode, 92)
            round_trip = @(Colours ($again.GetXmlStream()))
        }
    }
    Set-PrintConfiguration -PrinterName $Queue -Color:$false
    $printer.Refresh()
    $configured = $printer.DefaultPrintTicket
    $configuredMode = $converter.ConvertPrintTicketToDevMode($configured, 'PrinterDefault', 'JobScope')
    $results['driver_queue_color_false'] = [ordered]@{
        requested = (Get-PrintConfiguration -PrinterName $Queue).Color
        output_dm_color = [BitConverter]::ToInt16($configuredMode, 92)
        colour_ticket = @(Colours ($configured.GetXmlStream()))
    }
    $results | ConvertTo-Json -Depth 10 | Set-Content -Encoding UTF8 $Output
    Get-Content $Output
} finally {
    $converter.Dispose()
    $printer.Dispose()
    $server.Dispose()
}
