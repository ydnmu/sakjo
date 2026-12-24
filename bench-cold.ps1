param([string]$Executable=(Join-Path $PSScriptRoot '../Sakjo.exe'))
$ErrorActionPreference="Stop"
$exe=(Resolve-Path $Executable).Path
foreach($i in 1..3){
    $scratch=Join-Path $PWD ("empty-cache-"+[guid]::NewGuid().ToString("N"))
    [void](New-Item -ItemType Directory -Path $scratch)
    $p=Start-Process -FilePath $exe -WorkingDirectory $scratch -ArgumentList '--profile' -PassThru -WindowStyle Hidden -Environment @{LOCALAPPDATA=$scratch}
    try{
        Start-Sleep -Seconds 8
        $p.Refresh()
        if($p.HasExited -or $p.MainWindowTitle -ne "Sakjo"){throw 'Missing test window'}
        "Empty Sakjo cache run $i"
        Get-Content (Join-Path $scratch "first-paint.txt")
    }finally{if(!$p.HasExited){[void]$p.CloseMainWindow();[void]$p.WaitForExit(4000)}}
}
