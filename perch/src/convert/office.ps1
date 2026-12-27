# Embedded, fixed source. Paths are never interpolated in script text.
$ErrorActionPreference = 'Stop'
$base = $env:PERCH_OFFICE_DIR
$ext = $env:PERCH_OFFICE_TYPE
$file = [IO.Path]::Combine($base, ('source.' + $ext))
$pdf = [IO.Path]::Combine($base, 'source.pdf')
$stop = [IO.Path]::Combine($base, 'cancel')
switch ($ext) {
    'docx' { $prog='Word.Application'; $binary='WINWORD.EXE' }
    'xlsx' { $prog='Excel.Application'; $binary='EXCEL.EXE' }
    'pptx' { $prog='PowerPoint.Application'; $binary='POWERPNT.EXE' }
    default { exit 40 }
}
$rc = 41
$app = $null
$doc = $null
$security = $null
$events = $null
$alerts = $null
$own = $false
try {
    $reg = [Microsoft.Win32.Registry]::ClassesRoot
    $clsid = $reg.OpenSubKey($prog + '\CLSID').GetValue('')
    $server = $reg.OpenSubKey('CLSID\' + $clsid + '\LocalServer32').GetValue('')
    $match = [regex]::Match($server, '(?i)^\s*[\x22]?(.+?\.exe)(?:[\x22\s]|$)')
    if (!$match.Success) { throw 'unrecognized COM registration' }
    $exe = $match.Groups[1].Value
    if ([IO.Path]::GetFileName($exe) -ne $binary) { throw 'unexpected COM implementation' }
    $sign = Get-AuthenticodeSignature -LiteralPath $exe
    if ($sign.Status -ne 'Valid' -or $sign.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation(,|$)') { throw 'publisher check failed' }
    $rc = 42
    if ($ext -eq 'pptx' -and (Get-Process POWERPNT -ErrorAction SilentlyContinue)) { throw 'PowerPoint already open' }
    if ([IO.File]::Exists($stop)) { throw 'cancelled' }
    $app = New-Object -ComObject $prog
    if ($app.Visible) { throw 'shared application' }
    if ($ext -eq 'docx' -and $app.Documents.Count -gt 0) { throw 'shared session' }
    if ($ext -eq 'xlsx' -and $app.Workbooks.Count -gt 0) { throw 'shared session' }
    if ($ext -eq 'pptx' -and $app.Presentations.Count -gt 0) { throw 'shared session' }
    $own = $true
    $rc = 43
    $security = $app.AutomationSecurity
    $app.AutomationSecurity = 3
    if ([int]$app.AutomationSecurity -ne 3) { throw 'cannot disable macros' }
    $alerts = $app.DisplayAlerts
    switch ($ext) {
        'docx' {
            $app.DisplayAlerts=0
            $doc=$app.Documents.Open($file,$false,$true,$false)
        }
        'xlsx' {
            $app.DisplayAlerts=$false
            $events=$app.EnableEvents
            $app.EnableEvents=$false
            $doc=$app.Workbooks.Open($file,0,$true)
        }
        'pptx' {
            $app.DisplayAlerts=1
            $doc=$app.Presentations.Open($file,-1,0,0)
        }
    }
    if (!$doc.ReadOnly -or [IO.File]::Exists($stop)) { throw 'not read-only or cancelled' }
    switch ($ext) {
        'docx' { $doc.ExportAsFixedFormat($pdf,17) }
        'xlsx' { $doc.ExportAsFixedFormat(0,$pdf) }
        'pptx' { $doc.SaveAs($pdf,32) }
    }
    if ([IO.File]::Exists($pdf)) { $rc=0 }
} catch {
    # The host maps exit codes to localized actions. Do not log user content.
} finally {
    if ($null -ne $doc) {
        try { if ($ext -eq 'pptx') { $doc.Close() } else { $doc.Close($false) } } catch {}
        try { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($doc) } catch {}
    }
    if ($null -ne $app) {
        if ($own) {
            try { if ($null -ne $events) { $app.EnableEvents=$events } } catch {}
            try { if ($null -ne $alerts) { $app.DisplayAlerts=$alerts } } catch {}
            try { if ($null -ne $security) { $app.AutomationSecurity=$security } } catch {}
            try {
                $n = switch ($ext) { 'docx' { $app.Documents.Count } 'xlsx' { $app.Workbooks.Count } 'pptx' { $app.Presentations.Count } }
                if ($n -eq 0 -and !$app.Visible) { $app.Quit() }
            } catch {}
        }
        try { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($app) } catch {}
    }
}
exit $rc
