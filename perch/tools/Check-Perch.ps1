#requires -Version 5.1
<#
.SYNOPSIS
Perch 安装版与便携版的本机自检。仅对来源可信、完整解压的发行包运行。
.DESCRIPTION
默认核对发行包、Windows x64 与 WebView2 注册状态，再用本版本的 --self-test
检查临时索引、检索和计算。不会启动图形界面、枚举用户目录、修改注册表、模拟
按键、截屏、关机、打开其他应用或测试真实全局快捷键。前置检查失败时不会启动
程序。内附的 SHA-256 清单只能用于核对内容完整性，无法证明来源。
报告位于临时目录，只有检查名称、结果、数量和固定说明。不会上传或包含账户、
路径、搜索词、文档、模型、机器标识或原始错误。用完可删除该 JSON。
退出码 0 表示所选检查通过，1 表示遇到问题。按系统策略执行，无需管理员权限。
.EXAMPLE
从源码目录双击 Check-Perch.cmd 检查默认安装目录。可把已解压的程序目录拖到该脚本上。
.EXAMPLE
Check-Perch.cmd "D:\Apps\Perch" /package /quiet 仅核对程序文件，跳过运行时探测和程序自检。
.PARAMETER AppDirectory
待检应用的目录。请使用同一版本源码中的脚本，保留 scripts/windows-runtime.json。
.PARAMETER PackageOnly
只核对包清单、依赖文件和程序架构，不运行 Perch.exe。
.PARAMETER NoReport
不保留汇总文件。自检结束后自动清理本次临时结果。
#>
[CmdletBinding()]
param([string]$AppDirectory, [switch]$PackageOnly, [switch]$NoReport)
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
if (!$AppDirectory) { $AppDirectory = [IO.Path]::Combine($env:LOCALAPPDATA,'Programs','Perch') }
$root = [IO.Path]::GetFullPath($AppDirectory)
$source = [IO.Path]::GetDirectoryName([IO.Path]::GetDirectoryName($PSScriptRoot))
$checks = [Collections.Generic.List[object]]::new()
$script:failed = $false
$script:verified = 0
function Add-PerchCheck([string]$Id, [bool]$Ok, [string]$Label) {
    if (!$Ok) { $script:failed = $true }
    $checks.Add([ordered]@{ id = $Id; ok = $Ok; label = $Label })
    $tag = if ($Ok) { '通过' } else { '未通过' }
    Write-Host "[$tag] $Label"
}

function Get-PackagePath([string]$Relative) {
    # Do not follow absolute paths, alternate streams, traversal or reparse points.
    if ($Relative -notmatch '^(?:(?:runtime|licenses|Icons)/.+|[^/]+)$' -or
        $Relative -match '[\\:*?"<>|\x00-\x1f]' -or $Relative.Length -gt 512) {throw 'path'}
    if (!$Relative.Contains('/') -and $Relative -notin @('Perch.exe','Perch.installed',
        'WebView2Loader.dll','SHA256SUMS.txt',
        'LICENSE','使用说明.txt')) { throw 'scope' }
    $parts = $Relative.Split('/')
    $cursor = $root
    foreach ($segment in $parts) {
        if (!$segment -or $segment -match '[. ]$|^\.|^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$)') {throw 'part'}
        $cursor = [IO.Path]::Combine($cursor,$segment)
        $attr = [IO.File]::GetAttributes($cursor)
        if ($attr -band [IO.FileAttributes]::ReparsePoint) {throw 'link'}
    }
    if (![IO.File]::Exists($cursor)) {throw 'missing'}
    return $cursor
}

