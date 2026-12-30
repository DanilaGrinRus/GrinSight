# Authenticode signing of the Windows programs. Off unless GRINSIGHT_SIGN_THUMBPRINT holds the
# SHA-1 thumbprint of a code signing certificate in the current user's store (for a certificate
# in the Certum cloud, SimplySign Desktop has to be signed in). No key or password is read here.
# This is separate from the signature over SHA256SUMS.txt that in-app updating verifies.
# GRINSIGHT_SIGN_TEST=1 accepts a certificate Windows does not trust: for trial runs only.

function Get-GrinSightSigner {
    $thumb = "$env:GRINSIGHT_SIGN_THUMBPRINT".Replace(' ', '').ToUpperInvariant()
    if (!$thumb) { return $null }
    if ($thumb -notmatch '^[0-9A-F]{40}$') { throw 'GRINSIGHT_SIGN_THUMBPRINT is not a SHA-1 thumbprint.' }
    $tool = $env:GRINSIGHT_SIGNTOOL
    if (!$tool) {
        $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
        $tool = Get-ChildItem -Path (Join-Path $kits '10.*\x64\signtool.exe') -ErrorAction SilentlyContinue |
            Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
            Select-Object -First 1 -ExpandProperty FullName
    }
    if (!$tool -or !(Test-Path -LiteralPath $tool -PathType Leaf)) { throw 'signtool.exe was not found.' }
    $stamp = 'http://time.certum.pl'
    @{ Tool = $tool; Thumbprint = $thumb; Timestamp = $stamp
       Arguments = @('sign', '/sha1', $thumb, '/fd', 'sha256', '/tr', $stamp, '/td', 'sha256', '/d', 'GrinSight') }
}

function Assert-GrinSightSignature {
    param([Parameter(Mandatory)][string[]]$Path, [Parameter(Mandatory)]$Signer)
    foreach ($file in $Path) {
        $found = Get-AuthenticodeSignature -LiteralPath $file
        $trusted = $found.Status -eq 'Valid' -or ($env:GRINSIGHT_SIGN_TEST -eq '1' -and $found.Status -eq 'UnknownError')
        if (!$trusted -or $found.SignerCertificate.Thumbprint -ne $Signer.Thumbprint -or !$found.TimeStamperCertificate) {
            throw "Signature check failed ($($found.Status)): $file"
        }
        Write-Host "SIGNED=$file"
    }
}

# Sign and check; does nothing when signing is off.
function Invoke-GrinSightSign {
    param([Parameter(Mandatory)][string[]]$Path)
    $signer = Get-GrinSightSigner
    if (!$signer) { return }
    $tool = $signer.Tool
    $arguments = $signer.Arguments
    & $tool @arguments @Path | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'signtool failed. Is SimplySign Desktop signed in?' }
    Assert-GrinSightSignature -Path $Path -Signer $signer
}
