<# Prepares one disposable machine-wide product for the paths that need administrator rights.
   FOR A THROWAWAY VIRTUAL MACHINE ONLY. Run elevated.
   1. ./guest-validation.ps1 -Step Setup -DisposableVM
   2. Start Sakjo normally, select "Guestfix Sample", Force Uninstall, select the confirmed
      items, accept the Windows prompt.
   3. ./guest-validation.ps1 -Step Check -DisposableVM          (locked.dll may still be there)
   4. Restart, repeat Check. Everything must be gone and the neighbour intact.
   5. In Sakjo open History, restore, then ./guest-validation.ps1 -Step CheckRestored -DisposableVM
   6. ./guest-validation.ps1 -Step Cleanup -DisposableVM

   Real installers, machine-wide. Build them on the host with packages/build.ps1 and copy the folder.
   7. ./guest-validation.ps1 -Step Install -Packages FOLDER -DisposableVM
      Also installs an InstallShield setup given with -InstallShield PATH, through its own window.
   8. In Sakjo uninstall each "Sakjofix" product and clean the leftovers it offers.
   9. ./guest-validation.ps1 -Step CheckInstall -DisposableVM #>
param([Parameter(Mandatory)][ValidateSet('Setup','Check','CheckRestored','Cleanup','Install','CheckInstall')][string]$Step,
      [string]$Packages,[string]$InstallShield,[switch]$DisposableVM)
