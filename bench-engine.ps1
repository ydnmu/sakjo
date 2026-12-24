param([string]$Executable=(Join-Path $PSScriptRoot '../Sakjo.exe'),[int]$Runs=3)
$ErrorActionPreference='Stop'
$exe=(Resolve-Path -LiteralPath $Executable).Path
if($Runs -lt 1 -or $Runs -gt 20){throw 'Expected 1 to 20 runs'}
$file=Get-Item -LiteralPath $exe
"Binary bytes $($file.Length) SHA256 $((Get-FileHash -LiteralPath $exe).Hash)"
$scratch=Join-Path $PWD ("engine-"+[guid]::NewGuid().ToString("N"))
[void](New-Item -ItemType Directory -Path $scratch)
foreach($i in 1..$Runs){
    $timer=[Diagnostics.Stopwatch]::StartNew()
    $p=Start-Process -FilePath $exe -ArgumentList '--profile' -PassThru -WindowStyle Hidden -WorkingDirectory $scratch
    try{
        while(!$p.HasExited -and $timer.Elapsed.TotalSeconds -lt 30){
            $p.Refresh()
            if($p.MainWindowHandle -and $p.MainWindowTitle -eq 'Sakjo'){break}
            Start-Sleep -Milliseconds 20
        }
        if(!$p.MainWindowHandle -or $p.HasExited){throw 'No Sakjo window'}
        $window=$timer.ElapsedMilliseconds
        Start-Sleep -Seconds 8
        $p.Refresh()
        $ws=$p.WorkingSet64
        $cpu=$p.CPU
        Start-Sleep -Seconds 2
        $p.Refresh()
        $paint=Get-Content -LiteralPath (Join-Path $scratch 'first-paint.txt') -Tail 1
        "RUN $i window_ms=$window WS=$ws CPU_s=$cpu idle_2s_cpu=$($p.CPU-$cpu) $paint"
    }finally{
        if(!$p.HasExited){[void]$p.CloseMainWindow();[void]$p.WaitForExit(5000)}
    }
}
& $exe --bench | Out-String
if($LASTEXITCODE){throw 'Discovery failed'}
Push-Location $PSScriptRoot
try{
    cargo test --offline --release --locked --lib benchmark_fixture::known_truth -- --nocapture
    if($LASTEXITCODE){throw 'Fixture failed'}
}finally{Pop-Location}
