[CmdletBinding()]
param(
    # The release's FULL zip, as uploaded to the mirrors.
    [Parameter(Mandatory = $true)][string]$FullZip,
    # Where players download that same zip: one or more https:// addresses, tried in order.
    [Parameter(Mandatory = $true)][string[]]$Url,
    # Your private release key file (from --new-release-key). Never publish it.
    [Parameter(Mandatory = $true)][string]$Key,
    [string]$Notes = '',
    [string]$OutFile = (Join-Path (Split-Path -Parent ([IO.Path]::GetFullPath($FullZip))) 'liveleek-release.json'),
    # The Setup that signs (and checks) it. Defaults to dist\Install Liveleek.exe from Build.ps1.
    [string]$Setup = (Join-Path $PSScriptRoot 'dist\Install Liveleek.exe')
)
# Writes a signed Liveleek release file (format 1; RELEASE-FILE.md, SIGNING.md) for the fallback
# Setup offers when GitHub cannot be reached. Size and SHA-256 come from the zip itself, so a
# mirror can only serve exactly this file; the signature means only your key can make one.
$ErrorActionPreference = 'Stop'
$FullZip = [IO.Path]::GetFullPath($FullZip)
$Key = [IO.Path]::GetFullPath($Key)
$OutFile = [IO.Path]::GetFullPath($OutFile)
if (!(Test-Path -LiteralPath $FullZip)) { throw "No zip at $FullZip." }
if (!(Test-Path -LiteralPath $Key)) { throw "No private key at $Key." }
if (!(Test-Path -LiteralPath $Setup)) { throw "No Setup at $Setup (run Build.ps1, or pass -Setup)." }
$name = [IO.Path]::GetFileName($FullZip)
if ($name -notmatch '^Liveleek-Windows-x64-(.+)-FULL\.zip$') { throw 'Give the FULL zip (Liveleek-Windows-x64-<version>-FULL.zip).' }
$version = $Matches[1]
foreach ($u in $Url) { if ($u -notmatch '^https://') { throw "Every URL must start with https:// ($u)." } }
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($FullZip)
# Windows PowerShell 5.1 writes zip entries with \ ; Setup reads either.
try { $entries = @($zip.Entries | ForEach-Object { $_.FullName.Replace('\', '/') }) } finally { $zip.Dispose() }
foreach ($needed in 'Liveleek/Liveleek.exe', 'Liveleek/bin/larp.exe') {
    if ($entries -notcontains $needed) { throw "$needed is not in the zip; Setup needs the Liveleek\ folder at its root." }
}
$release = [ordered]@{
    product   = 'Liveleek'
    version   = $version
    notes     = $Notes
    published = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
    full      = [ordered]@{
        name   = $name
        size   = (Get-Item -LiteralPath $FullZip).Length
        sha256 = (Get-FileHash -LiteralPath $FullZip -Algorithm SHA256).Hash.ToLowerInvariant()
        urls   = @($Url)
    }
}
$inner = Join-Path ([IO.Path]::GetTempPath()) ('liveleek-release-' + [guid]::NewGuid().ToString('N') + '.json')
[IO.File]::WriteAllText($inner, ($release | ConvertTo-Json -Depth 4 -Compress), (New-Object Text.UTF8Encoding($false)))
Remove-Item -LiteralPath ($OutFile + '.error.txt') -Force -ErrorAction SilentlyContinue
try {
    $p = Start-Process -FilePath $Setup -ArgumentList @('--sign-release', ('"' + $Key + '"'), ('"' + $inner + '"'), ('"' + $OutFile + '"')) -Wait -PassThru
} finally { Remove-Item -LiteralPath $inner -Force -ErrorAction SilentlyContinue }
if ($p.ExitCode -ne 0) {
    $why = if (Test-Path -LiteralPath ($OutFile + '.error.txt')) { Get-Content -LiteralPath ($OutFile + '.error.txt') -Raw } else { 'no reason given' }
    Remove-Item -LiteralPath ($OutFile + '.error.txt') -Force -ErrorAction SilentlyContinue
    throw "Signing failed: $why"
}
Write-Host "Wrote $OutFile (Liveleek $version, signed)"
Write-Host 'Players load it in Setup with "Use a release file..." when GitHub cannot be reached.'