function Test-Package {
    if ($root.StartsWith('\\') -or $root.StartsWith('//')) {throw 'local'}
    if ($env:OS -eq 'Windows_NT') {
        $drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($root))
        if ($drive.DriveType -eq [IO.DriveType]::Network) {throw 'network'}
    }
    $runtime = @{}
    $plan = [IO.Path]::Combine($source,'scripts','windows-runtime.json')
    $pins = [IO.File]::ReadAllText($plan,[Text.Encoding]::UTF8) | ConvertFrom-Json
    foreach ($prop in $pins.PSObject.Properties) {
        if (!$prop.Name.StartsWith('perch/')) {throw 'pin'}
        $runtime[$prop.Name.Substring(6)] = $prop.Value[1]
    }
    $manifest = Get-PackagePath 'SHA256SUMS.txt'
    if ([IO.FileInfo]::new($manifest).Length -gt 2097152) {throw 'manifest'}
    $known = @{}
    $hash = [Security.Cryptography.SHA256]::Create()
    try {
        foreach ($line in [IO.File]::ReadAllLines($manifest,[Text.UTF8Encoding]::new($false,$true))) {
            if ($line -notmatch '^([a-f0-9]{64})  (.+)$') {throw 'line'}
            $expected = $Matches[1]
            $rel = $Matches[2]
            if ($known.ContainsKey($rel)) {throw 'duplicate'}
            if ($rel -match '^runtime/' -and !$runtime.ContainsKey($rel)) {throw 'runtime'}
            if ($rel -match '\.(?:exe|dll|cmd|ps1|bat|vbs|js|sh|py)$' -and
                $rel -notin @('Perch.exe','WebView2Loader.dll','runtime/pdfium.dll')) {throw 'unexpected'}
            $known[$rel] = $expected
            $entry = Get-PackagePath $rel
            $stream = [IO.File]::OpenRead($entry)
            try { $actual = [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-','') }
            finally { $stream.Dispose() }
            if ($expected -ne $actual) {throw 'checksum'}
            $script:verified += 1
        }
    } finally { $hash.Dispose() }
    foreach ($item in @('Perch.exe','WebView2Loader.dll','runtime/pdfium.dll',
        'LICENSE','使用说明.txt','licenses/Perch-MIT.txt','licenses/Original-MIT.txt',
        'licenses/WebView2-LICENSE.txt','licenses/WebView2-NOTICE.txt',
        'licenses/vendors/PDFium-Credits.txt','licenses/Rust-Inventory.json','licenses/Rust-Dependencies.txt')) {
        if (!$known.ContainsKey($item)) {throw 'dependency'}
    }
    foreach ($key in $runtime.Keys) {
        if (!$known.ContainsKey($key) -or $runtime[$key] -ne $known[$key]) {throw 'pin'}
    }
    if ([IO.File]::Exists([IO.Path]::Combine($root,'Perch.installed')) -ne $known.ContainsKey('Perch.installed')) {
        throw 'route'
    }
}

function Test-X64Image([string]$Executable) {
    $file = [IO.BinaryReader]::new([IO.File]::OpenRead($Executable))
    try {
        if ($file.ReadUInt16() -ne 0x5a4d) { return $false }
        $file.BaseStream.Position = 60
        $offset = $file.ReadUInt32()
        $file.BaseStream.Position = $offset
        return ($file.ReadUInt32() -eq 0x4550 -and $file.ReadUInt16() -eq 0x8664)
    } finally { $file.Dispose() }
}

function Test-WebViewRegistration {
    # https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution
    $client = 'Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    foreach ($hive in @('CurrentUser','LocalMachine')) {
        $base = $null
        $key = $null
        try {
            $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]$hive,[Microsoft.Win32.RegistryView]::Registry64)
            $prefix = if ($hive -eq 'CurrentUser') { 'SOFTWARE\' } else { 'SOFTWARE\WOW6432Node\' }
            $key = $base.OpenSubKey($prefix + $client,$false)
            if ($key -and ([version]$key.GetValue('pv','0.0.0.0')) -gt [version]'0.0.0.0') {return $true}
        } catch { continue }
        finally {
            if ($null -ne $key) { $key.Dispose() }
            if ($null -ne $base) { $base.Dispose() }
        }
    }
    return $false
}

function Get-LocalTemp {
    $path = [IO.Path]::GetTempPath()
    if ($path.StartsWith('\\') -or ![IO.Directory]::Exists($path)) {throw 'temp'}
    if ($env:OS -eq 'Windows_NT') {
        $drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($path))
        if ($drive.DriveType -ne [IO.DriveType]::Fixed) {throw 'drive'}
    }
    return $path
}

