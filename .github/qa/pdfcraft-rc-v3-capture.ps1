$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'The smoke uses a disposable GitHub-hosted Windows machine.'
}
. "$PSScriptRoot/windows-local-port.ps1"
$output = New-Item -ItemType Directory captured-pdfcraft-rc-v3
Copy-Item -LiteralPath 'package-provenance.json' -Destination $output
$lock = Get-Item -LiteralPath 'resolved-lock/Cargo.lock'
$lockDigest = (Get-FileHash -LiteralPath $lock.FullName -Algorithm SHA256).Hash
if ($lockDigest -ne '8508F497D79B52466D8C7BCBB54254619D5DC023B60134E0EFCB4DE0777C28D0') {
    throw 'The producer lockfile is different from the audited resolved lock.'
}
$lockText = Get-Content -LiteralPath $lock.FullName -Raw
if ($lockText -notmatch '(?m)^name = "craft-print"\r?\nversion = "[^"]+"\r?\nsource = "[^"\r\n]+#0c2e994b5176c8fe05fcc1e0c3834a34df7c4a1e"') {
    throw 'The producer lockfile contains a different craft-print revision.'
}
Copy-Item -LiteralPath $lock.FullName -Destination $output
$zip = @(Get-ChildItem -LiteralPath 'candidate' -Recurse -Filter '*-portable.zip' -File)
if ($zip.Count -ne 1 -or $zip[0].Name -notlike '*x64*') { throw 'Expected one x64 portable archive from the release run.' }
$portableHash = (Get-FileHash -LiteralPath $zip[0].FullName -Algorithm SHA256).Hash
Expand-Archive -LiteralPath $zip[0].FullName -DestinationPath 'extracted'
$cli = @(Get-ChildItem -LiteralPath 'extracted' -Recurse -Filter 'pdfcraft-cli.exe' -File)
if ($cli.Count -ne 1) { throw 'Expected one packaged CLI executable.' }
$cli = $cli[0]
$msi = @(Get-ChildItem -LiteralPath 'candidate' -Recurse -Filter '*-windows-x64.msi' -File)
if ($msi.Count -ne 1) { throw 'Expected one x64 MSI from the same package artifact.' }
$msi = $msi[0]
$version = (& $cli.FullName --version | Out-String).Trim()
if ($LASTEXITCODE -or $version -notmatch '(?<![0-9])0\.23\.2(?![0-9])') { throw "Unexpected CLI version: $version" }
$machine = [IO.BinaryReader]::new([IO.File]::OpenRead($cli.FullName))
try {
    [void]$machine.BaseStream.Seek(60, [IO.SeekOrigin]::Begin)
    $header = $machine.ReadInt32()
    [void]$machine.BaseStream.Seek($header, [IO.SeekOrigin]::Begin)
    if ($machine.ReadUInt32() -ne 0x4550 -or $machine.ReadUInt16() -ne 0x8664) { throw 'The packaged CLI is not a PE x64 executable.' }
} finally { $machine.Dispose() }
[pscustomobject]@{
    Archive = $zip[0].Name; ArchiveSHA256 = $portableHash
    Cli = $cli.Name; CliSHA256 = (Get-FileHash -LiteralPath $cli.FullName -Algorithm SHA256).Hash
    CliVersion = $version; Machine = 'AMD64'; ResolvedLockSHA256 = $lockDigest
} | ConvertTo-Json | Tee-Object -FilePath (Join-Path $output.FullName 'portable-identity.json')

# This exact, independently captured kit only writes the synthetic fixture. All jobs use the RC CLI.
$kit = Get-Item -LiteralPath 'copier-kit/print_acceptance.exe'
if ((Get-FileHash -LiteralPath $kit.FullName -Algorithm SHA256).Hash -ne '3156EDDD8562650737BB9280DCAB3E3285692663620A215E318B948DA95D063A') {
    throw 'The fixture generator is not the previously verified kit.'
}
& $kit.FullName fixture baseline (Join-Path $output.FullName 'source.pdf')
if ($LASTEXITCODE) { throw 'The fixture generator failed.' }
Copy-Item -LiteralPath 'copier-kit/revision.txt' -Destination (Join-Path $output.FullName 'fixture-kit-revision.txt')

