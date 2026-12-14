[CmdletBinding()]
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'dist'),
    [switch]$SkipTests
)
# Builds "Install Liveleek.exe" (.NET Framework 4.8, which Windows 10 1903+ and 11 already have)
# and runs its offline self-test. Package.ps1 then puts it in a FULL zip.
$ErrorActionPreference = 'Stop'
if (!(Get-Command dotnet -ErrorAction SilentlyContinue)) { throw 'Install the .NET SDK (9 or 10) before building.' }
$project = Join-Path $PSScriptRoot 'Installer.csproj'
& dotnet build $project -c Release --nologo
if ($LASTEXITCODE -ne 0) { throw 'Installer build failed. See the compiler error above.' }
$built = Join-Path $PSScriptRoot 'bin\Release\net48\Install Liveleek.exe'
if (!(Test-Path -LiteralPath $built)) { throw 'The build did not produce "Install Liveleek.exe".' }
if (!$SkipTests) {
    $report = Join-Path ([IO.Path]::GetTempPath()) ('liveleek-setup-self-test-' + [guid]::NewGuid().ToString('N') + '.txt')
    $process = Start-Process -FilePath $built -ArgumentList @('--self-test', ('"' + $report + '"')) -Wait -PassThru
    $text = if (Test-Path -LiteralPath $report) { Get-Content -LiteralPath $report -Raw } else { '' }
    Remove-Item -LiteralPath $report -Force -ErrorAction SilentlyContinue
    if ($process.ExitCode -ne 0 -or !$text.StartsWith('PASS')) { Write-Host $text; throw 'Installer self-test failed; do not ship this build.' }
    Write-Host $text.Trim()
}
$OutputDirectory = [IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
$exe = Join-Path $OutputDirectory 'Install Liveleek.exe'
Copy-Item -LiteralPath $built -Destination $exe -Force
$hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host ("Built {0} ({1:N0} bytes, SHA-256 {2})" -f $exe, (Get-Item -LiteralPath $exe).Length, $hash)
