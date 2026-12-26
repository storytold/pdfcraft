# Windows x64 offline OCR. Called by the packager, never on a user's first run.
param([Parameter(Mandatory)][string]$BuildDir)
$ErrorActionPreference = 'Stop'
function Get-VerifiedFile([string]$Url, [string]$File, [string]$Digest) {
  if (-not (Test-Path -LiteralPath $File)) {
    Invoke-WebRequest -Uri $Url -OutFile $File
  }
  if ((Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash -ne $Digest) {
    throw "Unexpected SHA256 for $File"
  }
}
function Invoke-BuildStep([string]$Program, [string[]]$Arguments) {
  & $Program @Arguments
  if ($LASTEXITCODE) { throw "$Program failed ($LASTEXITCODE)" }
}
$d = (New-Item -ItemType Directory -Force -Path $BuildDir).FullName
Push-Location $d
try {
  Get-VerifiedFile 'https://codeload.github.com/DanBloomberg/leptonica/tar.gz/refs/tags/1.87.0' 'leptonica.tar.gz' 'FA2B40C5CAEA96D1BB93A97486262AED8731B69CE25A84A6BF5D25323E33F631'
  Get-VerifiedFile 'https://codeload.github.com/tesseract-ocr/tesseract/tar.gz/refs/tags/5.5.5' 'tesseract.tar.gz' 'B02CF6F37CFC95BE5BF7E4B2D39E51997B1AC41F7BEB4E2BD16777BB67561C79'
  foreach ($name in 'leptonica','tesseract') {
    Invoke-BuildStep tar @('-xf',"$name.tar.gz")
  }
  $prefix = "$d/install".Replace('\','/')
  $common = @('-G','Ninja','-DCMAKE_BUILD_TYPE=Release',"-DCMAKE_INSTALL_PREFIX=$prefix",'-DBUILD_SHARED_LIBS=OFF','-DSW_BUILD=OFF','-DCMAKE_EXE_LINKER_FLAGS=-static','-DCMAKE_CXX_FLAGS_RELEASE=-O2 -DNDEBUG','-DCMAKE_C_FLAGS_RELEASE=-O2 -DNDEBUG')
  Invoke-BuildStep cmake (@('-S','leptonica-1.87.0','-B','lept-build') + $common + @('-DENABLE_ZLIB=OFF','-DENABLE_PNG=OFF','-DENABLE_GIF=OFF','-DENABLE_JPEG=OFF','-DENABLE_TIFF=OFF','-DENABLE_WEBP=OFF','-DENABLE_OPENJPEG=OFF','-DBUILD_PROG=OFF'))
  Invoke-BuildStep cmake @('--build','lept-build','--target','install','-j','6')
  Invoke-BuildStep cmake (@('-S','tesseract-5.5.5','-B','tess-build') + $common + @("-DCMAKE_PREFIX_PATH=$prefix",'-DBUILD_TRAINING_TOOLS=OFF','-DDISABLE_CURL=ON','-DDISABLE_ARCHIVE=ON','-DDISABLE_TIFF=ON','-DGRAPHICS_DISABLED=ON','-DDISABLED_LEGACY_ENGINE=ON','-DENABLE_NATIVE=OFF','-DENABLE_UNITY_BUILD=ON'))
  Invoke-BuildStep cmake @('--build','tess-build','--target','install','-j','5')
  $stage = New-Item -ItemType Directory -Path 'payload' -Force
  . (Join-Path $PSScriptRoot 'offline-files.ps1')
  $base = 'https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/87416418657359cb625c412a48b6e1d6d41c29bd'
  New-Item -ItemType Directory -Path 'models' -Force | Out-Null
  foreach ($entry in Get-OfflineOcrFiles) {
    $name = $entry.Source
    Get-VerifiedFile "$base/$name" "models/$name" $entry.Hash
    Copy-Item -LiteralPath "models/$name" -Destination (Join-Path $stage $entry.Name)
  }
  Copy-Item 'install/bin/tesseract.exe' "$stage/pdfcraft-ocr.exe"
  Copy-Item 'tesseract-5.5.5/LICENSE' "$stage/tesseract.LICENCE.txt"
  Copy-Item 'tesseract-5.5.5/AUTHORS' "$stage/tesseract.AUTHORS.txt"
  Copy-Item 'leptonica-1.87.0/leptonica-license.txt' "$stage/leptonica.LICENCE.txt"
  Copy-Item (Join-Path $PSScriptRoot 'offline-ocr.txt') $stage
} finally { Pop-Location }
