[CmdletBinding()]
param(
    # The release's FULL zip (Liveleek\ and RELEASE-NOTES.md at its root).
    [Parameter(Mandatory = $true)][string]$FullZip,
    # Defaults to dist\Install Liveleek.exe from Build.ps1.
    [string]$Installer = (Join-Path $PSScriptRoot 'dist\Install Liveleek.exe')
)
# Adds "Install Liveleek.exe" to the root of a FULL zip, beside the Liveleek\ folder it installs,
# then rewrites the zip's .sha256 file ("<hash>  <name>", as the release files have it).
# The zip is changed in place: a copy of the original is kept as <zip>.before-installer.
$ErrorActionPreference = 'Stop'
$FullZip = [IO.Path]::GetFullPath($FullZip)
if (!(Test-Path -LiteralPath $FullZip)) { throw "No zip at $FullZip." }
if ($FullZip -notmatch '-FULL\.zip$') { throw 'Give the FULL zip: the UPDATE zip is applied by the launcher, not by Setup.' }
if (!(Test-Path -LiteralPath $Installer)) { throw 'Run Build.ps1 first (no "Install Liveleek.exe" yet).' }
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem

$zip = [IO.Compression.ZipFile]::OpenRead($FullZip)
try {
    $names = @($zip.Entries | ForEach-Object { $_.FullName })
} finally { $zip.Dispose() }
foreach ($needed in 'Liveleek/Liveleek.exe', 'Liveleek/bin/larp.exe', 'Liveleek/BUILD.txt') {
    if ($names -notcontains $needed) { throw "$needed is not in the zip; Setup needs the Liveleek\ folder at the zip's root." }
}

Copy-Item -LiteralPath $FullZip -Destination ($FullZip + '.before-installer') -Force
$zip = [IO.Compression.ZipFile]::Open($FullZip, [IO.Compression.ZipArchiveMode]::Update)
try {
    $zip.Entries | Where-Object { $_.FullName -eq 'Install Liveleek.exe' } | ForEach-Object { $_.Delete() }
    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $Installer, 'Install Liveleek.exe', [IO.Compression.CompressionLevel]::Optimal)
} finally { $zip.Dispose() }

$hash = (Get-FileHash -LiteralPath $FullZip -Algorithm SHA256).Hash.ToLowerInvariant()
$line = $hash + '  ' + [IO.Path]::GetFileName($FullZip) + "`r`n"
[IO.File]::WriteAllText($FullZip + '.sha256', $line, (New-Object Text.UTF8Encoding($false)))
Write-Host ("Added Setup to {0}`nSHA-256 {1}" -f $FullZip, $hash)
Write-Host 'Players extract the zip and run "Install Liveleek.exe". Upload the zip and its .sha256 together.'
