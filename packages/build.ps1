<# Builds the test packages from local tools. Installs nothing and downloads nothing.
   Packages whose tool is missing are reported and skipped. #>
param([Parameter(Mandatory)][string]$Out,
      [string]$Nsis="$env:LOCALAPPDATA\tauri\NSIS\makensis.exe",
      [string]$Wix="$env:LOCALAPPDATA\tauri\WixTools314",
      [string]$Inno="${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe")
$ErrorActionPreference='Stop'
$Out=(New-Item -ItemType Directory -Force $Out).FullName
$kit=Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue | Select-Object -Last 1
function Invoke-Tool([string]$Name,[string]$Exe,[string[]]$Options){
    $text=& $Exe @Options 2>&1
    if($LASTEXITCODE){$text | Select-Object -Last 15 | Out-Host;throw "$Name failed with $LASTEXITCODE"}
}
foreach($d in 'payload','nsis','msi','inno','msix'){New-Item -ItemType Directory -Force "$Out\$d" | Out-Null}
foreach($f in 'engine.dll','effect.dll','cacert.pem'){[IO.File]::WriteAllText("$Out\payload\$f","Sakjo test data: $f")}
[IO.File]::WriteAllText("$Out\payload\cacert.pem","-----BEGIN CERTIFICATE-----`nU2Fram8gdGVzdCBkYXRh`n-----END CERTIFICATE-----`n")
# Build machines have their own, older file times. NSIS copies them.
(Get-Item "$Out\payload\engine.dll").LastWriteTime='2021-03-04'
(Get-Item "$Out\payload\cacert.pem").LastWriteTime='2020-01-02'
if(!(Test-Path $Nsis)){throw 'NSIS is needed for the test program'}
foreach($k in @{nsis='NSIS';msi='MSI';inno='Inno';msix='MSIX'}.GetEnumerator()){
    Invoke-Tool program $Nsis @('/V2',"/DOUT=$Out\$($k.Key)","/DPRODUCT=Sakjofix $($k.Value)","$PSScriptRoot\program.nsi")
}
Invoke-Tool nsis $Nsis @('/V2',"/DOUT=$Out","$PSScriptRoot\sample.nsi")
Invoke-Tool nsis $Nsis @('/V2','/DMACHINE',"/DOUT=$Out","$PSScriptRoot\sample.nsi")
if(Test-Path "$Wix\candle.exe"){
    foreach($m in @(@('sample',@()),@('sample-machine',@('-dMachine=1')))){
        Invoke-Tool candle "$Wix\candle.exe" (@('-nologo','-arch','x64',"-dOut=$Out")+$m[1]+@('-out',"$Out\$($m[0]).wixobj","$PSScriptRoot\sample.wxs"))
        Invoke-Tool light "$Wix\light.exe" @('-nologo','-sval','-spdb','-out',"$Out\$($m[0]).msi","$Out\$($m[0]).wixobj")
    }
}else{'WiX is missing: no MSI'}
if($kit){
    Copy-Item "$PSScriptRoot\AppxManifest.xml" "$Out\msix\AppxManifest.xml" -Force
    [IO.File]::WriteAllBytes("$Out\msix\logo.png",[Convert]::FromBase64String('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='))
    Invoke-Tool makeappx $kit.FullName @('pack','/o','/d',"$Out\msix",'/p',"$Out\sample.msix")
    Copy-Item (Join-Path $kit.DirectoryName signtool.exe) $Out -ErrorAction SilentlyContinue
}else{'Windows SDK is missing: no MSIX'}
if(Test-Path $Inno){foreach($m in @(,@()),@(,@('/DMachine'))){Invoke-Tool inno $Inno (@('/Q',"/DOut=$Out")+@($m | Where-Object {$_})+@("$PSScriptRoot\sample.iss"))}}else{'Inno Setup is missing: no Inno package'}
'InstallShield is a commercial tool: no package'
Get-ChildItem $Out -File | Where-Object Extension -in '.exe','.msi','.msix' | ForEach-Object{"{0,-28}{1,9}" -f $_.Name,$_.Length}
