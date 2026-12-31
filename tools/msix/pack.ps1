# Builds the MSIX package for Microsoft Store from a compiled MailHerd.exe.
# The package is not signed: the Store signs it. The default identity is only
# for tests; the real one comes from Partner Center and is not secret.
param(
    [Parameter(Mandatory)] [string]$Exe,
    [Parameter(Mandatory)] [string]$Out,
    [string]$IdentityName = 'UniversoInvisible.MailHerd.Test',
    [string]$Publisher = 'CN=MailHerd Test',
    [string]$PublisherName = 'Universo Invisible'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot)

# The Store rejects versions starting with 0, so 0.1.0 becomes 1.1.0.0.
$conf = Get-Content (Join-Path $root 'apps\desktop\tauri.conf.json') -Raw | ConvertFrom-Json
$v = [version]$conf.version
$version = '{0}.{1}.{2}.0' -f ($v.Major + 1), $v.Minor, $v.Build

$makeappx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
    Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
if (-not $makeappx) { throw 'makeappx.exe not found: install the Windows SDK' }

$stage = Join-Path ([IO.Path]::GetTempPath()) ('mailherd-msix-' + [guid]::NewGuid())
New-Item -ItemType Directory $stage | Out-Null
try {
    Copy-Item $Exe (Join-Path $stage 'MailHerd.exe')
    Copy-Item (Join-Path $PSScriptRoot 'images') $stage -Recurse
    Copy-Item (Join-Path $root 'LICENSE') $stage
    $xml = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'AppxManifest.xml'))
    $values = @{
        '__IDENTITY_NAME__' = $IdentityName
        '__PUBLISHER__' = $Publisher
        '__PUBLISHER_NAME__' = $PublisherName
        '__VERSION__' = $version
    }
    foreach ($k in $values.Keys) {
        $xml = $xml.Replace($k, [Security.SecurityElement]::Escape($values[$k]))
    }
    [IO.File]::WriteAllText((Join-Path $stage 'AppxManifest.xml'), $xml)
    & $makeappx.FullName pack /d $stage /p $Out /o
    if ($LASTEXITCODE -ne 0) { throw "makeappx failed: $LASTEXITCODE" }
} finally {
    Remove-Item $stage -Recurse -Force
}
Write-Output "Package $Out version $version"
