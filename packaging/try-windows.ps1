# Install the app without asking anything, start it, see whether its window
# comes up, and remove it.
#
#     packaging/try-windows.ps1 Quell-windows-x64-setup.exe
param([Parameter(Mandatory)][string]$Installer)
$ErrorActionPreference = 'Stop'

function Invoke-Checked([string]$Program, [string[]]$Arguments, [int]$Seconds) {
    $process = Start-Process $Program -ArgumentList $Arguments -PassThru
    if (-not $process.WaitForExit($Seconds * 1000)) {
        $process.Kill()
        throw "$Program did not end within $Seconds seconds."
    }
    if ($process.ExitCode -ne 0) { throw "$Program ended with status $($process.ExitCode)." }
}

Invoke-Checked $Installer @('/S') 120
$folder = Join-Path $env:LOCALAPPDATA 'Quell'
$app = Join-Path $folder 'quell-desktop.exe'
if (-not (Test-Path $app)) { throw "There is no $app after the installation." }
Get-ChildItem $folder | Format-Table Name, Length

Invoke-Checked $app @('--check') 90

# What the uninstaller does first.
$running = Start-Process $app -PassThru
Start-Sleep 10
if ($running.HasExited) { throw 'The app has ended by itself.' }
Invoke-Checked $app @('--quit') 30
if (-not $running.WaitForExit(10000)) { throw 'The app does not end when it is asked to.' }
Invoke-Checked $app @('--quit') 30

Start-Process (Join-Path $folder 'uninstall.exe') -ArgumentList '/S' -Wait
# The uninstaller goes on in a copy of itself.
foreach ($i in 1..30) { if (Test-Path $app) { Start-Sleep 1 } }
if (Test-Path $app) { throw 'The app is still there after it was removed.' }
'It installs, starts and goes away again.'
