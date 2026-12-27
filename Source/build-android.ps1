# GrinSight for Android: builds the wallet's programs and interface in an
# arm64 APK, installs that APK on the emulator (an x86_64 image runs it
# through its translation of arm64 code), starts it and saves the process
# list and the error log into <WorkRoot>\out\android-<time>\.
# The x86_64 APK is no longer built unless asked for (-WithX86_64):
# it was built only for the start check, and the check now runs the APK
# that is published.
# The programs are packed as lib*.so: the app's native library folder is the
# one place Android lets an app start programs from.
# Run: powershell -File Source\build-android.ps1
# Local peer prototype: -LocalXT -PackageOnly [-WithX86_64]. Both APKs share
# a one-use test certificate. A later XT build requires a fresh test install.
# Add -M51Acceptance only to that local prototype to start with the M5.1 pair.
# The default (also -StagedLayout for old callers) builds four UI stages
# with a memory-based job limit. -MonolithicLayout is only for local comparisons.
# -WorkRoot (or GRINSIGHT_ANDROID_WORK) is the folder with android-link-stub,
# probe-debug.keystore, the Android targets and out; .build\android by default.
# The Android SDK and Skia come from GRINSIGHT_TOOLS, see tools-release\tools-root.ps1.
param([switch]$NoBuild, [switch]$CoreOnly, [switch]$PackageOnly, [switch]$WithX86_64, [switch]$UnsignedCandidate,
      [string]$SigningPasswordFile,
      [string]$SkiaCacheDirectory = $env:GRINSIGHT_ANDROID_SKIA_CACHE,
      [string]$OutputDirectory,
      [string]$WorkRoot = $(if ($env:GRINSIGHT_ANDROID_WORK) { $env:GRINSIGHT_ANDROID_WORK } else { Join-Path (Split-Path -Parent $PSScriptRoot) '.build\android' }),
      [switch]$LocalXT, [switch]$M51Acceptance, [switch]$StagedLayout, [switch]$MonolithicLayout)
if (($StagedLayout -or $MonolithicLayout) -and ($NoBuild -or $CoreOnly)) {
    throw 'Selecting a layout requires a UI build. Omit -NoBuild and -CoreOnly.'
}
if ($MonolithicLayout -and ($StagedLayout -or $UnsignedCandidate -or $env:GRINSIGHT_RELEASE_SOURCE_TREE)) {
    throw 'MonolithicLayout is only for local comparison builds. Omit -StagedLayout.'
}
if ($M51Acceptance -and !$LocalXT) {
    throw 'M5.1 acceptance is limited to a separate -LocalXT -PackageOnly build.'
}
if ($LocalXT -and (!$PackageOnly -or $CoreOnly -or $NoBuild -or $SigningPasswordFile -or $UnsignedCandidate -or
    $env:GRINSIGHT_RELEASE_SOURCE_TREE -or $env:GRINSIGHT_ANDROID_STORE_PASS -or $env:GRINSIGHT_ANDROID_KEY_PASS)) {
    throw 'Use -LocalXT -PackageOnly for a complete local build without release settings or credentials.'
}
if ((Test-Path Env:GRINSIGHT_XT_SOCKET) -or (Test-Path Env:GRINSIGHT_XT_TEMP_PASS)) { throw 'Reserved XT build environment is already set.' }
if ($UnsignedCandidate -and (!$PackageOnly -or $SigningPasswordFile -or $CoreOnly -or $NoBuild)) {
    throw 'Use -UnsignedCandidate with -PackageOnly for a complete unsigned build.'
}
# Preserve callers using environment credentials, without passing them to the build tools.
$inheritedStorePass = $env:GRINSIGHT_ANDROID_STORE_PASS
$inheritedKeyPass = $env:GRINSIGHT_ANDROID_KEY_PASS
$skiaVariables = 'SKIA_BINARIES_URL', 'FORCE_SKIA_BINARIES_DOWNLOAD', 'FORCE_SKIA_BUILD',
                 'SKIA_SOURCE_DIR', 'SKIA_LIBRARY_SEARCH_PATH', 'SKIA_DEBUG', 'DOCS_RS'
