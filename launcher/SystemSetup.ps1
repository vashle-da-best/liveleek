param(
    [ValidateSet('Inspect','Plan','ReadNvidia','ApplyNvidia','RemoveNvidia')]
    [string]$Action = 'Inspect',
    [ValidateRange(0,131072)]
    [int]$VramMiB = 0,
    [ValidateSet(1024,2048)]
    [int]$ShaderHeapMiB = 1024
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$runtime = Join-Path $PSScriptRoot 'bin\larp.exe'

# A program's output lines, or none if it is missing, fails to start or runs past $Milliseconds
# (a driver tool that hangs must not hang setup). Both streams are read, so neither can fill and block.
function Invoke-Bounded([string]$File, [string]$Arguments, [int]$Milliseconds = 10000) {
    $info = New-Object Diagnostics.ProcessStartInfo $File, $Arguments
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.CreateNoWindow = $true
    try { $process = [Diagnostics.Process]::Start($info) } catch { return @() }
    $out = $process.StandardOutput.ReadToEndAsync()
    $null = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit($Milliseconds)) {
        try { $process.Kill() } catch {}
        return @()
    }
    return @($out.Result -split "`r?`n" | Where-Object { $_ -ne '' })
}

switch ($Action) {
    'ReadNvidia'   { & $runtime nv-profile; exit $LASTEXITCODE }
    'ApplyNvidia'  { & $runtime nv-profile --mb $ShaderHeapMiB; exit $LASTEXITCODE }
    'RemoveNvidia' { & $runtime nv-profile --remove; exit $LASTEXITCODE }
    'Plan' {
        # Liveleek 1.2.47 and later compute this themselves (Setup.cs PlanFor); kept for scripts.
        if ($VramMiB -lt 4096) { throw 'Enter at least 4 GiB of dedicated VRAM to calculate a starting profile.' }
        $reserved = 1648
        $card = $VramMiB - $reserved
        $stream = if ($VramMiB -lt 10240) { 2500 } else { 3000 }
        $console = if ($VramMiB -lt 10240) { 'series-s' } else { 'series-x' }
        [pscustomobject]@{ VramMiB=$VramMiB; HeadroomMiB=$reserved; CardMiB=$card; StreamMiB=$stream; Console=$console } |
            ConvertTo-Json -Compress
        exit
    }
}

$gpus = @()
$smi = Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue
if ($smi) {
    # BAR1 (the CPU's window into the card's memory; over 256 MiB means Resizable BAR is on), in the
    # order nvidia-smi lists the cards, beside each card's name and memory.
    $bar1 = @()
    $inBar1 = $false
    foreach ($line in (Invoke-Bounded $smi.Source '-q -d MEMORY')) {
        if ($line -match '^\s*BAR1 Memory Usage') { $inBar1 = $true; continue }
        if ($inBar1 -and $line -match '^\s*Total\s*:\s*(\d+)\s*MiB') { $bar1 += [int]$matches[1]; $inBar1 = $false }
    }
    $index = 0
    foreach ($line in (Invoke-Bounded $smi.Source '--query-gpu=name,memory.total --format=csv,noheader,nounits')) {
        if ($line -match '^(.*),\s*(\d+)\s*$') {
            $gpus += [pscustomobject]@{
                Name=$matches[1].Trim(); MiB=[int]$matches[2]; Source='NVIDIA SMI'
                Bar1MiB=if ($index -lt $bar1.Count) { $bar1[$index] } else { 0 }
            }
            $index++
        }
    }
}
# Windows' WMI AdapterRAM field is 32-bit. Use the driver's QWORD value only.
$class = 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'
$active = @(try { Get-CimInstance Win32_VideoController -OperationTimeoutSec 15 -ErrorAction Stop | ForEach-Object Name } catch {})
$gpus += @(Get-ChildItem -LiteralPath $class -ErrorAction SilentlyContinue | ForEach-Object {
    $gpu = Get-ItemProperty -LiteralPath $_.PSPath -ErrorAction SilentlyContinue
    if (-not $gpu) { return }
    $bytes = $gpu.'HardwareInformation.qwMemorySize'
    if ($bytes -is [byte[]] -and $bytes.Length -eq 8) { $bytes = [BitConverter]::ToUInt64($bytes,0) }
    # With WMI unavailable, every adapter the driver registry lists is taken.
    $listed = ($active.Count -eq 0) -or ($gpu.DriverDesc -in $active)
    if ($gpu.DriverDesc -and $listed -and $gpu.DriverDesc -notlike 'Microsoft Basic*' -and $bytes -is [ValueType] -and $bytes -gt 0) {
        $name = $gpu.DriverDesc
        if ($name -notlike '*NVIDIA*' -or -not ($gpus | Where-Object Source -eq 'NVIDIA SMI')) {
            [pscustomobject]@{ Name=$name; MiB=[int]($bytes / 1MB); Source='Driver registry'; Bar1MiB=0 }
        }
    }
})
try { $system = Get-CimInstance Win32_ComputerSystem -OperationTimeoutSec 15 -ErrorAction Stop } catch { $system = $null }
$hags = (Get-ItemProperty -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' -Name HwSchMode -ErrorAction SilentlyContinue).HwSchMode
[pscustomobject]@{
    GPUs=@($gpus | Sort-Object -Property Name,MiB -Unique)
    RamGiB=if ($system) { [int][math]::Round($system.TotalPhysicalMemory / 1GB) } else { 0 }
    PagefileAutomatic=if ($system) { [bool]$system.AutomaticManagedPagefile } else { $false }
    HagsSetting=if ($hags -eq 2) { 'On requested' } elseif ($hags -eq 1) { 'Off requested' } else { 'Windows-managed' }
    WindowsBuild=[Environment]::OSVersion.Version.Build
} | ConvertTo-Json -Depth 3 -Compress
