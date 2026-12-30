# Verify debug artifacts without installing anything. The native files must come from this tree.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
. "$PSScriptRoot\toolchain.ps1"

function Test-KingBoxPackage {
    param([string]$Abi, [string]$Media, [string]$SdkTools)
    $apk = (Resolve-Path -LiteralPath "app\build\outputs\apk\debug\app-$Abi-debug.apk").Path
    $sign = & "$SdkTools\apksigner.bat" verify --verbose --print-certs $apk
    if ($LASTEXITCODE) { throw "Invalid APK signature: $apk" }
    $cert = $sign | Where-Object { $_ -match '^Signer #1 certificate SHA-256 digest: ' }
    if (!$cert) { throw "Cannot identify the signer: $apk" }
    $info = & "$SdkTools\aapt.exe" dump badging $apk
    if ($LASTEXITCODE) { throw "Cannot parse application manifest: $apk" }
    foreach ($line in @("package: name='com.kingbox.app' versionCode='24' versionName='2.4.17'",
        "sdkVersion:'24'","targetSdkVersion:'34'","launchable-activity: name='com.kingbox.app.MainActivity'")) {
        if (!($info | Where-Object { $_.StartsWith($line) })) { throw "Missing $line in $apk" }
    }
    $arch = @($info -match '^native-code:')
    if ($arch.Count -ne 1 -or $arch[0] -ne "native-code: '$Abi'") { throw "Unexpected native ABI: $apk" }
    & "$SdkTools\zipalign.exe" -c 4 $apk
    if ($LASTEXITCODE) { throw "Invalid package alignment: $apk" }
    $manifest = & "$SdkTools\aapt.exe" dump permissions $apk
    if ($LASTEXITCODE) { throw "Cannot read permissions: $apk" }
    $allowed = @('android.permission.INTERNET','android.permission.POST_NOTIFICATIONS',
        'android.permission.FOREGROUND_SERVICE','android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK',
        'android.permission.FOREGROUND_SERVICE_DATA_SYNC','com.kingbox.app.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION')
    $requested = foreach ($line in $manifest) {
        if ($line -match "^uses-permission[^:]*: name='([^']+)'") { $Matches[1] }
    }
    if (!$requested -or (Compare-Object $allowed $requested)) { throw "Unexpected permissions: $requested" }
    $zip = [IO.Compression.ZipFile]::OpenRead($apk)
    $expected = @{}
    $expected["lib/$Abi/libkingbox.so"] = ".android-local\rustJni\$Abi\libkingbox.so"
    $expected["lib/$Abi/$Media"] = "app\src\main\jniLibs\$Abi\$Media"
    $banned = 'pan_download|pan_list|pan_login|pan\.baidu\.com|pan\.quark\.cn|drive\.uc\.cn|aliyundrive\.com|chaquo[/\.]python|transcribe_audio|asr_client|RECORD_AUDIO|网盘|录音转写'
    try {
        $names = $zip.Entries.FullName
        $invalid = $names -match '(^|/)(python|chaquopy|history\.json|download_tasks\.json|config\.json|.*\.(pyc?|jks|keystore|apk))(/|$)'
        if ($invalid) { throw "Unwanted package content: $invalid" }
        $libs = $names -match '\.so$'
        if (!$libs -or (Compare-Object @($expected.Keys) $libs)) { throw "Unexpected native libraries: $libs" }
        $machine = if ($Abi -eq 'arm64-v8a') { 183 } else { 62 }
        foreach ($name in $expected.Keys) {
            $binary = [IO.BinaryReader]::new($zip.GetEntry($name).Open())
            try {
                $head = $binary.ReadBytes(20)
                if ($head.Length -ne 20 -or [BitConverter]::ToUInt32($head,0) -ne 0x464C457F -or
                    $head[4] -ne 2 -or $head[5] -ne 1 -or [BitConverter]::ToUInt16($head,18) -ne $machine) {
                    throw "Invalid 64-bit ELF architecture: $name"
                }
            } finally { $binary.Dispose() }
            $stream = $zip.GetEntry($name).Open()
            try { $hash = (Get-FileHash -Algorithm SHA256 -InputStream $stream).Hash }
            finally { $stream.Dispose() }
            if ($hash -ne (Get-FileHash -Algorithm SHA256 -LiteralPath $expected[$name]).Hash) {
                throw "Stale or modified native engine: $name"
            }
        }
        $webRoot = (Resolve-Path -LiteralPath 'app/src/main/assets/web').Path
        $localAssets = @(Get-ChildItem -LiteralPath $webRoot -File -Recurse | ForEach-Object {
            'assets/web/' + $_.FullName.Substring($webRoot.Length + 1).Replace('\','/')
        })
        $packedAssets = @($names -match '^assets/web/.+[^/]$')
        if ((Compare-Object -CaseSensitive $localAssets $packedAssets)) { throw 'Web asset inventory differs from the source tree' }
        $required = @('app.js','index.html','style.css','splash.css','layers.css','library.css','fonts/KingBoxSans-VF.woff2')
        foreach ($theme in 'shore','press','silk') {
            $required += "thumbs/$theme.webp"
            $required += "thumbs/$theme-night.webp"
            foreach ($tab in 'video','music','tasks','history') {
                $required += "art/$theme-$tab.svg"
                $required += "art/$theme-night-$tab.svg"
            }
        }
        foreach ($asset in $required) {
            if ("assets/web/$asset" -cnotin $localAssets) { throw "UI source missing $asset" }
        }
        if ($packedAssets -match '^assets/web/art/.*\.(png|jpe?g|webp)$') { throw 'Unexpected bitmap scene' }
        $launch = @('assets/launch/c-silk.webp','assets/launch/b-nocturne.webp','assets/launch/KingBox.ttf')
        if (Compare-Object -CaseSensitive $launch @($names -match '^assets/launch/.+[^/]$')) {
            throw 'Unexpected launch asset inventory'
        }
        foreach ($name in @('AndroidManifest.xml','classes.dex') + $localAssets + $launch) {
            if ($name -notin $names) { throw "Missing $name" }
            if ($name.StartsWith('assets/')) {
                $stream = $zip.GetEntry($name).Open()
                try { $hash = (Get-FileHash -Algorithm SHA256 -InputStream $stream).Hash }
                finally { $stream.Dispose() }
                $local = Join-Path 'app/src/main' $name
                if ($hash -ne (Get-FileHash -Algorithm SHA256 -LiteralPath $local).Hash) {
                    throw "Stale UI asset in package $name"
                }
            }
        }
        foreach ($entry in $zip.Entries) {
            if ($entry.FullName -notmatch '(^classes[0-9]*\.dex$|^AndroidManifest\.xml$|/libkingbox\.so$|^assets/web/.*\.(css|html|js|svg)$)') { continue }
            $data = [IO.MemoryStream]::new()
            $stream = $entry.Open()
            try { $stream.CopyTo($data); $bytes = $data.ToArray() }
            finally { $data.Dispose(); $stream.Dispose() }
            if ([Text.Encoding]::UTF8.GetString($bytes) -match $banned -or
                ($entry.FullName -eq 'AndroidManifest.xml' -and [Text.Encoding]::Unicode.GetString($bytes) -match $banned)) {
                throw "Unexpected feature in $($entry.FullName): $($Matches[0])"
            }
        }
    } finally { $zip.Dispose() }
    [pscustomobject]@{ABI=$Abi; Bytes=(Get-Item -LiteralPath $apk).Length; SHA256=(Get-FileHash -LiteralPath $apk).Hash; Signer=$cert}
}

Invoke-KingBoxTools -Android -Offline -Action {
    $sdkTools = Join-Path $env:ANDROID_HOME 'build-tools\33.0.1'
    $arm = Test-KingBoxPackage 'arm64-v8a' 'libffmpeg.so' $sdkTools
    $x86 = Test-KingBoxPackage 'x86_64' 'libffmpeg_x86_64.so' $sdkTools
    if ($arm.Signer -ne $x86.Signer) { throw 'APKs signed with different keys' }
    $arm,$x86 | Select-Object ABI, Bytes, SHA256 | Format-List
    Write-Output 'PASS: package, signatures, SDK, permissions, web assets, native libraries and retired feature checks.'
}
