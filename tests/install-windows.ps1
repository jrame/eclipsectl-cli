[CmdletBinding()]
param([string]$Binary = (Join-Path $PSScriptRoot '..\target\release\eclipsectl.exe'))
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'This installer test requires Windows.'
}
$Binary = (Get-Item -LiteralPath $Binary).FullName
$installer = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\install.ps1')).FullName
$testBase = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$testRoot = Join-Path $testBase ("eclipsectl installer test " + [Guid]::NewGuid().ToString('N'))
$previousRuntime = $env:ECLIPSECTL_RUNTIME_DIR
$started = [Collections.Generic.List[object]]::new()

function Assert-Condition([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw $Message }
}

function Assert-Cli([string]$Exe) {
    $version = & $Exe --version
    Assert-Condition ($LASTEXITCODE -eq 0 -and $version -match '^eclipsectl\s+\S+') 'Unexpected --version response.'
    $helpText = & $Exe --help
    Assert-Condition ($LASTEXITCODE -eq 0 -and [bool]$helpText) '--help failed.'
}

function Start-TestDaemon([string]$Exe, [string]$Runtime) {
    $env:ECLIPSECTL_RUNTIME_DIR = $Runtime
    $daemonProc = Start-Process -FilePath $Exe -ArgumentList @('daemon', 'serve') -WindowStyle Hidden -PassThru
    $started.Add(@{ Process = $daemonProc; Runtime = $Runtime })
    $wait = [Diagnostics.Stopwatch]::StartNew()
    do {
        $raw = & $Exe daemon status --json
        if ($LASTEXITCODE -eq 0) {
            $status = $raw | ConvertFrom-Json
            if ($status.result.running -and $status.result.pid -eq $daemonProc.Id) { return $daemonProc }
        }
        Start-Sleep -Milliseconds 50
    } while (-not $daemonProc.HasExited -and $wait.Elapsed.TotalSeconds -lt 6)
    throw 'The test daemon failed to start.'
}

function Add-BinaryMarker([string]$Path) {
    $stream = [IO.File]::Open($Path, [IO.FileMode]::Append)
    try { $stream.WriteByte(42) } finally { $stream.Dispose() }
}

