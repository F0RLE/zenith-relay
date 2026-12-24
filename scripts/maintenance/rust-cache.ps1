# Local opt-in: .build/rust-cache-budget-gib contains the total debug cache budget.
# Dry run by default. Only Cargo's build and incremental intermediates are eligible.
param([switch]$Apply)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
function Assert-Local([string]$path) {
    if (![IO.Path]::GetFullPath($path).StartsWith("$root\", [StringComparison]::OrdinalIgnoreCase) -or
        (Resolve-Path -LiteralPath $path).ProviderPath -ne $path) { throw "Unexpected path: $path" }
    $item = Get-Item -LiteralPath $path -Force
    while ($item) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Link: $item" }
        $item = if ($item.PSIsContainer) { $item.Parent } else { $item.Directory }
    }
}

function Measure-Cache([IO.DirectoryInfo]$folder) {
    $pending = [Collections.Generic.Stack[IO.DirectoryInfo]]::new()
    $pending.Push($folder)
    $size = 0L
    $latest = $folder.LastWriteTimeUtc
    while ($pending.Count) {
        foreach ($item in $pending.Pop().EnumerateFileSystemInfos()) {
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Link: $item" }
            if ($item.LastWriteTimeUtc -gt $latest) { $latest = $item.LastWriteTimeUtc }
            if ($item -is [IO.DirectoryInfo]) { $pending.Push($item) } else { $size += $item.Length }
        }
    }
    [pscustomobject]@{ Path=$folder.FullName; Size=$size; Latest=$latest }
}

$config = Join-Path $root '.build\rust-cache-budget-gib'
if (!(Test-Path -LiteralPath $config -PathType Leaf)) { return }
Assert-Local $config
$value = [IO.File]::ReadAllText($config).Trim()
if ($value -notmatch '^[1-9][0-9]{0,3}$') { throw 'Expected a positive integer GiB budget.' }
$limit = [long]$value * 1GB
$locks = @()
try {
    $paths = @('desktop\src-tauri\target', 'hosted\server\target', 'hosted\worker\target', 'crates\relay-core\target')
    $rust = Join-Path $root '.build\rust'
    if (Test-Path -LiteralPath $rust) {
        Assert-Local $rust
        foreach ($agent in Get-ChildItem -LiteralPath $rust -Directory) {
            if ($agent.Name -match '^agent-\d+\.\d+\.\d+$') { $paths += ".build\rust\$($agent.Name)" }
        }
    }
    $lockedDirs = @()
    foreach ($relative in $paths) {
        $debugDir = Join-Path $root "$relative\debug"
        if (!(Test-Path -LiteralPath "$debugDir\.cargo-build-lock" -PathType Leaf)) { continue }
        foreach ($name in '.cargo-build-lock','.cargo-lock','.cargo-artifact-lock') {
            $file = Join-Path $debugDir $name
            if (!(Test-Path -LiteralPath $file)) { continue }
            Assert-Local $file
            try { $locks += [IO.File]::Open($file,'Open','ReadWrite','None') }
            catch [IO.IOException] { Write-Host '[cargo] Cache busy; skipping cleanup.'; return }
        }
        $lockedDirs += $debugDir
    }
    $entries = foreach ($debugDir in $lockedDirs) {
        foreach ($kind in 'incremental','build') {
            $dir = Join-Path $debugDir $kind
            if (!(Test-Path -LiteralPath $dir -PathType Container)) { continue }
            Assert-Local $dir
            foreach ($child in ([IO.DirectoryInfo]$dir).EnumerateDirectories()) {
                if ($child.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Link: $child" }
                if ($kind -eq 'incremental') {
                    if ($child.Name -match '^[\w-]+-[a-z0-9]{13}$') { Measure-Cache $child }
                } else {
                    foreach ($hash in $child.EnumerateDirectories()) {
                        if ($hash.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Link: $hash" }
                        if ($hash.Name -match '^[0-9a-f]{16}$') { Measure-Cache $hash }
                    }
                }
            }
        }
    }
    $total = 0L
    foreach ($entry in $entries) { $total += $entry.Size }
    $before = $total
    if ($total -gt $limit) {
        foreach ($entry in $entries | Sort-Object Latest) {
            if ($total -le $limit * 0.85) { break }
            if (!$entry.Size) { continue }
            if ($Apply) {
                Assert-Local $entry.Path
                $current = Measure-Cache ([IO.DirectoryInfo]$entry.Path)
                if ($current.Latest -ne $entry.Latest -or $current.Size -ne $entry.Size) { throw 'Cache changed.' }
                Remove-Item -LiteralPath $entry.Path -Recurse -Force
            }
            $total -= $entry.Size
        }
    }
    $mode = if ($Apply) { 'applied' } else { 'preview' }
    Write-Host ('[cargo] Debug cache ({0}): {1:N2} -> {2:N2} GiB; budget {3} GiB.' -f $mode,($before/1GB),($total/1GB),$value)
    if ($Apply) { [IO.File]::SetLastWriteTimeUtc($config,[DateTime]::UtcNow) }
} finally {
    foreach ($handle in $locks) { $handle.Dispose() }
}
