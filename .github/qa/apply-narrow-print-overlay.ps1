param([string]$App, [string]$Shared, [string]$Evidence)

$ErrorActionPreference = 'Stop'
$base = '0c2e994b5176c8fe05fcc1e0c3834a34df7c4a1e'
$candidate = '7c95c525571a8cffad16e9b54fcc36dd37449992'
$appRevision = '63f30249262f632db5094121f898eb5c640e4925'
if ((git -C $App rev-parse HEAD) -ne $appRevision -or (git -C $Shared rev-parse HEAD) -ne $candidate) { throw 'Unexpected app or shared checkout' }
Push-Location $App
try {
    $metadata = cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc
    if ($LASTEXITCODE) { throw 'Could not resolve locked RC dependencies' }
} finally { Pop-Location }
$library = @((($metadata -join "`n") | ConvertFrom-Json).packages | Where-Object name -eq 'craft-print')
if ($library.Count -ne 1 -or $library[0].source -notlike "git+https://github.com/storytold/craft-libs*#$base") { throw 'Unexpected craft-print in the locked RC dependency graph' }
$cache = git -C (Split-Path -Parent $library[0].manifest_path) rev-parse --show-toplevel
if ($LASTEXITCODE -or (git -C $cache rev-parse HEAD) -ne $base -or (git -C $cache status --porcelain --untracked-files=no)) { throw 'Expected a fresh exact Cargo Git checkout' }
$paths = @(git -C $Shared diff --name-only $base $candidate)
if ($LASTEXITCODE -or $paths.Count -ne 8) { throw 'Unexpected combined source delta' }
$hashes = [ordered]@{}
foreach ($file in $paths) {
    if ($file -notmatch '^crates/print/(?:README\.md|src/[a-z_/]+\.rs)$') { throw "Unexpected overlay path $file" }
    $from = Join-Path $Shared $file
    $to = Join-Path $cache $file
    if (!(Test-Path -LiteralPath $from -PathType Leaf) -or !(Test-Path -LiteralPath $to -PathType Leaf)) { throw "Missing overlay source or target $file" }
    Copy-Item -LiteralPath $from -Destination $to
    $hashes[$file] = (Get-FileHash -LiteralPath $to -Algorithm SHA256).Hash
}
$changes = @(git -C $cache diff --name-only)
if (Compare-Object $paths $changes) { throw 'Unexpected change outside the shared print overlay' }
New-Item -ItemType Directory -Path $Evidence -Force | Out-Null
[ordered]@{
    app_revision = $appRevision
    app_lock_sha256 = (Get-FileHash -LiteralPath (Join-Path $App 'Cargo.lock') -Algorithm SHA256).Hash
    cargo_print_source = $library[0].source
    source_overlay = $candidate
    overlay_files_sha256 = $hashes
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $Evidence 'build-provenance.json')