function Invoke-PerchChecks([string]$Executable) {
    $dir = [IO.Path]::Combine((Get-LocalTemp),('Perch-test-' + [guid]::NewGuid().ToString('N')))
    $output = [IO.Path]::Combine($dir,'result.json')
    if ([IO.Directory]::Exists($dir)) {throw 'collision'}
    [void][IO.Directory]::CreateDirectory($dir)
    $process = $null
    try {
        $start = [Diagnostics.ProcessStartInfo]::new()
        $start.FileName = $Executable
        $start.Arguments = '--self-test "' + $output + '"'
        $start.UseShellExecute = $false
        $start.CreateNoWindow = $true
        $start.WorkingDirectory = $dir
        $process = [Diagnostics.Process]::Start($start)
        if (!$process.WaitForExit(45000)) {throw 'timeout'}
        $file = [IO.FileInfo]::new($output)
        if (!$file.Exists -or $file.Length -gt 16384 -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'output'
        }
        $report = [IO.File]::ReadAllText($output,[Text.Encoding]::UTF8) | ConvertFrom-Json
        if ($report.protocol -ne 1 -or $report.ok -isnot [bool]) {throw 'protocol'}
        $items = @{}
        foreach ($item in $report.checks) {
            if ($item.id -notmatch '^[A-Za-z0-9_-]{1,48}$' -or $item.ok -isnot [bool] -or
                $items.ContainsKey($item.id)) {throw 'item'}
            $items[$item.id] = $item.ok
        }
        foreach ($id in @('catalog','search','calc')) {
            if (!$items.ContainsKey($id)) {throw 'incomplete'}
        }
        Add-PerchCheck 'catalog' $items.catalog '临时索引建立'
        Add-PerchCheck 'search' $items.search '测试内容检索'
        Add-PerchCheck 'calc' $items.calc '本地计算'
        if (!$report.ok -or $process.ExitCode -ne 0) {throw 'failed'}
    } finally {
        # Dispose only this exact child and two paths created for this run.
        # Never enumerate processes, delete recursively or touch a running desktop.
        if ($null -ne $process) {
            try {
                if (!$process.HasExited) {
                    $process.Kill()
                    [void]$process.WaitForExit(3000)
                }
            } finally { $process.Dispose() }
        }
        try {
            if (![IO.Directory]::Exists($dir) -or
                ([IO.File]::GetAttributes($dir) -band [IO.FileAttributes]::ReparsePoint)) {throw 'unexpected'}
            [IO.File]::Delete($output)
            [IO.Directory]::Delete($dir,$false)
        } catch { Add-PerchCheck 'cleanup' $false '本次临时目录未能完全清理。未操作其他文件。' }
    }
}

Write-Host 'Perch 本机自检'
Write-Host '只检查程序包和测试数据，不读取个人资料库，不联网。'
Write-Host 'SHA-256 仅用于检查完整性，请先确认程序包来自可信来源。'
$exe = [IO.Path]::Combine($root,'Perch.exe')
try {
    Test-Package
    Add-PerchCheck 'package' $true "清单与程序依赖一致，共核对 $script:verified 个文件"
    foreach ($binary in @('Perch.exe','WebView2Loader.dll','runtime/pdfium.dll')) {
        if (!(Test-X64Image (Get-PackagePath $binary))) {throw 'architecture'}
    }
    Add-PerchCheck 'architecture' $true '程序与本机运行库均为 Windows x64'
    if ($env:OS -eq 'Windows_NT') {
        $v = [Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
        $version = [version]::new($v.FileMajorPart,$v.FileMinorPart,$v.FileBuildPart,$v.FilePrivatePart)
        if ($version -ne [version]'1.0.1.0' -or $v.OriginalFilename -ine 'Perch.exe') {throw 'version'}
        Add-PerchCheck 'version' $true '程序版本 v1.0.1'
    }
} catch {
    Add-PerchCheck 'package' $false '请检查程序目录和 v1.0.1 源码是否完整、版本是否一致。便携版可将解压后的程序目录拖到 Check-Perch.cmd。'
}
if (!$PackageOnly) {
    try {
        if ($env:OS -ne 'Windows_NT' -or ![Environment]::Is64BitOperatingSystem) {throw 'Windows'}
        $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
        if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {throw 'administrator'}
        Add-PerchCheck 'windows' $true '64 位 Windows，普通用户'
        if (Test-WebViewRegistration) {
            Add-PerchCheck 'webview' $true 'WebView2 运行时已注册'
        } else {
            Add-PerchCheck 'webview' $false '未检测到 WebView2 注册信息，请检查运行时。'
        }
    } catch { Add-PerchCheck 'windows' $false '请在 64 位 Windows 下用普通用户运行，不要以管理员身份启动。' }
    if (!$script:failed) {
        try {
            Invoke-PerchChecks $exe
        } catch { Add-PerchCheck 'selftest' $false '内置自检未通过或等待超时。请核对程序版本和临时目录后再试。' }
    } else { Write-Host '前置检查未通过，已跳过程序自检。' }
}
if (!$NoReport) {
    try {
        $reportPath = [IO.Path]::Combine((Get-LocalTemp),('Perch-check-' + [guid]::NewGuid().ToString('N') + '.json'))
        $report = [ordered]@{protocol=1; packageOnly=$PackageOnly.IsPresent; ok=(!$script:failed); verified=$script:verified; checks=$checks.ToArray()}
        $bytes = [Text.UTF8Encoding]::new($true).GetPreamble() + [Text.Encoding]::UTF8.GetBytes(($report | ConvertTo-Json -Depth 4))
        $stream = [IO.File]::Open($reportPath,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None)
        try { $stream.Write($bytes,0,$bytes.Length) } finally { $stream.Dispose() }
        Write-Host "报告仅保存在本机，可直接删除。文件名为 $([IO.Path]::GetFileName($reportPath))，位于 %TEMP% 目录。"
    } catch { Add-PerchCheck 'report' $false '本机报告未能写入临时目录。' }
}
if ($script:failed) {exit 1}
exit 0
