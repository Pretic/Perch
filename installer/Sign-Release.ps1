# Optional Windows release step. Never modifies the unsigned release.
# Requires a trusted code signing certificate in CurrentUser\My and the
# Microsoft Windows SDK. No PFX or password is accepted, stored or exported.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{40}$')][string]$Thumbprint,
    [Parameter(Mandatory)][uri]$TimestampUrl,
    [Parameter(Mandatory)][string]$SignTool
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'This optional step requires Windows.' }
$inputFile = Get-Item -LiteralPath $Installer -Force
if ($inputFile.PSIsContainer -or $inputFile.Name -notmatch '^Perch-[0-9A-Za-z.-]+-Setup-x64\.exe$') {
    throw 'Provide the unsigned Perch setup EXE.'
}
if (!$TimestampUrl.IsAbsoluteUri -or $TimestampUrl.Scheme -ne 'https' -or $TimestampUrl.UserInfo) {
    throw 'Use an HTTPS RFC 3161 timestamp endpoint from your certificate provider.'
}
$tool = Get-Item -LiteralPath $SignTool
$sdk = Get-AuthenticodeSignature -LiteralPath $tool.FullName
if ($tool.Name -ne 'signtool.exe' -or $sdk.Status -ne 'Valid' -or $sdk.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation(,|$)') {
    throw 'Choose an authentic signtool.exe from the Windows SDK.'
}
$cert = Get-ChildItem -Path Cert:\CurrentUser\My -CodeSigningCert |
    Where-Object { $_.Thumbprint -eq $Thumbprint -and $_.HasPrivateKey -and $_.NotBefore -le (Get-Date) -and $_.NotAfter -gt (Get-Date) }
if (!$cert) { throw 'No matching current code signing certificate with a private key.' }
$dest = Join-Path $inputFile.DirectoryName ($inputFile.BaseName + '-Signed.exe')
$work = Join-Path $inputFile.DirectoryName ('Perch-' + [guid]::NewGuid().ToString('N') + '.exe')
if (Test-Path -LiteralPath $dest) { throw 'Signed copy already exists. Move it first.' }
[IO.File]::Copy($inputFile.FullName, $work, $false)
try {
    if ((Get-AuthenticodeSignature -LiteralPath $work).Status -ne 'NotSigned') {
        throw 'Expected an unsigned setup file.'
    }
    & $tool.FullName sign /s My /sha1 $Thumbprint /fd SHA256 /tr $TimestampUrl.AbsoluteUri /td SHA256 /d Perch $work
    if ($LASTEXITCODE -ne 0) { throw 'Signing or timestamp failed.' }
    & $tool.FullName verify /pa /all /tw /v $work
    if ($LASTEXITCODE -ne 0) { throw 'Signature verification failed.' }
    $sig = Get-AuthenticodeSignature -LiteralPath $work
    if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Thumbprint -ne $Thumbprint -or !$sig.TimeStamperCertificate) {
        throw 'Unexpected signer or missing timestamp.'
    }
    [IO.File]::Move($work,$dest)
    Get-FileHash -LiteralPath $dest -Algorithm SHA256
} finally {
    if ([IO.File]::Exists($work)) { [IO.File]::Delete($work) }
}
