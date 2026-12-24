# Install the app without asking anything, start it, see whether its window
# comes up, and remove it.
#
#     packaging/try-windows.ps1 Quell-windows-x64-setup.exe
param([Parameter(Mandatory)][string]$Installer)
$ErrorActionPreference = 'Stop'

function Invoke-Checked([string]$Program, [string[]]$Arguments, [int]$Seconds) {
    # A program with a window has no console to write to.
    $told = New-TemporaryFile
    $complained = New-TemporaryFile
    $process = Start-Process $Program -ArgumentList $Arguments -PassThru `
        -RedirectStandardOutput $told -RedirectStandardError $complained
    $null = $process.Handle
    if (-not $process.WaitForExit($Seconds * 1000)) {
        $process.Kill()
        throw "$Program did not end within $Seconds seconds."
    }
    Get-Content $told, $complained | Write-Host
    if ($process.ExitCode -ne 0) { throw "$Program ended with status $($process.ExitCode)." }
}

Invoke-Checked $Installer @('/S') 120
$folder = Join-Path $env:LOCALAPPDATA 'Quell'
$app = Join-Path $folder 'quell-desktop.exe'
if (-not (Test-Path $app)) { throw "There is no $app after the installation." }
Get-ChildItem $folder | Format-Table Name, Length
# With these the app adds its microphone.
foreach ($file in 'VBCABLE_Setup_x64.exe', 'vbaudio_cable64_win10.sys', 'readme.txt') {
    if (-not (Test-Path (Join-Path $folder "vb-cable\$file"))) { throw "The cable has come without $file." }
}

Invoke-Checked $app @('--check') 90

# It starts along with the computer, next to the clock. Whoever starts it again, or clicks twice,
# gets its window.
$running = Start-Process $app -ArgumentList '--hidden' -PassThru
Start-Sleep 10
if ($running.HasExited) { throw 'The app has ended by itself.' }
$running.Refresh()
if ($running.MainWindowHandle -ne 0) { throw 'The app shows its window although it was told not to.' }
foreach ($i in 1..3) {
    $again = @((Start-Process $app -PassThru), (Start-Process $app -PassThru))
    foreach ($process in $again) {
        if (-not $process.WaitForExit(20000)) { throw 'A second start does not come to an end.' }
    }
    Start-Sleep 2
    $running.Refresh()
    if ($running.HasExited) { throw 'The app has ended when it was started again.' }
    if ($running.MainWindowHandle -eq 0) { throw 'Starting the app again does not open its window.' }
    if (-not $running.Responding) { throw 'The app does not answer after it was started again.' }
}

# What the uninstaller does first.
Invoke-Checked $app @('--quit') 30
if (-not $running.WaitForExit(10000)) { throw 'The app does not end when it is asked to.' }
Invoke-Checked $app @('--quit') 30

Start-Process (Join-Path $folder 'uninstall.exe') -ArgumentList '/S' -Wait
# The uninstaller goes on in a copy of itself.
foreach ($i in 1..30) { if (Test-Path $app) { Start-Sleep 1 } }
if (Test-Path $app) { throw 'The app is still there after it was removed.' }
'It installs, starts and goes away again.'
