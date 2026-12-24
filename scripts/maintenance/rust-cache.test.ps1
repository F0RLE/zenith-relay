$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) "relay-cache-test-$([guid]::NewGuid())"
$script = "$root\scripts\maintenance\rust-cache.ps1"
$debugDir = "$root\crates\relay-core\target\debug"
$old = "$debugDir\build\example\1234567890abcdef"
$recent = "$debugDir\incremental\example-123456789abcd"
$lock = "$debugDir\.cargo-build-lock"
try {
    foreach ($dir in "$root\scripts\maintenance","$root\.build",$old,$recent) {
        [void][IO.Directory]::CreateDirectory($dir)
    }
    Copy-Item -LiteralPath "$PSScriptRoot\rust-cache.ps1" -Destination $script
    [IO.File]::WriteAllText("$root\.build\rust-cache-budget-gib",'1')
    [IO.File]::WriteAllText("$debugDir\keep.exe",'output')
    $data = [IO.File]::Create("$old\sample.rlib")
    try { $data.SetLength(1GB) } finally { $data.Dispose() }
    [IO.File]::WriteAllText("$recent\example.bin",'keep')
    [IO.Directory]::SetLastWriteTimeUtc($recent,[datetime]::UtcNow.AddSeconds(10))
    $handle = [IO.File]::Create($lock)
    try { & $script -Apply } finally { $handle.Dispose() }
    if (!(Test-Path $old)) { throw 'Ignored lock' }
    & $script
    if (!(Test-Path $old)) { throw 'Dry run deleted a file' }
    $link = New-Item -ItemType Junction -Path "$recent\link" -Target "$root\scripts"
    try {
        & $script -Apply
        throw 'Accepted junction'
    } catch {
        if ($_.Exception.Message -notlike 'Link:*') { throw }
    } finally { Remove-Item -LiteralPath $link.FullName }
    & $script -Apply
    & $script -Apply
    if ((Test-Path $old) -or !(Test-Path "$recent\example.bin") -or !(Test-Path "$debugDir\keep.exe")) {
        throw 'Wrong eviction'
    }
} finally {
    $resolved = (Resolve-Path -LiteralPath $root).ProviderPath
    if ($resolved -eq $root -and !(Get-ChildItem -LiteralPath $root -Recurse -Force -Attributes ReparsePoint)) {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
