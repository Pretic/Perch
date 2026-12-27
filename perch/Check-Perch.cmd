@echo off
setlocal EnableExtensions DisableDelayedExpansion
title Perch - Local check
set "appPath=%LOCALAPPDATA%\Programs\Perch"
set "selected="
set "mode="
set "quiet="

:next
if "%~1"=="" goto :run
if /i "%~1"=="/package" (
  set "mode=-PackageOnly"
) else if /i "%~1"=="/quiet" (
  set "quiet=1"
) else (
  if defined selected goto :usage
  set "appPath=%~f1"
  set "selected=1"
)
shift /1
goto :next

:run
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -File "%~dp0tools\Check-Perch.ps1" -AppDirectory "%appPath%\." %mode%
set "result=%errorlevel%"
echo.
if "%result%"=="0" (
  echo Check finished successfully.
) else (
  echo Check could not complete. Read the message above.
  echo If PowerShell is restricted by policy, this optional check can be skipped.
)
goto :finish

:usage
echo Usage: Check-Perch.cmd [folder containing Perch.exe] [/package] [/quiet]
set "result=1"

:finish
if not defined quiet if not defined CI pause
exit /b %result%
