[CmdletBinding()]
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'dist\Liveleek'),
    [switch]$SkipTests
)
$ErrorActionPreference = 'Stop'
if (!(Get-Command dotnet -ErrorAction SilentlyContinue)) { throw 'Install the x64 .NET 10 SDK before building.' }
$project = Join-Path $PSScriptRoot 'Liveleek.csproj'
$OutputDirectory = [IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
if (Test-Path (Join-Path $OutputDirectory 'bin\larp.exe')) { throw 'Build into an empty staging directory, not an existing game installation.' }
& dotnet publish $project -c Release -r win-x64 --self-contained true -o $OutputDirectory
if ($LASTEXITCODE -ne 0) { throw 'Photino publish failed. See the compiler/restore error above.' }
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'SystemSetup.ps1') -Destination $OutputDirectory -Force
$exe = Join-Path $OutputDirectory 'Liveleek.exe'
if (!(Test-Path -LiteralPath $exe)) { throw 'Publish did not produce Liveleek.exe.' }
if (!$SkipTests) {
    foreach ($test in @('--self-test','--web-self-test')) {
        $report = Join-Path $OutputDirectory ($test.TrimStart('-') + '.txt')
        Remove-Item -LiteralPath $report,($report+'.error.txt') -Force -ErrorAction SilentlyContinue
        $process = Start-Process -FilePath $exe -ArgumentList @($test,('"'+$report+'"')) -Wait -PassThru
        if ($process.ExitCode -ne 0 -or !(Test-Path -LiteralPath $report)) {
            if (Test-Path -LiteralPath ($report+'.error.txt')) { Get-Content -LiteralPath ($report+'.error.txt') | Write-Host }
            throw "$test failed; do not install this build yet."
        }
        Get-Content -LiteralPath $report | Write-Host
    }
}
Get-ChildItem -LiteralPath $OutputDirectory | Select-Object Name,Length
Write-Host 'Build staged. Test the Photino window before replacing your current installation.'
