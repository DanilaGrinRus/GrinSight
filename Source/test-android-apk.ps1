# Check the packaged Java activity and the native code on a new, disposable AVD: an x86_64 APK as it is, an arm64
# APK (the published one) through the image's translation of arm64 code.
param([Parameter(Mandatory)][string]$Apk, [Parameter(Mandatory)][string]$Evidence,
      [string]$Sdk, [string]$VersionName, [int]$VersionCode,
      [ValidateSet('x86_64','arm64-v8a')][string]$ExpectedAbi='x86_64',
      [switch]$LocalXT, [string]$XTPeerLab)
if ($XTPeerLab -and (!$LocalXT -or $ExpectedAbi -ne 'x86_64')) {
    throw 'The optional local peer lab requires the XT x86_64 emulator.'
}
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'package-version.ps1')
. (Join-Path $PSScriptRoot 'tools-release\tools-root.ps1')
if (!$Sdk) { $Sdk = Get-GrinSightTools 'android-sdk' }
$appId = 'org.grinsight.fly'
if ($LocalXT) {
    $appId = 'org.grinsight.fly.xt'
    $VersionName = 'XT'
    $VersionCode = 1
} elseif (!$VersionName -or !$VersionCode) {
    $packageVersion = Get-GrinSightPackageVersion
    if (!$VersionName) { $VersionName = $packageVersion.display }
    if (!$VersionCode) { $VersionCode = $packageVersion.android }
}
$appPattern = [regex]::Escape($appId)
$apkPath = (Resolve-Path -LiteralPath $Apk).Path
$out = (Get-Item -LiteralPath $Evidence).FullName
$testRoot = [IO.Path]::GetTempPath()
$name = 'GrinSightCheck' + [Guid]::NewGuid().ToString('N')
$dir = (New-Item -Type Directory -Path (Join-Path $testRoot $name)).FullName
$env:ANDROID_AVD_HOME = $dir
$env:ANDROID_SDK_ROOT = $Sdk
# The emulator keeps its own files (feature flags, their lock) in a folder of the check. In the user's
# .android it may be refused the lock (controlled folder access), and then it never boots.
if (!$env:ANDROID_EMULATOR_HOME) {
    $env:ANDROID_EMULATOR_HOME = (New-Item -ItemType Directory -Force -Path (Join-Path $testRoot 'GrinSightEmulatorHome')).FullName
}
$adb = Join-Path $Sdk 'platform-tools\adb.exe'
$emulator = Join-Path $Sdk 'emulator\emulator.exe'
$manager = Join-Path $Sdk 'cmdline-tools\latest\bin\avdmanager.bat'
$systemImage = Get-ChildItem -LiteralPath "$Sdk\system-images" -Directory | Sort-Object Name -Descending |
    Where-Object { Test-Path "$($_.FullName)\google_apis\x86_64\system.img" } | Select-Object -First 1
