[CmdletBinding()]
param(
    [switch] $Offline
)

$ErrorActionPreference = 'Stop'

if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'Build the Worklog Windows package on Windows.'
}

$root = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-pc-windows-msvc'
$targetDir = Join-Path $root 'target'
$outputDir = Join-Path $targetDir 'windows'
$binary = Join-Path $targetDir "$target/release/Worklog.exe"
$archive = Join-Path $outputDir 'Worklog-windows-x64.zip'

$buildArguments = @('build', '--release', '--locked', '--target', $target, '--target-dir', $targetDir)
if ($Offline) {
    $buildArguments += '--offline'
}

Push-Location -LiteralPath $root
try {
    & cargo @buildArguments
    if ($LASTEXITCODE -ne 0) {
        throw "The Worklog release build failed with exit code $LASTEXITCODE."
    }
} finally {
    Pop-Location
}

New-Item -ItemType Directory -Path $outputDir -Force | Out-Null
Compress-Archive -LiteralPath $binary -DestinationPath $archive -Force
Write-Output $archive
