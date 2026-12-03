param([string]$Queue, [string]$CapabilityPath, [string]$DevModePath)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Printing, ReachFramework
$framework = 'http://schemas.microsoft.com/windows/2003/08/printing/printschemaframework'
$keywords = 'http://schemas.microsoft.com/windows/2003/08/printing/printschemakeywords'
[xml]$caps = Get-Content -LiteralPath $CapabilityPath -Raw
$namespaces = New-Object System.Xml.XmlNamespaceManager($caps.NameTable)
$namespaces.AddNamespace('f', $framework)
$option = $caps.SelectSingleNode("/f:PrintCapabilities/f:Feature[@name='psk:PageMediaType']/f:Option[f:Property[@name='psk:DisplayName']/f:Value='Letterhead']", $namespaces)
if (!$option) { throw 'The test driver did not advertise its Letterhead media' }
$prefix, $form = $option.GetAttribute('name').Split(':')
$vendor = $option.GetNamespaceOfPrefix($prefix)
$markup = @"
<psf:PrintTicket xmlns:psf="$framework" xmlns:psk="$keywords" xmlns:media="$vendor" version="1">
  <psf:Feature name="psk:PageMediaType"><psf:Option name="media:$form"/></psf:Feature>
</psf:PrintTicket>
"@
$bytes = [Text.Encoding]::UTF8.GetBytes($markup)
$stream = New-Object IO.MemoryStream(,$bytes)
try { $ticket = New-Object System.Printing.PrintTicket($stream) } finally { $stream.Dispose() }
$converter = New-Object System.Printing.Interop.PrintTicketConverter($Queue, 1)
$scope = [System.Printing.PrintTicketScope]::JobScope
try {
    $bytes = $converter.ConvertPrintTicketToDevMode($ticket, [System.Printing.Interop.BaseDevModeType]::UserDefault, $scope)
    [xml]$roundtrip = $null
    $xmlStream = $converter.ConvertDevModeToPrintTicket($bytes, $scope).GetXmlStream()
    try { $roundtrip = New-Object System.Xml.XmlDocument; $roundtrip.Load($xmlStream) } finally { $xmlStream.Dispose() }
    $namespaces = New-Object System.Xml.XmlNamespaceManager($roundtrip.NameTable)
    $namespaces.AddNamespace('f', $framework)
    $selected = $roundtrip.SelectSingleNode("/f:PrintTicket/f:Feature[@name='psk:PageMediaType']/f:Option", $namespaces)
    if (!$selected) { throw 'Native DEVMODE has no media type' }
    $acceptedPrefix, $acceptedForm = $selected.GetAttribute('name').Split(':')
    if ($acceptedForm -cne $form -or $selected.GetNamespaceOfPrefix($acceptedPrefix) -cne $vendor) { throw 'Native DEVMODE changed the Letterhead form' }
    $extra = [BitConverter]::ToUInt16($bytes, 70)
    if (!$extra) { throw 'Native DEVMODE is missing its private settings' }
    [IO.File]::WriteAllBytes($DevModePath, $bytes)
    [pscustomobject]@{ DriverMedia = $acceptedForm; Namespace = $vendor; PrivateBytes = $extra } | ConvertTo-Json
} finally {
    $converter.Dispose()
}