$inheritedSkia = @{}
$previousEncodedFlags = $env:CARGO_ENCODED_RUSTFLAGS
$xtKey = $null
foreach ($name in $skiaVariables) { $inheritedSkia[$name] = [Environment]::GetEnvironmentVariable($name, 'Process') }
try {
if ($LocalXT) {
    $xtPackage = 'org.grinsight.fly.xt'
    $env:GRINSIGHT_XT_SOCKET = "$xtPackage.core"
}
$env:GRINSIGHT_ANDROID_STORE_PASS = $null
$env:GRINSIGHT_ANDROID_KEY_PASS = $null
$ErrorActionPreference = 'Continue'
$core = $PSScriptRoot
. (Join-Path $core 'tools-release\tools-root.ps1')
$root = $WorkRoot
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$out = Join-Path $root "out\android-$stamp"
New-Item -ItemType Directory -Force -Path $out | Out-Null
$log = Join-Path $out 'build.log'
function Say($s) { $line = "$(Get-Date -Format 'HH:mm:ss') $s"; Write-Host $line; Add-Content -Path $log -Value $line -Encoding utf8 }
function Tool($exe, [string[]]$argv) {
    $text = & $exe @argv 2>&1 | ForEach-Object { "$_" } | Out-String
    Add-Content -Path $log -Value $text -Encoding utf8
    return $LASTEXITCODE
}

$buildRecord = $null
if ($env:GRINSIGHT_RELEASE_SOURCE_TREE -and !$CoreOnly) {
    if ($NoBuild) { throw 'A release APK must record the source of its native binaries. Build them with the APK.' }
    $buildRecord = Join-Path $core 'tools-release\build-record.py'
    & py -3 $buildRecord begin
    if ($LASTEXITCODE -ne 0) { throw 'Release input verification failed.' }
}

if (!$NoBuild -and !$CoreOnly) {
    if ([string]::IsNullOrWhiteSpace($SkiaCacheDirectory)) {
        $SkiaCacheDirectory = Get-GrinSightTools 'android-skia'
    }
    if (!(Test-Path -LiteralPath "$core\vendor-crates" -PathType Container)) {
        throw 'The Android UI build requires vendor-crates for offline dependency resolution.'
    }
    # Remove-Item, not SetEnvironmentVariable(name, $null): PowerShell 7.5+ leaves an empty variable behind that way,
    # and an empty DOCS_RS makes skia-bindings take its docs.rs bindings, whose symbols the Skia library does not have.
    foreach ($name in $skiaVariables) { Remove-Item -LiteralPath "env:$name" -ErrorAction SilentlyContinue }
    if (cmd /c 'set DOCS_RS 2>nul') { throw 'DOCS_RS is still set for child processes.' }
    # skia-bindings watches SKIA_BINARIES_URL. Keep it stable across builds of the same pins.
    $cacheArgs = @{ CacheDirectory = $SkiaCacheDirectory; StageDirectory = (Join-Path $root 'android-skia') }
    try { $env:SKIA_BINARIES_URL = & "$core\stage-android-skia.ps1" @cacheArgs }
    catch { throw "Android Skia preparation failed: $($_.Exception.Message)" }
}

$sdk = Get-GrinSightTools 'android-sdk'
$ndk = Join-Path $sdk 'ndk\30.0.16248370'
$bt = Join-Path $sdk 'build-tools\37.0.0'
$jar = Join-Path $sdk 'platforms\android-37.2\android.jar'
$adb = Join-Path $sdk 'platform-tools\adb.exe'
$emu = Join-Path $sdk 'emulator\emulator.exe'
$llvm = Join-Path $ndk 'toolchains\llvm\prebuilt\windows-x86_64\bin'
foreach ($required in $jar, "$bt\aapt2.exe", "$bt\d8.bat", "$bt\apksigner.bat", "$bt\zipalign.exe", "$llvm\llvm-ar.exe") {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) { throw "Missing Android SDK component: $required" }
}
# Update the compiler independently of Android runtime behaviour and device support.
$api = 26
# Pin the ABI and filename spelling for each build.
$targets = @(@{ triple = 'aarch64-linux-android'; abi = 'arm64-v8a'; label = 'arm64' })
if ($WithX86_64) { $targets += @{ triple = 'x86_64-linux-android'; abi = 'x86_64'; label = 'x86_64' } }
# See android-core-build.ps1: lmdb-master-sys asks for advapi32 when built on Windows.
$stub = Join-Path $root 'android-link-stub'
New-Item -ItemType Directory -Force -Path $stub | Out-Null
if (-not (Test-Path "$stub\libadvapi32.a")) { & (Join-Path $llvm 'llvm-ar.exe') rc "$stub\libadvapi32.a" | Out-Null }
foreach ($t in $targets) {
    $triple = $t.triple
    $upper = $triple.Replace('-', '_').ToUpper()
    $lower = $triple.Replace('-', '_')
    $clang = Join-Path $llvm "$triple$api-clang.cmd"
    Set-Item "env:CARGO_TARGET_${upper}_LINKER" $clang
    Set-Item "env:CC_$lower" $clang
    Set-Item "env:CXX_$lower" (Join-Path $llvm "$triple$api-clang++.cmd")
    Set-Item "env:AR_$lower" (Join-Path $llvm 'llvm-ar.exe')
    Set-Item "env:RANLIB_$lower" (Join-Path $llvm 'llvm-ranlib.exe')
}
$env:ANDROID_NDK_HOME = $ndk; $env:ANDROID_NDK_ROOT = $ndk; $env:ANDROID_NDK = $ndk
Say "NDK $ndk"

