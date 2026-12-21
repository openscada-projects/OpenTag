<#
.SYNOPSIS
  Builds the Windows installer (MSI) for the Rust engine with WiX Toolset 5 (ADR-0021).
.EXAMPLE
  pwsh deploy/windows/build-msi.ps1 -Version 0.1.0 -EngineExe engine/target/release/opentag-engine.exe -OutDir out
.NOTES
  Needs `wix` (dotnet tool install --global wix --version 5.0.2) and its extensions UI, Util and Firewall
  (wix extension add --global WixToolset.UI.wixext/5.0.2, and so on); the workflow installs them.
  The MSI version is the first three numeric fields of -Version (a pre-release suffix is dropped).
#>
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $EngineExe,
    [Parameter(Mandatory)] [string] $OutDir,
    [string] $WixVersion = '5.0.2'
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$root = Resolve-Path (Join-Path $here '..\..')
$msiVersion = ($Version -split '[-+]')[0]
if ($msiVersion -notmatch '^\d+\.\d+\.\d+$') { throw "version '$Version' is not X.Y.Z[-pre]" }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$work = Join-Path ([IO.Path]::GetTempPath()) ("opentag-msi-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $work | Out-Null

# The licence text for the wizard's licence page, as RTF
$text = Get-Content (Join-Path $root 'LICENSE') -Raw
$text = $text.Replace('\', '\\').Replace('{', '\{').Replace('}', '\}')
$text = ($text -split "\r?\n") -join "\par`r`n"
$text = [regex]::Replace($text, '[^\x00-\x7f]', { param($m) '\u' + [int][char]$m.Value + '?' })
$rtf = Join-Path $work 'license.rtf'
Set-Content -Path $rtf -Value ('{\rtf1\ansi\deff0{\fonttbl{\f0 Consolas;}}\f0\fs18 ' + $text + '}') -Encoding ascii

$msi = Join-Path (Resolve-Path $OutDir) "opentag-engine-$Version-windows-x86_64.msi"
$wixArgs = @(
    'build', (Join-Path $here 'opentag-engine.wxs'),
    '-arch', 'x64',
    '-ext', "WixToolset.UI.wixext/$WixVersion",
    '-ext', "WixToolset.Util.wixext/$WixVersion",
    '-ext', "WixToolset.Firewall.wixext/$WixVersion",
    '-d', "Version=$msiVersion",
    '-d', "EngineExe=$((Resolve-Path $EngineExe).Path)",
    '-d', "WebUiUrl=$(Join-Path $here 'opentag-web-ui.url')",
    '-d', "LicenseRtf=$rtf",
    '-o', $msi
)
Write-Host "wix $($wixArgs -join ' ')"
& wix @wixArgs
if ($LASTEXITCODE -ne 0) { throw "wix build exited $LASTEXITCODE" }
Remove-Item -Recurse -Force $work
Write-Host "built $msi ($msiVersion)"
