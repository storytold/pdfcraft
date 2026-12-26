# Keep the offline package in step with the engine. A digest alone does not enable a language.
function Get-OfflineOcrFiles {
  $source = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '../../crates/ocr/src/tesseract.rs')
  $table = [regex]::Match($source, '(?s)pub const LANGUAGE_CODES:.*?=\s*&\[(.*?)\];')
  if (-not $table.Success) { throw 'Review the Tesseract language table before packaging.' }
  $codes = [regex]::Matches($table.Groups[1].Value, '\("[-a-z0-9]+",\s*"([a-z_]+)"\)')
  if (-not $codes.Count -or $codes.Count -ne [regex]::Matches($table.Groups[1].Value, '\(').Count) {
    throw 'Unexpected Tesseract language table format.'
  }
  $hashes = @{}
  foreach ($line in Get-Content (Join-Path $PSScriptRoot 'offline-ocr.sha256')) {
    if ($line -cnotmatch '^([a-z_]+\.traineddata|LICENSE) ([0-9a-f]{64})$') { throw 'Malformed model digest' }
    if ($hashes.ContainsKey($Matches[1])) { throw "Duplicate digest for $($Matches[1])" }
    $hashes[$Matches[1]] = $Matches[2]
  }
  $names = @('LICENSE') + @($codes | ForEach-Object { $_.Groups[1].Value + '.traineddata' } | Sort-Object -Unique)
  foreach ($name in $names) {
    if (!$hashes.ContainsKey($name)) { throw "Missing pinned digest for $name" }
    $dest = if ($name -eq 'LICENSE') { 'tessdata-fast.LICENCE.txt' } else { $name }
    [pscustomobject]@{ Source = $name; Name = $dest; Hash = $hashes[$name] }
  }
}