if (!$systemImage) { throw 'Install a Google APIs x86_64 emulator system image.' }
$port = $null
$listeners = [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners().Port
foreach ($n in 5554..5584) {
    if (($n % 2 -eq 0) -and $n -notin $listeners -and ($n+1) -notin $listeners) { $port=$n; break }
}
if (!$port) { throw 'No free port for an isolated Android emulator.' }
$serial = "emulator-$port"
$ours = $false
function Adb([string[]]$Commands) {
    $ErrorActionPreference = 'Continue'
    $reply = @(& $adb -s $serial @Commands 2>&1)
    if ($LASTEXITCODE -ne 0) { throw "adb failed ($LASTEXITCODE) for $($Commands -join ' '): $($reply -join ' ')" }
    return $reply
}
# A question to a booting emulator that may never answer ("adb emu avd name" once hung for a quarter of an
# hour): it is given $Seconds, then stopped, and counts as no answer. The boot limit then still applies.
function Probe([string[]]$Commands, [int]$Seconds = 20) {
    $info = New-Object Diagnostics.ProcessStartInfo
    $info.FileName = $adb
    $info.Arguments = (@('-s', $serial) + $Commands) -join ' '
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.CreateNoWindow = $true
    $probe = [Diagnostics.Process]::Start($info)
    $text = $probe.StandardOutput.ReadToEndAsync()
    $null = $probe.StandardError.ReadToEndAsync()
    if (!$probe.WaitForExit($Seconds * 1000)) {
        try { $probe.Kill() } catch {}
        return @()
    }
    return @($text.Result -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne '' })
}
function WalletHostPid([string]$serviceId) {
    if ($serviceId -notmatch '^[1-9]\d*$') { throw 'Expected a single wallet service PID.' }
    $pattern = '^\s*(\d+)\s+' + [regex]::Escape($serviceId) + '\s+(?:(?:\S*/)?ndk_translation_program_runner_binfmt_misc_arm64\s+)?(?:\S*/)?libfly_paycore_host\.so(?:\s|$)'
    $matching = @(Adb @('shell','ps','-A','-o','PID,PPID,ARGS') | ForEach-Object {
        if ($_ -match $pattern) { $Matches[1] }
    })
    if ($matching.Count -ne 1) { throw 'Expected one native wallet process belonging to this service.' }
    return $matching[0]
}
function Assert-WalletWindowSecure {
    $windows = (Adb @('shell','dumpsys','window','windows')) -join "`n"
    $wallet = [regex]::Match($windows, '(?ms)^\s*Window #\d+ Window\{[^}\n]*' + $appPattern + '/[^}\n]*\}:\s*\n(.*?)(?=^\s*Window #\d+ Window\{|\z)')
    if (!$wallet.Success) { throw 'Unable to inspect the wallet activity window.' }
    $flags = [regex]::Match($wallet.Groups[1].Value, '(?m)^\s*fl=([^\r\n]+)')
    if (!$flags.Success) { throw 'Wallet window flags unavailable.' }
    $names = $flags.Groups[1].Value
    if ($names -match '\bSECURE\b') { return }
    if ($names -match '^0x([0-9a-f]+)\b' -and (([Convert]::ToUInt32($Matches[1],16) -band 0x2000) -ne 0)) { return }
    throw 'Secure display flag missing from wallet activity.'
}
try {
    $image = 'system-images;' + $systemImage.Name + ';google_apis;x86_64'
    & {
        $ErrorActionPreference='Continue'
        'no' | & $manager create avd -n $name -k $image --device 'pixel_6' --path "$dir\disk.avd" *> "$out\avd-create.log"
        if ($LASTEXITCODE -ne 0) { throw 'Unable to create the isolated Android device.' }
    }
    $process = Start-Process -FilePath $emulator -ArgumentList @('-avd',$name,'-port',$port,'-no-window','-no-snapshot','-no-audio','-no-boot-anim','-gpu','software') -WindowStyle Hidden -PassThru -RedirectStandardOutput "$out\emulator.stdout" -RedirectStandardError "$out\emulator.stderr"
    $null = $process.Handle
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Seconds 2
        if ($process.HasExited) { throw 'Isolated emulator exited before boot.' }
        $reported = @(Probe @('emu','avd','name'))
        if ($reported -contains $name) { $ours=$true }
        if ($ours) {
            $booted = @(Probe @('shell','getprop','sys.boot_completed'))
            if ($booted -contains '1') { break }
        }
        if ($clock.Elapsed.TotalSeconds -gt 240) { throw 'Isolated emulator did not finish booting.' }
    } while ($true)
    $installer = Start-Process -FilePath $adb -ArgumentList @('-s',$serial,'install','--no-streaming',"`"$apkPath`"") -PassThru -WindowStyle Hidden -RedirectStandardOutput "$out\adb-install.log" -RedirectStandardError "$out\adb-install.err"
    $null = $installer.Handle
    if (!$installer.WaitForExit(300000)) { $installer.Kill(); throw 'APK installation timed out.' }
    if ($installer.ExitCode -ne 0 -or (Get-Content "$out\adb-install.log" -Raw) -notmatch 'Success') { throw 'APK installation failed.' }
    Write-Output 'PASS Android isolated APK installation'
    $meta = Adb @('shell','dumpsys','package',$appId)
    if (!($meta -match ('primaryCpuAbi=' + [regex]::Escape($ExpectedAbi) + '$'))) { throw "Android did not select the expected ABI: $ExpectedAbi" }
    Write-Output "PASS selected ABI $ExpectedAbi"
    if (!($meta -match ('versionName=' + [regex]::Escape($VersionName) + '$')) -or !($meta -match "versionCode=$VersionCode\b")) { throw 'Wrong installed application version.' }
    if ([int](Adb @('shell','getprop','ro.build.version.sdk')) -ge 33) {
        $null = Adb @('shell','pm','grant',$appId,'android.permission.POST_NOTIFICATIONS')
    }
    foreach ($attempt in 1,2,3) {
        $launch = Adb @('shell','am','start','-W','-n',"$appId/org.grinsight.fly.FlyActivity")
        $launch | Set-Content -LiteralPath "$out\launch-$attempt.txt"
        if (!($launch -match "^Activity: $appPattern/")) { throw 'Wallet did not open in the foreground.' }
        Start-Sleep -Seconds 7
        if (!(Adb @('shell','pidof',$appId))) { throw 'Activity did not stay running.' }
        $servicePid = (Adb @('shell','pidof',($appId + ':core'))).Trim()
        if (!$servicePid) { throw 'Wallet service did not stay running.' }
        $hostPid = WalletHostPid $servicePid
        Assert-WalletWindowSecure
        $crashes = Adb @('logcat','-b','crash','-d')
        if ($crashes -match 'org\.grinsight\.fly|libfly_ui|fly-paycore-host') { throw 'Android reported an application crash.' }
        Write-Output "PASS Android app and core service, start $attempt"
        if ($attempt -eq 1) {
            $firstService = $servicePid
            $firstHost = $hostPid
            $windowPid = (Adb @('shell','pidof',$appId)).Trim()
            if (!$ours -or $windowPid -notmatch '^[1-9]\d*$' -or $windowPid -eq $servicePid) { throw 'Unexpected test window PID.' }
            # Only the two processes of this empty, disposable AVD. The Java service stays up.
            $null = Adb @('shell','input','keyevent','KEYCODE_HOME')
            $null = Adb @('shell','su','0','kill','-TERM',$hostPid)
            $null = Adb @('shell','su','0','kill','-KILL',$windowPid)
            Start-Sleep -Seconds 2
        }
        if ($attempt -eq 2) {
            if ($servicePid -ne $firstService -or $hostPid -eq $firstHost) { throw 'A new native host must start under the original service.' }
            Write-Output 'PASS exited child replaced on reattachment with the same Android service; secure activity window'
            $null = Adb @('shell','am','force-stop',$appId)
        }
    }
    if ($XTPeerLab) {
        # This is a separate loopback test binary, never an APK component.
        if (!$ours -or (Probe @('emu','avd','name')) -notcontains $name) { throw 'Test emulator lost.' }
        $lab = Get-Item -LiteralPath $XTPeerLab
        if ($lab.Name -cnotmatch '^peer_mobile-[a-f0-9]{16}$' -or $lab.PSIsContainer -or
            ($lab.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unexpected XT lab executable.' }
        $dest = '/data/local/tmp/gs-peer-d7bab63'
        $null = Adb @('shell','am','force-stop',$appId)
        $null = Adb @('shell','mkdir','-p',"$dest/tmp")
        $null = Adb @('push',$lab.FullName,"$dest/peer_mobile")
        $digest = (Get-FileHash -LiteralPath $lab.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        if (!((Adb @('shell','sha256sum',"$dest/peer_mobile")) -match "^$digest ")) { throw 'XT peer lab digest mismatch.' }
        $null = Adb @('shell','chmod','700',"$dest/peer_mobile")
        $res = Adb @('shell',"cd $dest && TMPDIR=$dest/tmp ./peer_mobile --include-ignored --test-threads=1 --nocapture")
        $res | Set-Content -Encoding UTF8 -LiteralPath "$out/peer-tests.txt"
        if (!($res -match '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored;')) { throw 'Incomplete peer lab run.' }
        $res
    }
} catch {
    if ($ours) {
        & { $ErrorActionPreference='Continue'; & $adb -s $serial logcat -b crash -d 2>$null } | Set-Content -LiteralPath "$out\crash.txt"
    }
    Write-Error -Message ("Android check: " + $_.Exception.Message) -ErrorAction Continue
    throw
} finally {
    if ($ours) { $null = Probe @('emu','kill') 30 }
    if ($process -and !$process.WaitForExit(55000)) {
        # An emulator left running keeps this script's output open, and whoever reads it waits for ever
        Get-CimInstance Win32_Process | Where-Object { $_.ProcessId -eq $process.Id -or $_.ParentProcessId -eq $process.Id } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction Continue }
        if (!$process.WaitForExit(30000)) { throw 'Isolated emulator has not exited; its test directory is retained.' }
    }
    $base=(Get-Item -LiteralPath $testRoot).FullName.TrimEnd('\')
    $folder=Get-Item -LiteralPath $dir
    if ($folder.Parent.FullName.TrimEnd('\') -ne $base -or $folder.Name -ne $name -or ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unexpected AVD cleanup path.' }
    if (Get-ChildItem -LiteralPath $dir -Force -Recurse -Attributes ReparsePoint) { throw 'Linked file in the isolated AVD.' }
    Remove-Item -LiteralPath $dir -Force -Recurse
}
