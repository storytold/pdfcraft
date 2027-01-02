param(
  [Parameter(Mandatory=$true)][string] $FixtureRoot,
  [string] $PackagingRoot = $PSScriptRoot,
  [switch] $PhaseGuardOnly
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PackagingRoot 'nightly.ps1') -FunctionsOnly
$names = @('WINDOWS_CERTIFICATE','WINDOWS_CERTIFICATE_PASSWORD','AZURE_TENANT_ID','AZURE_CLIENT_ID','AZURE_CLIENT_SECRET','AZURE_SIGNING_ENDPOINT','AZURE_SIGNING_ACCOUNT','AZURE_CERT_PROFILE')
function Clear-SigningFixtures { foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name, $null) } }
function Assert-Policy([bool] $Value, [string] $Message) { if (-not $Value) { throw $Message } }
function Invoke-Refusal([scriptblock] $Operation, [string] $Message) {
  $errorText = ''
  try { & $Operation | Out-Null } catch { $errorText = $_.Exception.Message }
  Assert-Policy ($errorText.Contains($Message)) "expected refusal: $Message; got: $errorText"
}
function global:cargo { $global:SigningFixtureCargoCalls++; throw 'FIXTURE_COMPILER_BOUNDARY' }
# The source preflight runs `git` in the real checkout; this fixture owns its own identity, so the
# stub answers for the fixture commit instead of whatever this working copy happens to be at.
function global:git {
  param([Parameter(ValueFromRemainingArguments=$true)][object[]] $Arguments)
  $joined = ($Arguments | ForEach-Object { "$_" }) -join ' '
  if ($joined -match 'rev-parse HEAD$') { $global:LASTEXITCODE = 0; return ('a' * 40) }
  if ($joined -match 'status --porcelain$') { $global:LASTEXITCODE = 0; return '' }
  throw "the fixture must not run git: $joined"
}
function global:Invoke-WebRequest { throw 'fixture must not perform signing downloads' }
$global:SigningFixtureCargoCalls = 0
# The caller's own values, restored in `finally`: this script may run inside a developer's session.
$savedEnvironment = foreach ($name in ($names + @('PDFCRAFT_VERSION', 'PDFCRAFT_BUILD_SHA', 'PDFCRAFT_BUILD_DATE'))) {
  [pscustomobject]@{ Name = $name; Value = [Environment]::GetEnvironmentVariable($name) }
}
if (-not [IO.Path]::IsPathRooted($FixtureRoot)) { throw 'use an owned absolute FixtureRoot' }
$root = Join-Path $FixtureRoot ('signing-policy-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
$version = '0.23.1-nightly.20261121.12345.1.gaaaaaaaaaaaa'
$env:PDFCRAFT_VERSION = $version
# The preflight's other two identities: the fixture commit the version names, and its run date.
$env:PDFCRAFT_BUILD_SHA = 'a' * 40
$env:PDFCRAFT_BUILD_DATE = '2026-11-21'
function Invoke-Build([switch] $BuildOnly) {
  $arguments = @{Arch='x64';Version=$version;Target='x86_64-pc-windows-msvc';TargetDir=$root;Dist=(Join-Path $root 'dist')}
  if ($BuildOnly) { $arguments.BuildOnly = $true }
  & (Join-Path $PackagingRoot 'nightly.ps1') @arguments
}
try {
  Clear-SigningFixtures
  Invoke-Refusal { Invoke-Build } 'requires -BuildOnly'
  Assert-Policy ($global:SigningFixtureCargoCalls -eq 0) 'default mode invoked Cargo'
  Write-Output 'PASS: explicit-build-phase-required'
  if ($PhaseGuardOnly) { return }

  # A local stable build must not silently skip signing when any signing credential is present.
  $previousSignScript = $env:CRAFT_SIGN_SCRIPT
  try {
    $env:CRAFT_SIGN_SCRIPT = $null
    foreach ($name in $names) {
      Clear-SigningFixtures
      [Environment]::SetEnvironmentVariable($name, 'generated-fixture-not-a-secret')
      Invoke-Refusal { & (Join-Path $PackagingRoot 'package.ps1') -Arch x64 } 'Signing credentials are configured but CRAFT_SIGN_SCRIPT is not set'
      Assert-Policy ($global:SigningFixtureCargoCalls -eq 0) 'misconfigured stable signing reached Cargo'
    }
    Write-Output 'PASS: stable signing configuration rejected before compilation'
  } finally {
    $env:CRAFT_SIGN_SCRIPT = $previousSignScript
    Clear-SigningFixtures
  }

  foreach ($name in @('WINDOWS_CERTIFICATE','WINDOWS_CERTIFICATE_PASSWORD','AZURE_CLIENT_SECRET')) {
    Clear-SigningFixtures
    [Environment]::SetEnvironmentVariable($name, 'generated-fixture-not-a-secret')
    Invoke-Refusal { Invoke-Build -BuildOnly } 'Compilation must not receive signing credentials'
    Assert-Policy ($global:SigningFixtureCargoCalls -eq 0) 'key-bearing compilation reached Cargo'
  }
  Write-Output 'PASS: credentials-rejected-before-compilation'

  Clear-SigningFixtures
  Invoke-Refusal { Invoke-Build -BuildOnly } 'FIXTURE_COMPILER_BOUNDARY'
  Assert-Policy ($global:SigningFixtureCargoCalls -eq 1) 'clean compilation did not reach the mocked compiler boundary'
  Assert-Policy (-not (Test-Path (Join-Path $root 'dist'))) 'mocked compilation produced an artifact'
  Write-Output 'PASS: secret-free-build-reaches-only-mocked-boundary'
} finally {
  # Put back exactly what the caller had (an unset variable is restored as unset), and drop the
  # command mocks: a `function global:` binding outlives this script and outranks the real program.
  foreach ($entry in $savedEnvironment) { [Environment]::SetEnvironmentVariable($entry.Name, $entry.Value) }
  foreach ($mock in @('cargo', 'git', 'Invoke-WebRequest')) {
    Remove-Item -LiteralPath "function:global:$mock" -ErrorAction SilentlyContinue
  }
  Remove-Item -LiteralPath $root -Recurse -Force
}
