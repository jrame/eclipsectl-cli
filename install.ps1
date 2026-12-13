[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:USERPROFILE '.local\bin'),
    [ValidateRange(1, 300)]
    [int]$DrainTimeoutSeconds = 30
)
$ErrorActionPreference = 'Stop'

function Get-BinaryVersion([string]$Path) {
    $version = & $Path --version
    if ($LASTEXITCODE -ne 0 -or ($version -join ' ') -notmatch '^eclipsectl(?:\.exe)?\s+\S+') {
        throw 'Staged eclipsectl --version verification failed.'
    }
    $helpText = & $Path --help
    if ($LASTEXITCODE -ne 0 -or -not $helpText) {
        throw 'Staged eclipsectl --help verification failed.'
    }
    return $version
}

function Get-DestinationHolders([string]$Destination) {
    $name = [IO.Path]::GetFileNameWithoutExtension($Destination)
    foreach ($process in Get-Process -Name $name -ErrorAction SilentlyContinue) {
        try {
            if ([string]::Equals($process.Path, $Destination, [StringComparison]::OrdinalIgnoreCase) -and -not $process.HasExited) {
                # Keep the process object alive while validating the PID on the actual named pipe.
                $null = $process.Handle
                $process
            } else {
                $process.Dispose()
            }
        } catch {
            $process.Dispose()
        }
    }
}

$binary = Join-Path $PSScriptRoot 'eclipsectl.exe'
if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
    if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'Cargo.toml') -PathType Leaf)) {
        throw 'Cannot find eclipsectl.exe or Cargo.toml beside this installer.'
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw 'Rust is required for source installation. Alternatively, download a release archive.'
    }
    # Keep normal debug/release outputs free for a running development daemon.
    $buildDir = Join-Path $PSScriptRoot 'target\install'
    $buildHolders = @(Get-DestinationHolders (Join-Path $buildDir 'release\eclipsectl.exe'))
    try {
        if ($buildHolders.Count -gt 0) {
            # A caller may also be using an earlier build from the installer target.
            $buildDir = Join-Path $PSScriptRoot ("target\install-" + [Guid]::NewGuid().ToString('N'))
        }
    } finally {
        foreach ($holder in $buildHolders) { $holder.Dispose() }
    }
    Push-Location $PSScriptRoot
    try {
        cargo build --locked --release --target-dir $buildDir
        if ($LASTEXITCODE -ne 0) { throw 'Cargo build failed. The destination was not modified.' }
    } finally { Pop-Location }
    $binary = Join-Path $buildDir 'release\eclipsectl.exe'
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
$InstallDir = (Get-Item -LiteralPath $InstallDir).FullName
$destination = Join-Path $InstallDir 'eclipsectl.exe'
$id = [Guid]::NewGuid().ToString('N')
$staged = Join-Path $InstallDir ".eclipsectl-$id.exe"
$backup = Join-Path $InstallDir ".eclipsectl-$id.old"
$holders = @()
$retry = 'Wait for commands from this installation to finish, select its runtime with ECLIPSECTL_RUNTIME_DIR if needed, and rerun the installer.'

try {
    Copy-Item -LiteralPath $binary -Destination $staged
    $version = Get-BinaryVersion $staged
    if (Test-Path -LiteralPath $destination -PathType Leaf) {
        $elapsed = [Diagnostics.Stopwatch]::StartNew()
        $holders = @(Get-DestinationHolders $destination)
        if ($holders.Count -gt 0) {
            $stopArgs = @('daemon', 'stop', '--json')
            foreach ($holder in $holders) {
                $stopArgs += @('--expect-pid', [string]$holder.Id)
            }
            $null = & $staged @stopArgs
            if ($LASTEXITCODE -ne 0 -and @($holders | Where-Object { -not $_.HasExited }).Count -gt 0) {
                throw "Could not stop a daemon verified to use '$destination'. $retry"
            }
        }

        # The shutdown acknowledgement precedes draining. Wait for every identified
        # process and for Windows to release the destination before replacing it.
        while (@($holders | Where-Object { -not $_.HasExited }).Count -gt 0) {
            if ($elapsed.Elapsed.TotalSeconds -ge $DrainTimeoutSeconds) {
                throw "Timed out waiting for '$destination' to be released. $retry"
            }
            Start-Sleep -Milliseconds 100
        }
        while ($true) {
            try {
                [IO.File]::Replace($staged, $destination, $backup)
                break
            } catch {
                $cause = $_.Exception
                if ($cause.InnerException) { $cause = $cause.InnerException }
                if (Test-Path -LiteralPath $backup -PathType Leaf) {
                    try {
                        if (Test-Path -LiteralPath $destination -PathType Leaf) {
                            [IO.File]::Replace($backup, $destination, $null)
                        } else {
                            [IO.File]::Move($backup, $destination)
                        }
                    } catch {
                        throw "Replacement failed. The previous binary is backed up as '$backup'. $retry"
                    }
                    throw "Replacement failed and the previous binary was restored. $retry"
                }
                $win32Code = $cause.HResult -band 65535
                if ($win32Code -notin @(5, 32, 33, 1224) -or $elapsed.Elapsed.TotalSeconds -ge $DrainTimeoutSeconds) {
                    throw "Cannot replace '$destination'. $retry $($cause.Message)"
                }
                Start-Sleep -Milliseconds 100
            }
        }
        Remove-Item -LiteralPath $backup -ErrorAction SilentlyContinue
    } else {
        [IO.File]::Move($staged, $destination)
    }
    Write-Output "Installed: $destination"
    if (($env:PATH -split ';') -notcontains $InstallDir) { Write-Output "Add $InstallDir to PATH to use eclipsectl." }
    Write-Output $version
} finally {
    foreach ($holder in $holders) { $holder.Dispose() }
    Remove-Item -LiteralPath $staged -ErrorAction SilentlyContinue
}
