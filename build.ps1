# Build both debug packages. -DeviceTests builds a separate test APK without touching a device.
[CmdletBinding()]
param([switch]$Offline, [switch]$DeviceTests)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\tools\toolchain.ps1"
Invoke-KingBoxTools -Android -Offline:$Offline -Action {
    $options = @('--console=plain','--daemon','--max-workers=4')
    if ($Offline) { $options += '--offline' }
    $options += ':app:assembleDebug'
    if ($DeviceTests) { $options += ':app:assembleDebugAndroidTest' }
    & gradle.bat @options
    if ($LASTEXITCODE) { throw "Gradle exited $LASTEXITCODE" }
    Get-ChildItem -LiteralPath 'app\build\outputs\apk\debug' -Filter '*.apk' | Select-Object Name, Length
}