$coreTarget = Join-Path $root 'target-android-core'
$uiTarget = $coreTarget
# XT, comparison builds and direct Cargo runs can all replace the same .so.
# Invalidate before building. Only allow reuse of the verified default UI.
foreach ($t in $targets) {
    if ($CoreOnly) { continue }
    $marker = Join-Path $root ('android-ui-variant-' + $t.abi + '.txt')
    if (!$NoBuild) {
        [IO.File]::WriteAllText($marker, 'pending')
        continue
    }
    $library = Join-Path $uiTarget "$($t.triple)\release\libfly_ui.so"
    if (!(Test-Path -LiteralPath $marker -PathType Leaf) -or !(Test-Path -LiteralPath $library -PathType Leaf) -or
        [IO.File]::ReadAllText($marker) -cne ('staged:' + (Get-FileHash -LiteralPath $library -Algorithm SHA256 -ErrorAction Stop).Hash)) {
        throw "Rebuild the standard Android UI for $($t.abi). Omit -NoBuild."
    }
}
$withExchange = $env:GRINSIGHT_WITH_EXCHANGE -eq '1'
if ($env:GRINSIGHT_WITH_EXCHANGE -and $env:GRINSIGHT_WITH_EXCHANGE -notin '0','1') { throw 'GRINSIGHT_WITH_EXCHANGE must be 0 or 1.' }
$hostFeatures = @()
if ($env:GRINSIGHT_RELEASE_SOURCE_TREE) { $hostFeatures += 'release-package' }
if ($withExchange) { $hostFeatures += 'exchange-orkoswap' }
$hostFlags = '--bin fly-paycore-host'
if ($hostFeatures) { $hostFlags += ' --features ' + ($hostFeatures -join ',') }
$chainFlags = if ($M51Acceptance) { '--features m51-acceptance' } else { '' }
$coreJobs = @(
    @{name='host'; dir="$core\paycore\host"; flags=$hostFlags},
    @{name='chain'; dir="$core\chain\fly-chain"; flags=$chainFlags},
    @{name='mailbox'; dir="$core\transport\mailbox-nostr"; flags='--bin fly-mailbox'},
    @{name='onion'; dir="$core\onion"; flags='--bin fly-onion'},
    @{name='board'; dir="$core\transport\board-nostr"; flags='--bin fly-board'}
)
if ($withExchange) { $coreJobs += @{name='exchange'; dir="$core\transport\exchange-orkoswap"; flags='--bin fly-exchange'} }
$pathCheck = Join-Path $core 'tools-release\build-paths.py'
if (-not $NoBuild) {
    $encoded = & py -3 $pathCheck json $root
    if ($LASTEXITCODE -ne 0) { throw 'Cannot prepare Android path mappings.' }
    [string[]]$releaseFlags = ConvertFrom-Json -InputObject $encoded
    # Encoded flags take priority over target flags. Keep the Android link stub.
    $env:CARGO_ENCODED_RUSTFLAGS = ($releaseFlags + @('-L', "native=$stub")) -join [char]31
    foreach ($t in $targets) {
        $triple = $t.triple
        $workers = & py -3 "$core\tools-release\build-jobs.py" core
        if ($LASTEXITCODE -ne 0 -or $workers -notmatch '^[1-8]$') { throw 'Invalid build job count.' }
        foreach ($job in $coreJobs) {
            $name, $dir, $extra = $job.name, $job.dir, $job.flags
            $env:CARGO_TARGET_DIR = $coreTarget
            $started = Get-Date
            $part = Join-Path $out "build-$name-$triple.log"
            Push-Location $dir
            cmd /c "cargo build --release --locked --offline --jobs $workers --timings --target $triple $extra 2>&1" | Out-File -FilePath $part -Encoding utf8
            $code = $LASTEXITCODE
            Pop-Location
            Say "$name $triple build exit=$code jobs=$workers seconds=$([int]((Get-Date) - $started).TotalSeconds)"
            if ($code -ne 0) { Select-String -Path $part -Pattern 'error' | Select-Object -First 15 | ForEach-Object { Say ("   " + $_.Line) }; exit 1 }
        }
        if ($CoreOnly) { continue }
        # Both Cargo and the pinned Skia binary input are offline.
        $workers = & py -3 "$core\tools-release\build-jobs.py" ui
        if ($LASTEXITCODE -ne 0 -or $workers -notmatch '^[1-8]$') { throw 'Invalid UI job count.' }
        $env:CARGO_TARGET_DIR = $uiTarget
        $started = Get-Date
        $part = Join-Path $out "build-ui-$triple.log"
        Push-Location "$core\ui\app"
        $uiFlags = if ($MonolithicLayout) { '--no-default-features' } else { '' }
        cmd /c "cargo build --release --locked --offline --jobs $workers --timings --lib --target $triple $uiFlags 2>&1" | Out-File -FilePath $part -Encoding utf8
        $code = $LASTEXITCODE
        Pop-Location
        Say "ui $triple build exit=$code jobs=$workers seconds=$([int]((Get-Date) - $started).TotalSeconds)"
        if ($code -ne 0) { Select-String -Path $part -Pattern 'error' | Select-Object -First 15 | ForEach-Object { Say ("   " + $_.Line) }; exit 1 }
        if (!$MonolithicLayout) {
            & py -3 "$core\ui\app\layout\stages\check.py" --dep-info "$uiTarget\$triple\release\libfly_ui.d"
            if ($LASTEXITCODE -ne 0) { throw "Slint layout check failed for $triple." }
        }
    }
    if (!$CoreOnly -and !$LocalXT -and !$MonolithicLayout) {
        foreach ($t in $targets) {
            $marker = Join-Path $root ('android-ui-variant-' + $t.abi + '.txt')
            $library = Join-Path $uiTarget "$($t.triple)\release\libfly_ui.so"
            $hash = (Get-FileHash -LiteralPath $library -Algorithm SHA256 -ErrorAction Stop).Hash
            [IO.File]::WriteAllText($marker, "staged:$hash")
        }
    }
}