$ErrorActionPreference='Stop'
# A physical PC with Hyper-V also reports a hypervisor, so the machine itself must be a virtual model.
$pc=Get-CimInstance Win32_ComputerSystem
$virtual="$($pc.Manufacturer) $($pc.Model)" -match 'VMware|VirtualBox|Virtual Machine|QEMU|KVM|Xen|Parallels'
if(!$DisposableVM -or !$virtual){throw 'Only for a disposable virtual machine'}
$admin=([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole('Administrators')
if(!$admin){throw 'Run elevated'}
$root="$env:ProgramFiles\Guestfix\Guestfix Sample"
$near="$env:ProgramFiles\Guestfix\Guestfix Other"
$key='HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\GuestfixSample'
$parts=[ordered]@{
    'program folder'={Test-Path "$root\sample.exe"}
    'locked file'={Test-Path "$root\locked.dll"}
    'registration'={Test-Path $key}
    'service'={[bool](Get-Service GuestfixService -ErrorAction SilentlyContinue)}
    'task'={[bool](Get-ScheduledTask GuestfixTask -ErrorAction SilentlyContinue)}
    'startup value'={[bool](Get-ItemProperty HKLM:\Software\Microsoft\Windows\CurrentVersion\Run -Name GuestfixSample -ErrorAction SilentlyContinue)}
}
$mine="$env:PUBLIC\Documents\Sakjofix personal.txt"
$real=[ordered]@{
    'NSIS'={(Test-Path "$env:ProgramFiles\Sakjofix NSIS\sample.exe") -or (Test-Path HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\SakjoFixture-nsis)}
    'MSI'={(Test-Path "$env:ProgramFiles\Sakjofix MSI\sample.exe") -or (Test-Path 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{5A1EF1C5-0001-4C1E-8B7D-51A7E0F1C502}')}
    'Inno Setup'={(Test-Path "${env:ProgramFiles(x86)}\Sakjofix Inno\sample.exe") -or (Test-Path HKLM:\Software\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall\SakjoFixture-inno_is1) -or (Test-Path "$env:ProgramFiles\Sakjofix Inno\sample.exe") -or (Test-Path HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\SakjoFixture-inno_is1)}
    'MSIX'={[bool](Get-AppxPackage SakjoFixture.Sample)}
}
switch($Step){
    'Install'{
        if(!(Test-Path "$Packages\sample-machine.msi")){throw 'Give the folder made by packages/build.ps1 with -Packages'}
        Set-Content $mine 'personal'
        Start-Process "$Packages\sample-nsis-machine.exe" /S -Wait
        Start-Process msiexec "/i `"$Packages\sample-machine.msi`" /qn /norestart" -Wait
        if(Test-Path "$Packages\sample-inno-machine.exe"){Start-Process "$Packages\sample-inno-machine.exe" '/VERYSILENT /NORESTART' -Wait}else{'No Inno Setup package was built'}
        # The package is signed here with a certificate that only this virtual machine trusts.
        $sign=Get-ChildItem "$Packages\signtool.exe","${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue | Select-Object -Last 1
        if($sign -and (Test-Path "$Packages\sample.msix")){
            $c=New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Sakjo Fixtures' -CertStoreLocation Cert:\LocalMachine\My
            Export-Certificate -Cert $c -FilePath "$env:TEMP\sakjofix.cer" | Out-Null
            Import-Certificate -FilePath "$env:TEMP\sakjofix.cer" -CertStoreLocation Cert:\LocalMachine\TrustedPeople | Out-Null
            & $sign.FullName sign /fd SHA256 /sm /sha1 $c.Thumbprint "$Packages\sample.msix"
            Add-AppxPackage "$Packages\sample.msix"
        }else{'No MSIX package, or signtool.exe is missing'}
        if($InstallShield){Start-Process $InstallShield -Wait}
        foreach($p in $real.GetEnumerator()){"{0,-12} {1}" -f $p.Key,$(if(& $p.Value){'installed'}else{'not installed'})}
    }
    'CheckInstall'{
        foreach($p in $real.GetEnumerator()){"{0,-12} {1}" -f $p.Key,$(if(& $p.Value){'FAIL'}else{'PASS'})}
        "{0,-12} {1}" -f 'personal',$(if(Test-Path $mine){'PASS'}else{'FAIL'})
    }
    'Setup'{
        New-Item -ItemType Directory -Force $root,$near | Out-Null
        Copy-Item "$env:SystemRoot\System32\where.exe" "$root\sample.exe"
        Copy-Item "$env:SystemRoot\System32\where.exe" "$near\other.exe"
        Set-Content "$root\locked.dll" 'locked'
        New-Item $key -Force | Out-Null
        @{DisplayName='Guestfix Sample';Publisher='Guestfix';InstallLocation=$root;DisplayIcon="$root\sample.exe";UninstallString="`"$root\missing.exe`""}.GetEnumerator()|ForEach-Object{Set-ItemProperty $key $_.Key $_.Value}
        New-Service GuestfixService -BinaryPathName "`"$root\sample.exe`" /service" -StartupType Manual | Out-Null
        Register-ScheduledTask GuestfixTask -Action (New-ScheduledTaskAction "$root\sample.exe") -User SYSTEM | Out-Null
        Set-ItemProperty HKLM:\Software\Microsoft\Windows\CurrentVersion\Run GuestfixSample "`"$root\sample.exe`""
        Start-Process powershell -WindowStyle Hidden "-NoProfile -Command `"`$f=[IO.File]::Open('$root\locked.dll','Open','Read','Read');Start-Sleep 7200`""
        'Ready. locked.dll is held open for two hours or until the restart.'
    }
    {$_ -in 'Check','CheckRestored'}{
        $want=$Step -eq 'CheckRestored'
        foreach($p in $parts.GetEnumerator()){$have=& $p.Value;"{0,-16} {1,-8} {2}" -f $p.Key,$(if($have){'present'}else{'gone'}),$(if($have -eq $want){'PASS'}else{'FAIL'})}
        "{0,-16} {1}" -f 'neighbour',$(if(Test-Path "$near\other.exe"){'PASS'}else{'FAIL'})
    }
    'Cleanup'{
        if(Get-Service GuestfixService -ErrorAction SilentlyContinue){sc.exe delete GuestfixService}
        Unregister-ScheduledTask GuestfixTask -Confirm:$false -ErrorAction SilentlyContinue
        Remove-ItemProperty HKLM:\Software\Microsoft\Windows\CurrentVersion\Run GuestfixSample -ErrorAction SilentlyContinue
        Remove-Item $key -Recurse -ErrorAction SilentlyContinue
        Remove-Item "$env:ProgramFiles\Guestfix" -Recurse -Force
    }
}
