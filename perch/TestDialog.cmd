@echo off
setlocal EnableExtensions DisableDelayedExpansion
title Perch - Automatic folder switch test
echo With Perch running, leave the Save As dialog open.
echo Switch to a local folder in File Explorer, then switch straight back.
echo Check both the folder and Perch-test.txt, then cancel.
echo This test never reads or writes the selected file.
echo.
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -STA -Command "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Application]::EnableVisualStyles(); $d = New-Object System.Windows.Forms.SaveFileDialog; try { $d.AutoUpgradeEnabled = $true; $d.InitialDirectory = $env:USERPROFILE; $d.FileName = 'Perch-test.txt'; $d.Filter = 'Text (*.txt)|*.txt'; $d.Title = 'Perch - Switch to Explorer, then return'; $d.RestoreDirectory = $true; $d.OverwritePrompt = $true; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Host ('Filename unchanged: ' + ([System.IO.Path]::GetFileName($d.FileName) -eq 'Perch-test.txt')); Write-Host 'No file saved.' } } finally { $d.Dispose() }"
set "result=%errorlevel%"
echo.
if not defined CI if /i not "%~1"=="/quiet" pause
exit /b %result%