# ---- APK
if ($CoreOnly) { Say 'core phase complete'; exit 0 }
$libs = @()
foreach ($t in $targets) {
    $triple = $t.triple; $abi = $t.abi
    $libs += @{ name = 'libfly_ui.so'; abi = $abi; path = Join-Path $uiTarget "$triple\release\libfly_ui.so" }
    $libs += @{ name = 'libfly_paycore_host.so'; abi = $abi; path = Join-Path $coreTarget "$triple\release\fly-paycore-host" }
    $libs += @{ name = 'libfly_chain.so'; abi = $abi; path = Join-Path $coreTarget "$triple\release\fly-chain" }
    $libs += @{ name = 'libfly_mailbox.so'; abi = $abi; path = Join-Path $coreTarget "$triple\release\fly-mailbox" }
    $libs += @{ name = 'libfly_onion.so'; abi = $abi; path = Join-Path $coreTarget "$triple\release\fly-onion" }
    $libs += @{ name = 'libfly_board.so'; abi = $abi; path = Join-Path $coreTarget "$triple\release\fly-board" }
    if ($withExchange) { $libs += @{ name = 'libfly_exchange.so'; abi = $abi; path = Join-Path $coreTarget "$triple\release\fly-exchange" } }
    # The program for Tor bridges is not built here: it is the lyrebird of the official Tor
    # Expert Bundle for this ABI, fetched and checked by get-tor-bridge-programs.ps1.
    $ptPlatform = if ($abi -eq 'arm64-v8a') { 'android-aarch64' } else { 'android-x86_64' }
    $fresh = Join-Path $out ('verified-' + $abi + '-' + [guid]::NewGuid().ToString('N'))
    $report = @(powershell -NoProfile -ExecutionPolicy Bypass -File "$core\get-tor-bridge-programs.ps1" -Platform $ptPlatform -AndroidLyrebirdDirectory $fresh 2>&1)
    $report | ForEach-Object { Say "$_" }
    if ($LASTEXITCODE -ne 0) { Say "the Tor Expert Bundle for $ptPlatform was not accepted"; exit 1 }
    $digest = @($report | Where-Object { $_ -cmatch '^LYREBIRD_SHA256=[0-9A-F]{64}$' })
    if ($digest.Count -ne 1) { throw "Missing verified Lyrebird digest for $abi." }
    $libs += @{ name = 'liblyrebird.so'; abi = $abi; path = (Join-Path $fresh 'tor/pluggable_transports/lyrebird'); digest = ($digest[0] -split '=', 2)[1] }
}
foreach ($l in $libs) {
    if (-not (Test-Path $l.path)) { Say "missing $($l.path)"; exit 1 }
    Say ("{0,-12} {1,-24} {2,12:N0} bytes" -f $l.abi, $l.name, (Get-Item $l.path).Length)
}
# The symbol tables are not needed to run a program: the package takes copies of our own
# programs without them, as build-linux.sh does. What Android loads a library by (.dynsym)
# stays. The pinned lyrebird is packed as it came.
$strip = Join-Path $llvm 'llvm-strip.exe'
$readelf = Join-Path $llvm 'llvm-readelf.exe'
foreach ($l in $libs) {
    if ($l.name -eq 'liblyrebird.so') { continue }
    $bare = Join-Path $out "stripped\$($l.abi)"
    New-Item -ItemType Directory -Force -Path $bare | Out-Null
    $bare = Join-Path $bare $l.name
    $c = Tool $strip @('--strip-unneeded', '-o', $bare, $l.path)
    if ($c -ne 0 -or !(Test-Path -LiteralPath $bare -PathType Leaf) -or !(Get-Item -LiteralPath $bare).Length) {
        Say "llvm-strip failed for $($l.abi) $($l.name)"; exit 1
    }
    if ($l.name -eq 'libfly_ui.so' -and !(@(& $readelf --dyn-syms $bare) -match '\sANativeActivity_onCreate$')) {
        Say "the stripped $($l.abi) $($l.name) lost the entry Android starts the window by"; exit 1
    }
    Say ("{0,-12} {1,-24} {2,12:N0} bytes without symbol tables" -f $l.abi, $l.name, (Get-Item -LiteralPath $bare).Length)
    $l.path = $bare
}
$res = Join-Path $out 'res'
New-Item -ItemType Directory -Force -Path "$res\drawable-nodpi" | Out-Null
Copy-Item -Path "$core\android\res\*" -Destination $res -Recurse
# The window's 1254 px picture scaled to 768 px: the largest the launcher and the splash screen
# draw it is 668 px (xxxhdpi). Remake dist-files\grinsight-icon-768.png when dist-files\grinsight-icon-source.png changes.
Copy-Item "$core\dist-files\grinsight-icon-768.png" "$res\drawable-nodpi\grinsight_mark.png"
# ---- Java: the window's activity and the core service (core-v0.2\android\java)
$obj = Join-Path $out 'obj'; $dex = Join-Path $out 'dex'
foreach ($d in $obj, $dex) { New-Item -ItemType Directory -Force -Path $d | Out-Null }
$java = Get-ChildItem "$core\android\java" -Recurse -Filter *.java | ForEach-Object FullName
$c = Tool 'javac' (@('-source', '11', '-target', '11', '-encoding', 'UTF-8', '-nowarn', '-classpath', $jar, '-d', $obj) + $java)
if ($c -ne 0) { Say "javac failed"; exit 1 }
# the plain-Java checks of the service's parts (core-v0.2\android\tests), on this computer
$tobj = Join-Path $out 'test-obj'
New-Item -ItemType Directory -Force -Path $tobj | Out-Null
$tests = Get-ChildItem "$core\android\tests" -Recurse -Filter *.java
$c = Tool 'javac' (@('-encoding', 'UTF-8', '-nowarn', '-classpath', "$obj;$jar", '-d', $tobj) + ($tests | ForEach-Object FullName))
if ($c -ne 0) { Say "javac of the tests failed"; exit 1 }
foreach ($t in $tests) {
    $c = Tool 'java' @('-ea', '-classpath', "$tobj;$obj", ('org.grinsight.fly.' + $t.BaseName))
    Say "java test $($t.BaseName) exit=$c"
    if ($c -ne 0) { exit 1 }
}
$classes = Get-ChildItem $obj -Recurse -Filter *.class | ForEach-Object FullName
$c = Tool (Join-Path $bt 'd8.bat') (@('--release', '--min-api', "$api", '--lib', $jar, '--output', $dex) + $classes)
if ($c -ne 0) { Say "d8 failed"; exit 1 }
$manifest = Join-Path $out 'AndroidManifest.xml'
. (Join-Path $PSScriptRoot 'package-version.ps1')
if ($LocalXT) {
    $version = 'XT'
    $versionCode = 1
} else {
    $packageVersion = Get-GrinSightPackageVersion
    $version = $packageVersion.display
    $versionCode = $packageVersion.android
}
Say "version: $version (code $versionCode)"
$manifestText = @'
<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="org.grinsight.fly"
    android:versionCode="@CODE@"
    android:versionName="@NAME@">
    <uses-permission android:name="android.permission.INTERNET" />
    <uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />
    <uses-permission android:name="android.permission.WAKE_LOCK" />
    <uses-permission android:name="android.permission.CHANGE_WIFI_MULTICAST_STATE" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_SPECIAL_USE" />
    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />
    <queries>
        <intent>
            <action android:name="android.intent.action.CREATE_DOCUMENT" />
            <category android:name="android.intent.category.OPENABLE" />
            <data android:mimeType="*/*" />
        </intent>
        <intent>
            <action android:name="android.intent.action.OPEN_DOCUMENT" />
            <category android:name="android.intent.category.OPENABLE" />
            <data android:mimeType="*/*" />
        </intent>
    </queries>
    <application
        android:label="GrinSight"
        android:icon="@mipmap/ic_launcher"
        android:roundIcon="@mipmap/ic_launcher_round"
        android:hasCode="true"
        android:extractNativeLibs="true"
        android:allowBackup="false"
        android:dataExtractionRules="@xml/data_extraction_rules">
        <service
            android:name=".CoreService"
            android:process=":core"
            android:exported="false"
            android:foregroundServiceType="specialUse">
            <property
                android:name="android.app.PROPERTY_SPECIAL_USE_FGS_SUBTYPE"
                android:value="A wallet keeps its process running to receive payments and messages while its window is closed." />
        </service>
        <activity
            android:name=".FlyActivity"
            android:theme="@style/GrinSightWindow"
            android:exported="true"
            android:launchMode="singleTop"
            android:configChanges="orientation|screenSize|smallestScreenSize|screenLayout|keyboardHidden|uiMode|density"
            android:windowSoftInputMode="adjustResize">
            <meta-data android:name="android.app.lib_name" android:value="fly_ui" />
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
            <!-- The canonical card URL is opaque: the scheme-specific part has no host. -->
            <intent-filter>
                <action android:name="android.intent.action.VIEW" />
                <category android:name="android.intent.category.DEFAULT" />
                <category android:name="android.intent.category.BROWSABLE" />
                <data android:scheme="grinsight" android:sspPrefix="contact?" />
            </intent-filter>
            <intent-filter>
                <action android:name="android.intent.action.VIEW" />
                <category android:name="android.intent.category.DEFAULT" />
                <category android:name="android.intent.category.BROWSABLE" />
                <data android:scheme="grinsight" android:host="contact" />
            </intent-filter>
        </activity>
    </application>
