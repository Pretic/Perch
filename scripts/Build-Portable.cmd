@echo off
setlocal EnableExtensions DisableDelayedExpansion
set "BUILD_RESULT=1"
echo Perch - Build portable app on Windows x64
echo Requires Python 3.11+, Rust MSVC x64, Visual C++ build tools and Windows SDK.
echo The native files must be prepared separately. This script will not fetch them.
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
set "VCVARS="
if /i "%VSCMD_ARG_TGT_ARCH%"=="x64" goto :build
if not exist "%VSWHERE%" goto :build
for /f "usebackq delims=" %%I in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VCVARS=%%I\VC\Auxiliary\Build\vcvars64.bat"
if not exist "%VCVARS%" goto :build
call "%VCVARS%"
if errorlevel 1 goto :finish

:build
where py.exe >nul 2>&1
if errorlevel 1 goto :python
py -3 -B "%~dp0build_portable.py"
set "BUILD_RESULT=%ERRORLEVEL%"
goto :finish

:python
python -B "%~dp0build_portable.py"
set "BUILD_RESULT=%ERRORLEVEL%"

:finish
if not "%BUILD_RESULT%"=="0" echo Portable build failed. See the messages above.
if not defined CI if /i not "%~1"=="--no-pause" pause
exit /b %BUILD_RESULT%
