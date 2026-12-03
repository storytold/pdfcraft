param([string]$Queue, [string]$Probe, [string]$Results)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Printing, ReachFramework
$framework = 'http://schemas.microsoft.com/windows/2003/08/printing/printschemaframework'
$keywords = 'http://schemas.microsoft.com/windows/2003/08/printing/printschemakeywords'
$vendor = 'http://schemas.microsoft.com/windows/2015/02/printing/printschemakeywords/microsoftprinttopdf'

function Expand-Name([System.Xml.XmlElement]$Element) {
    $parts = $Element.GetAttribute('name').Split(':')
    if ($parts.Count -eq 1) { return @{ namespace = $Element.GetNamespaceOfPrefix(''); name = $parts[0] } }
    return @{ namespace = $Element.GetNamespaceOfPrefix($parts[0]); name = $parts[1] }
}

function Read-Media([System.Printing.PrintTicket]$Ticket, [string]$Path) {
    $xml = New-Object System.Xml.XmlDocument
    $stream = $Ticket.GetXmlStream()
    try { $xml.Load($stream) } finally { $stream.Dispose() }
    $xml.Save($Path)
    $namespaces = New-Object System.Xml.XmlNamespaceManager($xml.NameTable)
    $namespaces.AddNamespace('psf', $framework)
    $features = @($xml.SelectNodes('/psf:PrintTicket/psf:Feature', $namespaces) | Where-Object {
        $name = Expand-Name $_
        $name.namespace -eq $keywords -and $name.name -eq 'PageMediaSize'
    })
    if ($features.Count -ne 1) { throw 'Expected one native PageMediaSize feature' }
    $options = $features[0].SelectNodes('psf:Option', $namespaces)
    if ($options.Count -ne 1) { throw 'Expected one selected native media option' }
    return Expand-Name $options[0]
}

function Form-Id($Form) {
    return "$($Form.namespace.Length):$($Form.namespace)$($Form.name)"
}

$catalog = & $Probe catalog $Queue | ConvertFrom-Json
if ($LASTEXITCODE) { throw 'Native catalog probe failed' }
$requests = @(
    @{ case = 'standard-b4'; namespace = $keywords; name = 'JISB4' }
    @{ case = 'vendor-b4'; namespace = $vendor; name = '_257x364mm' }
)
$expected = @($requests | ForEach-Object { Form-Id $_ })
$pairFound = $false
foreach ($candidate in $catalog.native_equal_size_pairs) {
    if ($candidate.id -ccontains $expected[0] -and $candidate.id -ccontains $expected[1]) { $pairFound = $true }
}
if (!$pairFound) { throw 'The Windows driver did not advertise both B4 forms at the same size' }

$server = New-Object System.Printing.LocalPrintServer
$printer = $server.GetPrintQueue($Queue)
$converter = New-Object System.Printing.Interop.PrintTicketConverter($Queue, 1)
$jobScope = [System.Printing.PrintTicketScope]::JobScope
$base = [System.Printing.Interop.BaseDevModeType]::UserDefault
$records = @()
try {
    foreach ($request in $requests) {
        $optionNamespace = $request.namespace
        $optionName = $request.name
        $ticketXml = @"
<psf:PrintTicket xmlns:psf="$framework" xmlns:psk="$keywords" xmlns:media="$optionNamespace" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema" version="1">
  <psf:Feature name="psk:PageMediaSize">
    <psf:Option name="media:$optionName">
      <psf:ScoredProperty name="psk:MediaSizeWidth"><psf:Value xsi:type="xsd:integer">257000</psf:Value></psf:ScoredProperty>
      <psf:ScoredProperty name="psk:MediaSizeHeight"><psf:Value xsi:type="xsd:integer">364000</psf:Value></psf:ScoredProperty>
    </psf:Option>
  </psf:Feature>
</psf:PrintTicket>
"@
        $prefix = Join-Path $Results $request.case
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($ticketXml)
        $memory = New-Object System.IO.MemoryStream(,$bytes)
        try { $ticket = New-Object System.Printing.PrintTicket($memory) } finally { $memory.Dispose() }
        $requested = Read-Media $ticket "$prefix-requested.xml"
        $validation = $printer.MergeAndValidatePrintTicket($printer.DefaultPrintTicket, $ticket, $jobScope)
        $accepted = Read-Media $validation.ValidatedPrintTicket "$prefix-validated.xml"
        $devMode = $converter.ConvertPrintTicketToDevMode($ticket, $base, $jobScope)
        $roundtrip = Read-Media ($converter.ConvertDevModeToPrintTicket($devMode, $jobScope)) "$prefix-roundtrip.xml"
        $handoff = [System.IO.Path]::GetTempFileName()
        try {
            [System.IO.File]::WriteAllBytes($handoff, $devMode)
            $resolved = & $Probe resolve $Queue $handoff | ConvertFrom-Json
            if ($LASTEXITCODE) { throw 'Shared DEVMODE resolution failed' }
        } finally {
            Remove-Item -LiteralPath $handoff
        }
        $records += [pscustomobject]@{
            case = $request.case
            requested = $requested
            accepted = $accepted
            merge_status = $validation.ConflictStatus.ToString()
            devmode_roundtrip = $roundtrip
            shared = $resolved
        }
    }
} finally {
    $converter.Dispose()
    $printer.Dispose()
    $server.Dispose()
    ConvertTo-Json -InputObject $records -Depth 8 | Tee-Object (Join-Path $Results 'b4-devmode.json')
}
foreach ($record in $records) {
    $requestedId = Form-Id $record.requested
    $acceptedId = Form-Id $record.accepted
    $roundtripId = Form-Id $record.devmode_roundtrip
    if ($expected -cnotcontains $requestedId -or $expected -cnotcontains $acceptedId -or $expected -cnotcontains $roundtripId) {
        throw "The driver replaced $($record.case) by a form outside the equal-size B4 pair"
    }
    if ($record.shared.form.id -cne $roundtripId -or $null -ne $record.shared.id_without_matching_row) {
        throw "Shared selection differs from the native DEVMODE for $($record.case)"
    }
}