</manifest>
'@.Replace('@CODE@', "$versionCode").Replace('@NAME@', $version)
if ($LocalXT) {
    # The Java/JNI namespace stays fixed. Keep production contact links out
    # of Android's chooser for the prototype.
    $xtManifest = [xml]$manifestText
    $androidNs = 'http://schemas.android.com/apk/res/android'
    $xtManifest.DocumentElement.SetAttribute('package', $xtPackage)
    $app = $xtManifest.SelectSingleNode('/manifest/application')
    [void]$app.SetAttribute('label', $androidNs, 'GrinSight XT')
    foreach ($component in $app.SelectNodes('activity|service')) {
        $class = $component.GetAttribute('name', $androidNs)
        if ($class.StartsWith('.')) { [void]$component.SetAttribute('name', $androidNs, "org.grinsight.fly$class") }
    }
    foreach ($filter in @($app.SelectNodes('activity/intent-filter[data]'))) {
        [void]$filter.ParentNode.RemoveChild($filter)
    }
    $manifestText = $xtManifest.OuterXml
}
$manifestText | Out-File -FilePath $manifest -Encoding utf8
if ((Get-Content -LiteralPath $manifest -Raw) -match 'REQUEST_INSTALL_PACKAGES|INSTALL_PACKAGES|UpdateInstallResult') {
    Say "manifest must not request package installs"; exit 1
}
$flat = Join-Path $out 'res.zip'
$c = Tool (Join-Path $bt 'aapt2.exe') @('compile', '--dir', $res, '-o', $flat)
if ($c -ne 0) { Say "aapt2 compile failed"; exit 1 }
$base = Join-Path $out 'base.apk'
$c = Tool (Join-Path $bt 'aapt2.exe') @('link', '-o', $base, '--manifest', $manifest, '-I', $jar, '--min-sdk-version', "$api", '--target-sdk-version', '36', $flat)
if ($c -ne 0) { Say "aapt2 link failed"; exit 1 }
Add-Type -AssemblyName System.IO.Compression.FileSystem
$noticeZip = [System.IO.Compression.ZipFile]::Open($base, 'Update')
try {
    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($noticeZip, (Join-Path $dex 'classes.dex'), 'classes.dex')
    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($noticeZip, "$core\dist-files\LICENSE-GPL-3.0.txt", 'assets/licenses/LICENSE-GPL-3.0.txt')
    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($noticeZip, "$core\dist-files\SKIA-LICENSE.txt", 'assets/licenses/LICENSE-Skia.txt')
    foreach ($font in 'Onest','Inter','DejaVu','WalletCJK') {
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($noticeZip, "$core\ui\app\fonts\LICENSE-$font.txt", "assets/licenses/LICENSE-$font.txt")
    }
} finally { $noticeZip.Dispose() }
function Assert-ApkLyrebird([string]$unsigned, [string[]]$abis, [object[]]$libraries) {
    $archive = [IO.Compression.ZipFile]::OpenRead($unsigned)
    try {
        foreach ($abi in $abis) {
            $pin = @($libraries | Where-Object { $_.abi -eq $abi -and $_.name -eq 'liblyrebird.so' })
            $entry = @($archive.Entries | Where-Object { $_.FullName -ceq "lib/$abi/liblyrebird.so" })
            if ($entry.Count -ne 1 -or $pin.Count -ne 1) { throw "Missing or duplicate Lyrebird for $abi." }
            $reader = $entry[0].Open()
            try {
                if ((Get-FileHash -InputStream $reader -Algorithm SHA256).Hash -ne $pin[0].digest) {
                    throw "Packaged Lyrebird differs from the pinned archive for $abi."
                }
            } finally { $reader.Dispose() }
        }
    } finally { $archive.Dispose() }
}
function Test-ApkSignerField([string[]]$Lines, [string]$Field, [string]$Expected) {
    # Build Tools 37 labels the signing scheme instead of numbering the signer.
    $rows = @($Lines -cmatch ([regex]::Escape(" certificate ${Field}: ")))
    if ($rows.Count -ne 1) { return $false }
    return $rows[0] -cmatch ('^(?:Signer #1|V3\.0 Signer:)' + [regex]::Escape(" certificate ${Field}: $Expected") + '$')
}
function Sign-ReleaseApk([string]$unsigned, [string]$signedPath, [string[]]$abis) {
    if ($LocalXT) { throw 'XT cannot use release signing.' }
    $ks = Join-Path $root 'probe-debug.keystore'
    if (-not (Test-Path -LiteralPath $ks -PathType Leaf)) { throw 'Missing existing signing key; a replacement cannot update the prior APK.' }
    Assert-ApkLyrebird $unsigned $abis $libs
    $signer = Join-Path $bt 'apksigner.bat'
    $secure = $null
    $bstr = [IntPtr]::Zero
    try {
        if ($SigningPasswordFile) {
            # DPAPI CurrentUser, written by ConvertFrom-SecureString with no explicit key.
            try {
                $encrypted = (Get-Content -LiteralPath $SigningPasswordFile -Raw -ErrorAction Stop).Trim()
                $secure = ConvertTo-SecureString -String $encrypted -ErrorAction Stop
                $bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
                $env:GRINSIGHT_ANDROID_STORE_PASS = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
                $env:GRINSIGHT_ANDROID_KEY_PASS = $env:GRINSIGHT_ANDROID_STORE_PASS
            } catch { throw 'Could not unlock the APK signing password with the current Windows account.' }
        } else {
            $env:GRINSIGHT_ANDROID_STORE_PASS = $inheritedStorePass
            $env:GRINSIGHT_ANDROID_KEY_PASS = $inheritedKeyPass
        }
        foreach ($name in 'GRINSIGHT_ANDROID_STORE_PASS', 'GRINSIGHT_ANDROID_KEY_PASS') {
            if (!(Test-Path "Env:$name")) { throw "Missing protected signing environment variable $name." }
        }
        $result = Tool $signer @('sign', '--ks', $ks, '--ks-pass', 'env:GRINSIGHT_ANDROID_STORE_PASS',
            '--ks-key-alias', 'probe', '--key-pass', 'env:GRINSIGHT_ANDROID_KEY_PASS', '--out', $signedPath, $unsigned)
    } finally {
        $env:GRINSIGHT_ANDROID_STORE_PASS = $null
        $env:GRINSIGHT_ANDROID_KEY_PASS = $null
        if ($bstr -ne [IntPtr]::Zero) { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr) }
        if ($secure) { $secure.Dispose() }
    }
    if ($result -ne 0 -or !(Test-Path -LiteralPath $signedPath -PathType Leaf)) { throw 'APK signing failed.' }
    $certificate = & $signer verify --print-certs $signedPath
    if ($LASTEXITCODE -ne 0 -or !(Test-ApkSignerField $certificate 'SHA-256 digest' '891600203fa03bc1d3f5e2a8e2c3b6bd60d73bd1246b368984d003d54f54ba0a')) {
        throw 'Android signing certificate differs from the published 0.4.6 APK.'
    }
}
if ($LocalXT) {
    $xtKey = Join-Path ([IO.Path]::GetTempPath()) ('grinsight-xt-' + [Guid]::NewGuid().ToString('N') + '.p12')
    $env:GRINSIGHT_XT_TEMP_PASS = [Guid]::NewGuid().ToString('N')
    $c = Tool 'keytool.exe' @('-genkeypair','-keystore',$xtKey,'-storetype','PKCS12','-alias','xt',
        '-storepass:env','GRINSIGHT_XT_TEMP_PASS','-keypass:env','GRINSIGHT_XT_TEMP_PASS',
        '-keyalg','RSA','-keysize','2048','-validity','3650','-dname','CN=GrinSight XT Local','-noprompt')
    if ($c -ne 0) { throw 'XT test certificate generation failed.' }
}
# A host with the test board must not look like the release. XT already has a name of its own.
$mark = if ($LocalXT) { '' } else { Get-GrinSightPackageMark }
$releaseApks = @{}
foreach ($t in $targets) {
    $abi = $t.abi
    $label = $t.label
    $selected = @($libs | Where-Object { $_.abi -eq $abi })
    $unsigned = Join-Path $out "base-$label.apk"
    $aligned = Join-Path $out "aligned-$label.apk"
    $apk = Join-Path $out "GrinSight-$version$mark-android-$label.apk"
    [IO.File]::Copy($base, $unsigned, $false)
    $zip = [IO.Compression.ZipFile]::Open($unsigned, 'Update')
    try {
        foreach ($lib in $selected) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $lib.path, "lib/$abi/$($lib.name)")
        }
    } finally { $zip.Dispose() }
    $c = Tool (Join-Path $bt 'zipalign.exe') @('-P', '16', '-f', '4', $unsigned, $aligned)
    if ($c -ne 0) { throw "APK alignment failed for $abi." }
    & py -3 $pathCheck check $root $aligned
    if ($LASTEXITCODE -ne 0) { throw "Android package contains build paths for $abi." }
    if ($UnsignedCandidate) {
        $apk = Join-Path $out "GrinSight-$version$mark-android-$label-UNSIGNED.apk"
        Assert-ApkLyrebird $aligned @($abi) $libs
        [IO.File]::Copy($aligned, $apk, $false)
    } elseif ($LocalXT) {
        Assert-ApkLyrebird $aligned @($abi) $libs
        $badging = & (Join-Path $bt 'aapt2.exe') dump badging $aligned
        if ($LASTEXITCODE -ne 0 -or !($badging -cmatch "^package: name='org\.grinsight\.fly\.xt' versionCode='1' versionName='XT'") -or
            !($badging -cmatch "^application-label:'GrinSight XT'") -or
            !($badging -cmatch "^launchable-activity: name='org\.grinsight\.fly\.FlyActivity'")) {
            throw 'Unexpected XT package, label, version or launcher.'
        }
        $signer = Join-Path $bt 'apksigner.bat'
        $c = Tool $signer @('sign','--ks',$xtKey,'--ks-key-alias','xt','--ks-pass','env:GRINSIGHT_XT_TEMP_PASS',
            '--key-pass','env:GRINSIGHT_XT_TEMP_PASS','--out',$apk,$aligned)
        if ($c -ne 0) { throw 'XT test signing failed.' }
        $certificate = & $signer verify --print-certs $apk
        if ($LASTEXITCODE -ne 0 -or !(Test-ApkSignerField $certificate 'DN' 'CN=GrinSight XT Local')) {
            throw 'XT test signature verification failed.'
        }
    } else {
        Sign-ReleaseApk $aligned $apk @($abi)
    }
    $packed = [IO.Compression.ZipFile]::OpenRead($apk)
    try {
        $expected = @($selected | ForEach-Object { "lib/$abi/$($_.name)" })
        $actual = @($packed.Entries | Where-Object { $_.FullName.StartsWith('lib/') } | ForEach-Object FullName)
        if (Compare-Object -CaseSensitive $expected $actual) { throw "Unexpected native programs in the $abi APK." }
        foreach ($notice in 'GPL-3.0','Onest','Inter','DejaVu','WalletCJK','Skia') {
            $entry = $packed.GetEntry("assets/licenses/LICENSE-$notice.txt")
            if (!$entry -or !$entry.Length) { throw "Missing license for the $abi APK: $notice" }
        }
    } finally { $packed.Dispose() }
    $releaseApks[$abi] = $apk
}

