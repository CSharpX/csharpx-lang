# Test only the rename loop without relying on a race with a running tool.
# The clean installation tests separately execute the original installer.
$ErrorActionPreference = 'Stop'
$source = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\install.ps1'))
$start = $source.IndexOf('    function Move-StagedDirectory')
$end = $source.IndexOf('    function Get-Toolchain', $start)
$functionText = $source.Substring($start, $end - $start)
$move = '[IO.Directory]::Move($Source, $Destination)'
if (!$functionText.Contains($move)) { throw 'Missing staged rename' }
$inject = @'
$script:attempts++
if ($script:attempts -le $script:locked) {
    throw [UnauthorizedAccessException]::new('Temporary lock')
}
'@
. ([scriptblock]::Create($functionText.Replace($move, $inject + [Environment]::NewLine + $move)))
function Start-Sleep([int]$Milliseconds) {
    if ($Milliseconds -le 0) { throw 'Invalid retry delay' }
    $script:waits++
}

$root = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
New-Item -ItemType Directory -Path $root | Out-Null
try {
    $src = Join-Path $root 'staged'
    $dest = Join-Path $root 'published'
    [IO.Directory]::CreateDirectory($src) | Out-Null
    $script:attempts = 0
    $script:waits = 0
    $script:locked = 2
    Move-StagedDirectory $src $dest
    if ($attempts -ne 3 -or $waits -ne 2 -or !(Test-Path $dest)) { throw 'Transient failure' }

    [IO.Directory]::CreateDirectory($src) | Out-Null
    $script:attempts = 0
    $script:waits = 0
    $script:locked = 100
    try { Move-StagedDirectory $src $dest; throw 'Overwrote destination' }
    catch [UnauthorizedAccessException] {}
    if ($attempts -ne 1 -or $waits -ne 0) { throw 'Retried existing destination' }

    $script:attempts = 0
    try { Move-StagedDirectory $src (Join-Path $root 'unavailable'); throw 'Unexpected move' }
    catch [UnauthorizedAccessException] {}
    if ($attempts -ne 7 -or $waits -ne 6 -or !(Test-Path $src)) { throw 'Unbounded retry' }
    Write-Host 'Verified transient rename recovery, destination conflicts and bounded failure.'
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