Set-Service Spooler -StartupType Manual
Start-Service Spooler
$store = Join-Path $env:SystemRoot 'System32\DriverStore\FileRepository'
$packages = @(Get-WindowsDriver -Online -All | Where-Object { $_.ClassName -eq 'Printer' })
$konica = @($packages | ForEach-Object {
    $driverInf = $_.OriginalFileName
    if ($driverInf -and (Test-Path -LiteralPath $driverInf -PathType Leaf)) {
        Select-String -LiteralPath $driverInf -Pattern '(?i)Konica.*(?:PostScript|\bPS(?:[- ]PPD)?\b)' |
            ForEach-Object { [pscustomobject]@{ Package = [IO.Path]::GetFileName($driverInf); Declaration = $_.Line.Trim() } }
    }
})
[pscustomobject]@{
    Registered = @(Get-PrinterDriver | Where-Object Name -Match 'Konica' | Select-Object Name, MajorVersion)
    LocalPrinterInfDeclarations = $konica
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $output.FullName 'konica-inventory.json')

$folder = New-Item -ItemType Directory (Join-Path $output.FullName 'imagesetter')
$inbox = @($packages | Where-Object { $_.Inbox -and $_.ProviderName -eq 'Microsoft' -and [IO.Path]::GetFileName($_.OriginalFileName) -eq 'prnge001.inf' })
if ($inbox.Count -ne 1) { throw "Expected one signed inbox prnge001.inf, got $($inbox.Count)." }
$inf = $inbox[0].OriginalFileName
$driver = 'MS Publisher Imagesetter'
if (!$inf.StartsWith("$store\", [StringComparison]::OrdinalIgnoreCase) -or !(Select-String -LiteralPath $inf -Pattern $driver -SimpleMatch -Quiet)) {
    throw 'The expected Imagesetter model was not found in the local Driver Store.'
}
$signatures = @(Get-ChildItem -LiteralPath (Split-Path -Parent $inf) -Filter '*.cat' | ForEach-Object {
    $auth = Get-AuthenticodeSignature -LiteralPath $_.FullName
    [pscustomobject]@{ Catalog = $_.Name; Status = $auth.Status.ToString(); Signer = $auth.SignerCertificate.Subject }
})
$signatures | ConvertTo-Json -AsArray | Set-Content -LiteralPath (Join-Path $folder.FullName 'catalog-signatures.json')
if (!($signatures | Where-Object { $_.Status -eq 'Valid' -and $_.Signer -like 'CN=Microsoft Windows,*' })) {
    throw 'The inbox PScript package did not have a valid Microsoft Windows catalog signature.'
}
if (!(Get-PrinterDriver -Name $driver -ErrorAction SilentlyContinue)) {
    Add-PrinterDriver -Name $driver -InfPath $inf
}
$installed = Get-PrinterDriver -Name $driver
if ($installed.MajorVersion -ne 3 -or [IO.Path]::GetFileName($installed.DriverPath) -ine 'PSCRIPT5.DLL') {
    throw 'The installed model is not the version 3 PScript driver.'
}
$port = Join-Path $folder.FullName 'incoming.prn'
$queue = "PdfCraft RC v3 $([Guid]::NewGuid().ToString('N'))"
function Send-Capture($Cli, $Folder, $Case) {
    if ((Test-Path -LiteralPath $port) -or (Get-PrintJob -PrinterName $queue)) { throw 'The fresh queue or port contains previous data.' }
    python .github/qa/pdfcraft-rc-v3-case.py $Cli $Folder $output.FullName $queue $Case
    if ($LASTEXITCODE) { throw "The packaged CLI failed in $Case." }
    $deadline = (Get-Date).AddSeconds(60)
    do {
        if ((Test-Path -LiteralPath $port) -and !(Get-PrintJob -PrinterName $queue)) {
            try {
                $stream = [IO.File]::Open($port, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::None)
                try { $length = $stream.Length } finally { $stream.Dispose() }
                if ($length -gt 0) {
                    Move-Item -LiteralPath $port -Destination (Join-Path $Folder "$Case.prn")
                    return
                }
            } catch [IO.IOException] {}
        }
        Start-Sleep -Milliseconds 250
    } while ((Get-Date) -lt $deadline)
    throw "No complete file arrived for $Case."
}

Add-PrinterPort -Name $port
try {
    Add-Printer -Name $queue -DriverName $driver -PortName $port
    try {
        $created = Get-Printer -Name $queue
        if ($created.PortName -ne $port -or $created.Shared -or $created.DriverName -ne $driver) { throw 'Private queue mismatch.' }
        Set-PrintConfiguration -PrinterName $queue -PaperSize Letter
        [pscustomobject]@{
            Model = $installed.Name; Manufacturer = $installed.Manufacturer; Version = $installed.MajorVersion
            Package = [IO.Path]::GetFileName($inf); DriverFile = [IO.Path]::GetFileName($installed.DriverPath)
            DataFile = [IO.Path]::GetFileName($installed.DataFile); Queue = $queue; FilePort = $true; Shared = $created.Shared
        } | ConvertTo-Json | Tee-Object -FilePath (Join-Path $folder.FullName 'driver.json')
        (Get-PrintConfiguration -PrinterName $queue).PrintTicketXML | Set-Content -LiteralPath (Join-Path $folder.FullName 'queue-default-ticket.xml')
        foreach ($case in 'color', 'gray', 'color-range') {
            Send-Capture $cli.FullName $folder.FullName $case
        }
        $installedOutput = New-Item -ItemType Directory (Join-Path $folder.FullName 'installed')
        # From the release WiX INSTALLFOLDER and App Paths registration for a per-machine install.
        $installPath = Join-Path $env:ProgramFiles 'ArtCraft\PdfCraft'
        $registryPath = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\pdfcraft.exe'
        if ((Test-Path -LiteralPath $installPath) -or (Test-Path -LiteralPath $registryPath)) {
            throw 'The disposable runner already has PdfCraft installed.'
        }
        $msiexec = Join-Path $env:SystemRoot 'System32\msiexec.exe'
        $installLog = Join-Path $installedOutput.FullName 'msi-install.log'
        $quotedMsi = '"{0}"' -f $msi.FullName
        $install = Start-Process -FilePath $msiexec -ArgumentList @('/i', $quotedMsi, '/qn', '/norestart', 'ALLUSERS=1', '/l*v', ('"{0}"' -f $installLog)) -WindowStyle Hidden -Wait -PassThru
        $msiSignature = Get-AuthenticodeSignature -LiteralPath $msi.FullName
        [pscustomobject]@{
            File = $msi.Name; ExitCode = $install.ExitCode; SignatureStatus = $msiSignature.Status.ToString()
            SHA256 = (Get-FileHash -LiteralPath $msi.FullName -Algorithm SHA256).Hash
        } | ConvertTo-Json | Tee-Object -FilePath (Join-Path $installedOutput.FullName 'msi-install.json')
        if ($install.ExitCode -notin 0,3010) { throw "Silent MSI install failed: $($install.ExitCode)." }
        try {
            $app = Join-Path $installPath 'pdfcraft.exe'
            $installedCli = Join-Path $installPath 'pdfcraft-cli.exe'
            $registered = (Get-Item -LiteralPath $registryPath).GetValue('')
            if ($registered -ine $app) { throw "Unexpected installer App Paths registration: $registered" }
            $comparison = foreach ($binary in 'pdfcraft.exe','pdfcraft-cli.exe') {
                $portable = Get-FileHash -LiteralPath (Join-Path $cli.Directory.FullName $binary) -Algorithm SHA256
                $installedBinary = Get-FileHash -LiteralPath (Join-Path $installPath $binary) -Algorithm SHA256
                if ($portable.Hash -ne $installedBinary.Hash) { throw "The installed $binary differs from the portable binary." }
                [pscustomobject]@{ Binary = $binary; SHA256 = $installedBinary.Hash; MatchesPortable = $true }
            }
            $comparison | ConvertTo-Json -AsArray | Tee-Object -FilePath (Join-Path $installedOutput.FullName 'installed-and-portable-hashes.json')
            $installedVersion = (& $installedCli --version | Out-String).Trim()
            if ($LASTEXITCODE -or $installedVersion -ne $version) { throw 'The installed CLI did not report the portable CLI version.' }
            $installedVersion | Set-Content -LiteralPath (Join-Path $installedOutput.FullName 'installed-cli-version.txt')
            Send-Capture $installedCli $installedOutput.FullName 'gray'
            python .github/qa/pdfcraft-rc-v3-installed-ui.py $installPath (Join-Path $output.FullName 'source.pdf') $installedOutput.FullName
            if ($LASTEXITCODE) { throw 'The MSI-installed desktop did not open the synthetic document.' }
        } finally {
            $removeLog = Join-Path $installedOutput.FullName 'msi-uninstall.log'
            $remove = Start-Process -FilePath $msiexec -ArgumentList @('/x', $quotedMsi, '/qn', '/norestart', '/l*v', ('"{0}"' -f $removeLog)) -WindowStyle Hidden -Wait -PassThru
            $remove.ExitCode | Set-Content -LiteralPath (Join-Path $installedOutput.FullName 'msi-uninstall-exit.txt')
            if ($remove.ExitCode -notin 0,3010) { Write-Warning "MSI cleanup returned $($remove.ExitCode) on the disposable runner." }
        }
    } finally { Remove-Printer -Name $queue }
} finally {
    try { Remove-CaptureLocalPort -Name $port } catch { Write-Warning "Private port cleanup on disposable runner: $_" }
}
