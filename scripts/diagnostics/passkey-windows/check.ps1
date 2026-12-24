param(
    [ValidateSet("Status", "WebView", "Registration", "Interactive", "Native", "Picker")][string]$Mode = "Status",
    [string]$WorkRoot = [IO.Path]::GetTempPath(),
    [string]$WebViewCore,
    [string]$Loader
)
# Run from an x64 Developer PowerShell with Windows SDK 28000 or later.
# Registration uses a unique test package and requires existing Developer Mode.
$ErrorActionPreference = "Stop"
$WorkRoot = [IO.Path]::GetFullPath($WorkRoot, $PWD.Path)
$name = "Zenith.Relay.PasskeyProbe"
$build = Join-Path $WorkRoot ("relay-passkey-" + [guid]::NewGuid().ToString("N"))
$package = Join-Path $build "package"
$exe = Join-Path $package "probe.exe"
$log = Join-Path $package "result.log"
function Build-WebView {
    if (!$WebViewCore) {
        $WebViewCore = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" `
            -products '*' -find 'Common7\IDE\PrivateAssemblies\Microsoft.Web.WebView2.Core.dll' | Select-Object -First 1
    }
    if (!$Loader) {
        $cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$HOME\.cargo" }
        $Loader = (Get-Item "$cargo\registry\src\*\webview2-com-sys-0.39.*\x64\WebView2Loader.dll" |
            Sort-Object FullName -Descending | Select-Object -First 1).FullName
    }
    foreach ($file in @($WebViewCore, $Loader)) {
        if (!$file) { throw "Set -WebViewCore and -Loader to signed Microsoft WebView2 SDK files (x64)." }
        $signature = Get-AuthenticodeSignature -LiteralPath $file
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '^CN=Microsoft Corporation,') {
            throw "Not a signed Microsoft SDK binary: $file"
        }
        Copy-Item -LiteralPath $file -Destination $build
    }
    New-Item -ItemType Directory -Path site | Out-Null
    Copy-Item -LiteralPath "$PSScriptRoot\index.html","$PSScriptRoot\verify.js" -Destination site
    & "$env:windir\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /platform:x64 /warnaserror `
        /r:Microsoft.Web.WebView2.Core.dll /out:local-test.exe "$PSScriptRoot\WebView.cs"
    if ($LASTEXITCODE) { throw "WebView2 build failed: $LASTEXITCODE" }
}
function Test-WebView([string]$kind) {
    $vectors = & .\status.exe test
    if ($LASTEXITCODE -or $vectors.Count -ne 4) { throw "Invalid test vector: $LASTEXITCODE" }
    & .\local-test.exe $kind @vectors
    if ($LASTEXITCODE) { throw "WebView2 $kind failed: $LASTEXITCODE" }
}
New-Item -ItemType Directory -Path $package | Out-Null
Push-Location $build
try {
    $flags = @("/nologo", "/std:c++20", "/EHsc", "/W4", "/wd4191", "/WX", "/utf-8",
        "$PSScriptRoot\probe.cpp", "ole32.lib", "bcrypt.lib", "crypt32.lib", "runtimeobject.lib",
        "webauthn.lib", "user32.lib")
    & cl @flags /Fe:status.exe
    if ($LASTEXITCODE) { throw "Build failed: $LASTEXITCODE" }
    $status = & .\status.exe status
    $status
    if ($LASTEXITCODE) { throw "Status failed: $LASTEXITCODE" }
    & .\status.exe policy
    if ($LASTEXITCODE) { throw "Synthetic credential policy failed: $LASTEXITCODE" }
    & .\status.exe native-test
    if ($LASTEXITCODE) { throw "Native verification test failed: $LASTEXITCODE" }
    if ($Mode -eq "Native") {
        & .\status.exe native-list
        if ($LASTEXITCODE) { throw "Windows authenticator discovery failed before registration: $LASTEXITCODE" }
    }
    if ($Mode -eq "Status") { return }
    if ($Mode -in "WebView","Interactive") {
        Build-WebView
        Test-WebView offline
        if ($Mode -eq "WebView") { return }
    }
    $interactive = $Mode -in "Interactive","Native","Picker"
    if ($interactive -and !($status -match 'platform_uv=1 hr=00000000')) {
        throw "Windows Hello unavailable. No package registered."
    }
    if (Get-AppxPackage -Name $name) { throw "$name is already installed; left untouched." }
    if ((Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock").AllowDevelopmentWithoutDevLicense -ne 1) {
        throw "Developer Mode is not enabled. Settings were not changed."
    }
    & cl @flags /DPACKAGED_PROBE "/Fe:$exe" /link /subsystem:windows
    if ($LASTEXITCODE) { throw "Package build failed: $LASTEXITCODE" }
    Copy-Item -LiteralPath "$PSScriptRoot\AppxManifest.xml" -Destination $package
    Copy-Item -LiteralPath "$PSScriptRoot\..\..\..\desktop\src-tauri\icons\128x128.png" -Destination "$package\logo.png"
    Add-AppxPackage -Register "$package\AppxManifest.xml"
    try {
        $app = Get-AppxPackage -Name $name | Where-Object InstallLocation -eq $package
        if (!$app) { throw "Local package not found at $package." }
        $action = if ($interactive) { "interactive" } else { "roundtrip" }
        Invoke-CommandInDesktopPackage -PackageFamilyName $app.PackageFamilyName -AppId Probe -Command $exe -Args $action
        if ($action -eq "interactive") {
            try {
                Write-Host "Enable only Zenith Relay (local test) in Settings > Accounts > Passkeys > Advanced options."
                $deadline = [datetime]::UtcNow.AddMinutes(2)
                do {
                    Start-Sleep -Milliseconds 500
                    $result = if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log }
                } until ($result -contains "ready" -or $result -match "^exit=" -or [datetime]::UtcNow -gt $deadline)
                if ($result -notcontains "ready") { throw "Provider not enabled." }
                $callbacks = Join-Path $package "callbacks.log"
                $baseline = @(Get-Content -LiteralPath $callbacks).Count
                if ($Mode -in "Native","Picker") {
                    & .\status.exe ($Mode.ToLowerInvariant())
                    if ($LASTEXITCODE) { throw "Native Windows test failed: $LASTEXITCODE" }
                } else {
                    Test-WebView interactive
                }
            } finally {
                New-Item -ItemType File -Path "$package\stop" | Out-Null
                Start-Sleep -Seconds 2
                if ($null -ne $baseline) {
                    $events = @(Get-Content -LiteralPath $callbacks | Select-Object -Skip $baseline)
                    if (!$events.Count) { Write-Host "No interactive provider callback observed." }
                    $events
                }
            }
            if ($events -notcontains "callback=make-result hr=00000000" -or
                $events -notcontains "callback=get-result hr=00000000") {
                throw "The test provider did not complete both operations."
            }
        }
        $deadline = [datetime]::UtcNow.AddSeconds(20)
        do {
            Start-Sleep -Milliseconds 200
            $result = if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log }
        } until ($result -match "^exit=" -or [datetime]::UtcNow -gt $deadline)
        $result
        if ($result -notcontains "exit=0") { throw "Packaged roundtrip failed or timed out." }
    } finally {
        Get-AppxPackage -Name $name | Where-Object InstallLocation -eq $package | ForEach-Object {
            Remove-AppxPackage -Package $_.PackageFullName
        }
        if (Get-AppxPackage -Name $name) { throw "Check registration of $name before retrying." }
        & .\status.exe status
        if ($LASTEXITCODE) { throw "The test provider might still be registered." }
    }
} finally {
    Pop-Location
}
