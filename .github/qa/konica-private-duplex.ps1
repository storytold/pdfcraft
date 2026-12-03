$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Printing
Add-Type -AssemblyName ReachFramework
$psf = 'http://schemas.microsoft.com/windows/2003/08/printing/printschemaframework'
$psk = 'http://schemas.microsoft.com/windows/2003/08/printing/printschemakeywords'
$name = 'Craft A3 duplex characterization ' + [guid]::NewGuid().ToString('N')
function Read-Xml($stream) {
    $document = [xml]::new()
    try { $document.Load($stream) } finally { $stream.Dispose() }
    return ,$document
}
function Parse-Name($node) {
    $parts = $node.GetAttribute('name').Split(':',2)
    if ($parts.Length -eq 1) { return @{ Local=$parts[0]; Uri=$node.GetNamespaceOfPrefix('') } }
    return @{ Local=$parts[1]; Uri=$node.GetNamespaceOfPrefix($parts[0]) }
}
function Find-Feature($xml,$local) {
    @($xml.DocumentElement.ChildNodes | Where-Object { $_.LocalName -eq 'Feature' -and (Parse-Name $_).Local -eq $local })
}
function Choice($xml,$local) {
    $feature = Find-Feature $xml $local
    if (!$feature) { return $null }
    $option = $feature.SelectSingleNode("./*[local-name()='Option']")
    if (!$option) { return $null }
    return (Parse-Name $option).Local
}
Add-Printer -Name $name -DriverName 'KONICA MINOLTA A3 Multi Model PS-PPD' -PortName 'FILE:'
try {
    $server = [System.Printing.LocalPrintServer]::new()
    $q = $server.GetPrintQueue($name)
    $converter = [System.Printing.Interop.PrintTicketConverter]::new($name,1)
    try {
        $caps = Read-Xml ($q.GetPrintCapabilitiesAsXml())
        $features = @{}
        foreach ($local in 'DocumentKMDuplex','DocumentBinding','PageOrientation') {
            $f = @(Find-Feature $caps $local)
            if ($f.Count -ne 1) { throw "Expected one $local feature, found $($f.Count)" }
            $features[$local] = @{Name=(Parse-Name $f[0]); Options=@($f[0].SelectNodes("./*[local-name()='Option']") | ForEach-Object { Parse-Name $_ })}
        }
        $ns = $features.DocumentKMDuplex.Name.Uri
        if (!$ns -or $features.DocumentBinding.Name.Uri -ne $ns -or $ns -eq $psk) { throw 'Unexpected binding namespace' }
        $default = Read-Xml ($q.UserPrintTicket.GetXmlStream())
        $records = @(foreach ($orientation in 'Portrait','Landscape') {
            foreach ($binding in 'LeftBinding','TopBinding','RightBinding') {
                foreach ($sides in '_1Sided','_2Sided') {
                    $delta = [xml]::new()
                    $delta.LoadXml("<psf:PrintTicket xmlns:psf='$psf' xmlns:psk='$psk' xmlns:vendor='$ns' version='1'/>")
                    foreach ($pair in @(@('psk:PageOrientation',"psk:$orientation"),@('vendor:DocumentKMDuplex',"vendor:$sides"),@('vendor:DocumentBinding',"vendor:$binding"))) {
                        $feature = $delta.CreateElement('psf','Feature',$psf)
                        $feature.SetAttribute('name',$pair[0])
                        $option = $delta.CreateElement('psf','Option',$psf)
                        $option.SetAttribute('name',$pair[1])
                        $null = $feature.AppendChild($option)
                        $null = $delta.DocumentElement.AppendChild($feature)
                    }
                    $stream = [IO.MemoryStream]::new([Text.Encoding]::UTF8.GetBytes($delta.OuterXml))
                    try { $ticket = [System.Printing.PrintTicket]::new($stream) } finally { $stream.Dispose() }
                    $v = $q.MergeAndValidatePrintTicket($q.UserPrintTicket,$ticket)
                    $xml = Read-Xml ($v.ValidatedPrintTicket.GetXmlStream())
                    $blob = $converter.ConvertPrintTicketToDevMode($v.ValidatedPrintTicket,[System.Printing.Interop.BaseDevModeType]::UserDefault)
                    $back = Read-Xml ($converter.ConvertDevModeToPrintTicket($blob).GetXmlStream())
                    [pscustomobject]@{ Requested=@($orientation,$sides,$binding); Conflict=$v.ConflictStatus.ToString(); Validated=@((Choice $xml 'PageOrientation'),(Choice $xml 'DocumentKMDuplex'),(Choice $xml 'DocumentBinding')); RoundTrip=@((Choice $back 'PageOrientation'),(Choice $back 'DocumentKMDuplex'),(Choice $back 'DocumentBinding')) }
                }
            }
        })
        if ($records.Count -ne 12 -or @(Get-PrintJob -PrinterName $name).Count) { throw 'Unexpected number of variants or jobs' }
        $report = @{ Model=$q.QueueDriver.Name; Features=$features; Default=@((Choice $default 'DocumentKMDuplex'),(Choice $default 'DocumentBinding')); Results=$records }
        $report | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath konica-duplex-options.json
        $records | ForEach-Object { Write-Host "$($_.Requested -join ',') -> $($_.Validated -join ',') -> $($_.RoundTrip -join ',')" }
    } finally { $converter.Dispose(); $q.Dispose(); $server.Dispose() }
} finally { Remove-Printer -Name $name }