if (!$PackageOnly) {
    & "$PSScriptRoot\test-android-apk.ps1" -Apk $releaseApks['arm64-v8a'] -ExpectedAbi 'arm64-v8a' -Sdk $sdk -Evidence $out
    if (!$?) { throw 'Android emulator check failed.' }
}
if (!$OutputDirectory) {
    $id = [Guid]::NewGuid().ToString('N').Substring(0, 8)
    $OutputDirectory = Join-Path (Split-Path -Parent $PSScriptRoot) "dist\android-$version-$stamp-$id"
}
$destination = [IO.Directory]::CreateDirectory($OutputDirectory).FullName
$releaseNames = @()
foreach ($t in $targets) {
    $apk = $releaseApks[$t.abi]
    $name = [IO.Path]::GetFileName($apk)
    $distApk = Join-Path $destination $name
    [IO.File]::Copy($apk, $distApk, $false)
    if ($buildRecord) {
        & py -3 $buildRecord record $version ('android-' + $t.label) $distApk
        if ($LASTEXITCODE -ne 0) { throw "Could not record the $($t.abi) APK build." }
    }
    Say ("dist: {0}  {1:N0} bytes  sha256 {2}" -f $distApk, (Get-Item -LiteralPath $distApk).Length, (Get-FileHash -LiteralPath $distApk -Algorithm SHA256).Hash.ToLower())
    $releaseNames += $name
}
if (!$UnsignedCandidate) {
    & "$core\tools-release\write-sums.ps1" -ReleaseDirectory $destination -AssetName $releaseNames
}
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousEncodedFlags
    if ($LocalXT) {
        Remove-Item -LiteralPath 'env:GRINSIGHT_XT_SOCKET','env:GRINSIGHT_XT_TEMP_PASS' -ErrorAction SilentlyContinue
        if ($xtKey -and (Test-Path -LiteralPath $xtKey -PathType Leaf)) {
            $keyFile = Get-Item -LiteralPath $xtKey -ErrorAction Stop
            if (!($keyFile.Attributes -band [IO.FileAttributes]::ReparsePoint)) { [IO.File]::Delete($xtKey) }
        }
    }
    $env:GRINSIGHT_ANDROID_STORE_PASS = $inheritedStorePass
    $env:GRINSIGHT_ANDROID_KEY_PASS = $inheritedKeyPass
    foreach ($name in $skiaVariables) {
        if ([string]::IsNullOrEmpty($inheritedSkia[$name])) { Remove-Item -LiteralPath "env:$name" -ErrorAction SilentlyContinue }
        else { Set-Item -LiteralPath "env:$name" -Value $inheritedSkia[$name] }
    }
}