# Keep the IPC connection pending after its status reply so shutdown can
# acknowledge but cannot finish draining until the fixture releases it.
function Enter-TestDaemonRequest([string]$Runtime, [int]$ExpectedPid) {
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $hashBytes = [Text.Encoding]::UTF8.GetBytes("${sid}:$Runtime")
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $hash = [BitConverter]::ToString($sha.ComputeHash($hashBytes)).Replace('-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
    $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', "eclipsectl-$hash", [IO.Pipes.PipeDirection]::InOut)
    try {
        $pipe.Connect(3000)
        $payload = [Text.Encoding]::UTF8.GetBytes('{"version":1,"action":"status"}')
        $prefix = [BitConverter]::GetBytes([Net.IPAddress]::HostToNetworkOrder($payload.Length))
        $pipe.Write($prefix, 0, $prefix.Length)
        $pipe.Write($payload, 0, $payload.Length)
        $pipe.Flush()
        $reader = [IO.BinaryReader]::new($pipe, [Text.Encoding]::UTF8, $true)
        try {
            $size = [Net.IPAddress]::NetworkToHostOrder($reader.ReadInt32())
            $reply = [Text.Encoding]::UTF8.GetString($reader.ReadBytes($size)) | ConvertFrom-Json
            Assert-Condition ($reply.result.pid -eq $ExpectedPid) 'Test connected to an unexpected daemon.'
        } finally { $reader.Dispose() }
        return $pipe
    } catch {
        $pipe.Dispose()
        throw
    }
}

try {
    $packageDir = Join-Path $testRoot 'bundled package'
    $sourceDir = Join-Path $testRoot 'source checkout'
    $installDir = Join-Path $testRoot 'installed bin'
    $installedRuntime = Join-Path $testRoot 'installed runtime'
    $developmentRuntime = Join-Path $testRoot 'development runtime'
    $devDir = Join-Path $sourceDir 'target\release'
    New-Item -ItemType Directory -Force -Path $packageDir, $devDir, (Join-Path $sourceDir 'src') | Out-Null
    $packageScript = Join-Path $packageDir 'install.ps1'
    $packageBinary = Join-Path $packageDir 'eclipsectl.exe'
    $installed = Join-Path $installDir 'eclipsectl.exe'
    $development = Join-Path $devDir 'eclipsectl.exe'
    Copy-Item -LiteralPath $installer -Destination $packageScript
    Copy-Item -LiteralPath $Binary -Destination $packageBinary
    Copy-Item -LiteralPath $Binary -Destination $development

    $env:ECLIPSECTL_RUNTIME_DIR = $installedRuntime
    & $packageScript -InstallDir $installDir
    Assert-Cli $installed
    $firstHash = (Get-FileHash -LiteralPath $installed).Hash
    $installedDaemon = Start-TestDaemon $installed $installedRuntime
    $otherDaemon = Start-TestDaemon $development $developmentRuntime
    Add-BinaryMarker $packageBinary

    # Select the other runtime on purpose, with both process names identical.
    $wrongRuntimeRefused = $false
    try {
        & $packageScript -InstallDir $installDir -DrainTimeoutSeconds 2
    } catch {
        if ($_.Exception.Message -notmatch 'Could not stop a daemon verified') { throw }
        $wrongRuntimeRefused = $true
    }
    Assert-Condition $wrongRuntimeRefused 'An update for the wrong runtime succeeded.'
    Assert-Condition (-not $installedDaemon.HasExited -and -not $otherDaemon.HasExited) 'Wrong-runtime update stopped a daemon.'
    Assert-Condition ((Get-FileHash -LiteralPath $installed).Hash -eq $firstHash) 'Rejected update modified the original binary.'

    $env:ECLIPSECTL_RUNTIME_DIR = $installedRuntime
    & $packageScript -InstallDir $installDir
    Assert-Condition $installedDaemon.HasExited 'The installed daemon was still running after replacement.'
    Assert-Condition (-not $otherDaemon.HasExited) 'The development daemon was stopped.'
    $upgradedHash = (Get-FileHash -LiteralPath $installed).Hash
    Assert-Condition ($upgradedHash -ne $firstHash -and $upgradedHash -eq (Get-FileHash -LiteralPath $packageBinary).Hash) 'The replacement was not installed.'
    Assert-Cli $installed

    $installedDaemon = Start-TestDaemon $installed $installedRuntime
    $pending = Enter-TestDaemonRequest $installedRuntime $installedDaemon.Id
    try {
        Add-BinaryMarker $packageBinary
        $timedOut = $false
        try {
            & $packageScript -InstallDir $installDir -DrainTimeoutSeconds 1
        } catch {
            if ($_.Exception.Message -notmatch 'Timed out waiting') { throw }
            $timedOut = $true
        }
        Assert-Condition $timedOut 'The installer replaced a binary before the daemon finished draining.'
        Assert-Condition (-not $installedDaemon.HasExited) 'The installer interrupted a draining daemon.'
        Assert-Condition ((Get-FileHash -LiteralPath $installed).Hash -eq $upgradedHash) 'The drain timeout modified the previous installation.'
        Assert-Cli $installed
    } finally { $pending.Dispose() }
    Assert-Condition ($installedDaemon.WaitForExit(6000)) 'The daemon did not exit after releasing the pending request.'
    & $packageScript -InstallDir $installDir
    Assert-Cli $installed

    # A minimal Cargo source fixture exercises compilation with target/release
    # still mapped by the unrelated development daemon.
    Copy-Item -LiteralPath $installer -Destination (Join-Path $sourceDir 'install.ps1')
    @('[package]', 'name = "eclipsectl"', 'version = "99.0.0"', 'edition = "2021"') |
        Set-Content -Encoding ascii -LiteralPath (Join-Path $sourceDir 'Cargo.toml')
    @(
        'fn main() {'
        '    match std::env::args().nth(1).as_deref() {'
        '        Some("--version") => println!("eclipsectl 99.0.0"),'
        '        Some("--help") => println!("source fixture help"),'
        '        _ => std::process::exit(2),'
        '    }'
        '}'
    ) | Set-Content -Encoding ascii -LiteralPath (Join-Path $sourceDir 'src\main.rs')
    Push-Location $sourceDir
    try {
        cargo generate-lockfile --offline
        Assert-Condition ($LASTEXITCODE -eq 0) 'Could not create the fixture lockfile.'
    } finally { Pop-Location }
    $devHash = (Get-FileHash -LiteralPath $development).Hash
    $previousBuild = Join-Path $sourceDir 'target\install\release'
    New-Item -ItemType Directory -Force -Path $previousBuild | Out-Null
    $previousBuildExe = Join-Path $previousBuild 'eclipsectl.exe'
    Copy-Item -LiteralPath $Binary -Destination $previousBuildExe
    $previousBuildDaemon = Start-TestDaemon $previousBuildExe (Join-Path $testRoot 'earlier source build runtime')
    $sourceInstallDir = Join-Path $testRoot 'source install'
    & (Join-Path $sourceDir 'install.ps1') -InstallDir $sourceInstallDir
    $sourceExe = Join-Path $sourceInstallDir 'eclipsectl.exe'
    Assert-Cli $sourceExe
    Assert-Condition ((& $sourceExe --version) -eq 'eclipsectl 99.0.0') 'Unexpected source build.'
    Assert-Condition (-not $otherDaemon.HasExited -and (Get-FileHash -LiteralPath $development).Hash -eq $devHash) 'Source installation affected the development daemon.'
    Assert-Condition (-not $previousBuildDaemon.HasExited) 'Source installation stopped the earlier source build.'
    Write-Output 'Windows installer tests passed.'
} finally {
    $allStopped = $true
    foreach ($entry in $started) {
        try {
            if (-not $entry.Process.HasExited) {
                $env:ECLIPSECTL_RUNTIME_DIR = $entry.Runtime
                & $Binary daemon stop --expect-pid $entry.Process.Id --json | Out-Null
                if (-not $entry.Process.WaitForExit(5000)) { $allStopped = $false }
            }
        } catch {
            $allStopped = $false
        } finally {
            $entry.Process.Dispose()
        }
    }
    $env:ECLIPSECTL_RUNTIME_DIR = $previousRuntime
    if ($allStopped -and (Test-Path -LiteralPath $testRoot)) {
        $cleanup = (Resolve-Path -LiteralPath $testRoot).ProviderPath
        if (-not $cleanup.StartsWith($testBase, [StringComparison]::OrdinalIgnoreCase) -or $cleanup -eq $testBase) {
            throw 'Test directory resolved outside its temporary parent.'
        }
        Remove-Item -LiteralPath $cleanup -Recurse -Force
    }
}
