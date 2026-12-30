# Shared Windows toolchain setup. Only change environment variables for this invocation.
function Invoke-KingBoxTools {
    param([Parameter(Mandatory)][scriptblock]$Action, [switch]$Android, [switch]$Offline)
    $base = Split-Path -Parent $PSScriptRoot
    $cache = Join-Path $base '.android-local'
    $vars = @('Path','TEMP','TMP','RUSTUP_HOME','CARGO_HOME','CARGO_TARGET_DIR','CARGO_NET_OFFLINE',
        'CARGO_BUILD_JOBS','ANDROID_NDK_HOME','ANDROID_NDK_ROOT','ANDROID_HOME','ANDROID_SDK_ROOT',
        'JAVA_HOME','JAVA_TOOL_OPTIONS','GRADLE_USER_HOME','ANDROID_USER_HOME','KINGBOX_DEBUG_KEY',
        'ZIG_GLOBAL_CACHE_DIR','ZIG_LOCAL_CACHE_DIR','CC_x86_64_pc_windows_gnu','CFLAGS_x86_64_pc_windows_gnu',
        'CRATE_CC_NO_DEFAULTS','AR_x86_64_pc_windows_gnu','CARGO_ENCODED_RUSTFLAGS')
    $old = @{}
    foreach ($key in $vars) { $old[$key] = [Environment]::GetEnvironmentVariable($key) }
    Push-Location -LiteralPath $base
    try {
        $env:TEMP = Join-Path $cache 'tmp'
        $env:TMP = $env:TEMP
        [IO.Directory]::CreateDirectory($env:TEMP) | Out-Null
        if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $cache 'rust-target' }
        if (!$env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '5' }
        if ($Offline) { $env:CARGO_NET_OFFLINE = 'true' }
        if ($env:CARGO_HOME) { $env:Path = "$env:CARGO_HOME\bin;$env:Path" }
        $sysroot = rustc --print sysroot
        if ($LASTEXITCODE) { throw 'Cannot query the Rust toolchain' }
        $gnuBin = Join-Path $sysroot 'lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained'
        if (Test-Path -LiteralPath $gnuBin) { $env:Path += ";$gnuBin" }
        if (!$env:ANDROID_NDK_HOME -and $env:ANDROID_NDK_ROOT) {
            $env:ANDROID_NDK_HOME = $env:ANDROID_NDK_ROOT
        }
        if ($Android) {
            $env:ANDROID_NDK_ROOT = $env:ANDROID_NDK_HOME
            if ($env:KINGBOX_JAVA_HOME) { $env:JAVA_HOME = $env:KINGBOX_JAVA_HOME }
            $localSdk = Join-Path $cache 'sdk'
            if (Test-Path "$localSdk\platforms\android-34\android.jar") { $env:ANDROID_HOME = $localSdk }
            elseif (!$env:ANDROID_HOME) { $env:ANDROID_HOME = $env:ANDROID_SDK_ROOT }
            $env:ANDROID_SDK_ROOT = $env:ANDROID_HOME
            foreach ($file in @("$env:JAVA_HOME\bin\java.exe","$env:ANDROID_HOME\platforms\android-34\android.jar","$env:ANDROID_NDK_HOME\source.properties")) {
                if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Missing toolchain component: $file" }
            }
            $env:GRADLE_USER_HOME = Join-Path $cache 'gradle-home'
            $env:ANDROID_USER_HOME = Join-Path $cache 'home\.android'
            [IO.Directory]::CreateDirectory($env:ANDROID_USER_HOME) | Out-Null
            $env:JAVA_TOOL_OPTIONS = ($env:JAVA_TOOL_OPTIONS + ' "-Duser.home=' + $cache + '\home" "-Djava.io.tmpdir=' + $env:TEMP + '"').Trim()
            $env:Path = "$env:JAVA_HOME\bin;$cache\gradle-8.5\bin;$env:Path"
            $existing = Join-Path $env:USERPROFILE '.android\debug.keystore'
            if (!$env:KINGBOX_DEBUG_KEY -and (Test-Path -LiteralPath $existing -PathType Leaf)) { $env:KINGBOX_DEBUG_KEY = $existing }
        }
        & $Action
    } finally {
        Pop-Location
        foreach ($key in $vars) { [Environment]::SetEnvironmentVariable($key, $old[$key], 'Process') }
    }
}
