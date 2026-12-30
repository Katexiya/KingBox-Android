# Host tests. Pass -Media to include synthetic audio/video integration tests.
[CmdletBinding(DefaultParameterSetName='Test')]
param(
    [Parameter(ParameterSetName='Filter')][string]$Filter,
    [Parameter(ParameterSetName='Test')][switch]$Media,
    [Parameter(ParameterSetName='Catalog')][switch]$Catalog,
    [Parameter(ParameterSetName='PlaybackInfo')][switch]$PlaybackInfo,
    [Parameter(ParameterSetName='Check')][switch]$Check,
    [switch]$Offline
)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\toolchain.ps1"
Invoke-KingBoxTools -Offline:$Offline -Action {
    $hostInfo = rustc -vV
    if ($LASTEXITCODE) {throw 'Cannot query rustc'}
    if (($hostInfo -match '^host: x86_64-pc-windows-gnu') -and !(Get-Command gcc -ErrorAction SilentlyContinue)) {
        # Standalone rust-mingw includes a linker but no C compiler or assembler.
        $zig = if (Get-Command zig -ErrorAction SilentlyContinue) {(Get-Command zig).Source} else {''}
        $asm = if (Get-Command as.exe -ErrorAction SilentlyContinue) {(Get-Command as.exe).Source} else {''}
        $libtool = if ($env:ANDROID_NDK_HOME) { Join-Path $env:ANDROID_NDK_HOME 'toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-ar.exe' } else { '' }
        $bin = $gnuBin
        $gnu = Join-Path $cache 'gnu'
        [IO.Directory]::CreateDirectory($gnu) | Out-Null
        foreach($file in @($asm, (Join-Path $bin 'dlltool.exe'),$libtool,$zig)){
            if (!$file -or !(Test-Path -LiteralPath $file -PathType Leaf)){throw "Missing native C toolchain component ($file). Install a native C toolchain or use Rust MSVC."}
        }
        Copy-Item -LiteralPath $asm,(Join-Path $bin 'dlltool.exe') -Destination $gnu
        $env:Path = "$bin;$env:Path"
        $env:ZIG_GLOBAL_CACHE_DIR = Join-Path $cache 'zig'
        $env:ZIG_LOCAL_CACHE_DIR = Join-Path $cache 'zig-local'
        $env:CC_x86_64_pc_windows_gnu = "$zig cc -target x86_64-windows-gnu"
        $env:CFLAGS_x86_64_pc_windows_gnu = '-msse2 -O1'
        $env:CRATE_CC_NO_DEFAULTS = '1'
        $env:AR_x86_64_pc_windows_gnu = $libtool
        $env:CARGO_ENCODED_RUSTFLAGS = '-C' + [char]31 + "dlltool=$gnu\dlltool.exe"
    }
    Set-Location -LiteralPath (Join-Path $base 'rust')
    if ($Check) { cargo clippy --locked --all-targets -- -D warnings }
    elseif ($Catalog) { cargo test --locked --lib live_music_catalog_sanity -- --ignored --nocapture }
    elseif ($PlaybackInfo) { cargo test --locked --lib live_playback_info -- --ignored --nocapture }
    elseif ($Media) { cargo test --locked --lib --test media_e2e }
    elseif ($Filter) { cargo test --locked --lib $Filter }
    else { cargo test --locked --lib }
    if ($LASTEXITCODE) {throw "Cargo exited $LASTEXITCODE"}
}
