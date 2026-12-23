<#
.SYNOPSIS
  The portable zip: the engine, LICENSE, NOTICE, an example config and the service scripts (RT-09).
.EXAMPLE
  pwsh deploy/windows/package-portable.ps1 -Version 0.1.0 -EngineExe engine/target/release/opentag-engine.exe -OutDir out
#>
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $EngineExe,
    [Parameter(Mandatory)] [string] $OutDir
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$name = "opentag-engine-$Version-windows-x86_64"
$stage = Join-Path ([IO.Path]::GetTempPath()) ("opentag-zip-" + [guid]::NewGuid().ToString('N'))
$dir = Join-Path $stage $name
New-Item -ItemType Directory -Force $dir | Out-Null
Copy-Item $EngineExe (Join-Path $dir 'opentag-engine.exe')
Copy-Item (Join-Path $root 'LICENSE'), (Join-Path $root 'NOTICE') $dir
Copy-Item -Recurse (Join-Path $root 'demo\config') (Join-Path $dir 'example-config')
# what a run of the demo in this checkout left there
foreach ($left in 'users.json', 'users.json.lock', 'opentag.ui.env', 'opentag.ui.env.lock') {
    Remove-Item (Join-Path $dir "example-config\$left") -ErrorAction SilentlyContinue
}
Copy-Item (Join-Path $PSScriptRoot 'portable\*') $dir
New-Item -ItemType Directory -Force $OutDir | Out-Null
$zip = Join-Path (Resolve-Path $OutDir) "$name.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path $dir -DestinationPath $zip
Remove-Item -Recurse -Force $stage
Write-Host "built $zip"
