$ErrorActionPreference="Stop"
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class SakjoPaintTest {
[DllImport("user32.dll")]public static extern bool IsIconic(IntPtr h);
[DllImport("user32.dll")]public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll")]public static extern bool RedrawWindow(IntPtr h,IntPtr rect,IntPtr region,uint flags);
[DllImport("user32.dll")]public static extern bool SetForegroundWindow(IntPtr h);
[DllImport("user32.dll")]public static extern bool ClientToScreen(IntPtr hwnd,ref System.Drawing.Point p);
[DllImport("dwmapi.dll")]public static extern int DwmGetWindowAttribute(IntPtr hwnd,int attr,out System.Drawing.Rectangle rect,int len);
[DllImport("user32.dll")]public static extern uint GetDpiForWindow(IntPtr hwnd);
[DllImport("user32.dll")]public static extern bool SetWindowPos(IntPtr hwnd,IntPtr after,int x,int y,int w,int h,uint flags);
[DllImport("user32.dll",CharSet=CharSet.Unicode,EntryPoint="SendMessageW")]public static extern IntPtr Text(IntPtr h,uint m,IntPtr w,string txt);
[DllImport("user32.dll")]public static extern IntPtr FindWindowExW(IntPtr h, IntPtr next, [MarshalAs(UnmanagedType.LPWStr)]string cls, IntPtr title);
[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern bool SetWindowTextW(IntPtr h,string text);
[DllImport("user32.dll")]public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr n);
[DllImport("user32.dll")]public static extern IntPtr FindWindowW([MarshalAs(UnmanagedType.LPWStr)]string c,IntPtr n);
[DllImport("user32.dll")]public static extern bool ShowWindow(IntPtr hwnd,int m);
[DllImport("user32.dll")]public static extern bool PrintWindow(IntPtr hwnd,IntPtr dc,uint flags);
[DllImport("user32.dll")]public static extern bool GetClientRect(IntPtr hwnd,out System.Drawing.Rectangle rect);
[DllImport("user32.dll")]public static extern IntPtr SendMessageW(IntPtr hwnd,uint m,IntPtr w,IntPtr l);
}
"@
$prev=[SakjoPaintTest]::SetThreadDpiAwarenessContext(-4)
foreach($mode in @("glass","opaque","opaque","glass","glass","opaque")){
$opts=if($mode -eq 'opaque'){'--profile --opaque'}else{'--profile --glass'}
$p=Start-Process -FilePath "$PSScriptRoot/../Sakjo.exe" -ArgumentList $opts -PassThru -WindowStyle Hidden
try{
Start-Sleep -Seconds 5
$p.Refresh()
$h=$p.MainWindowHandle
if(!$h -or $p.MainWindowTitle -ne "Sakjo"){throw "no window"}
$cpu=$p.CPU
$mem=$p.WorkingSet64
Start-Sleep -Seconds 2
$p.Refresh()
$idle=$p.CPU-$cpu
if([SakjoPaintTest]::IsIconic($h) -or ![SakjoPaintTest]::IsWindowVisible($h)){throw "window not visible"}
$t=[Diagnostics.Stopwatch]::StartNew()
for($i=0;$i -lt 30;$i++){
[void][SakjoPaintTest]::SendMessageW($h,256,40,0); if(![SakjoPaintTest]::RedrawWindow($h,0,0,257)){throw "redraw failed"}
[void][SakjoPaintTest]::SendMessageW($h,256,38,0); if(![SakjoPaintTest]::RedrawWindow($h,0,0,257)){throw "redraw failed"}
}
$t.Stop()
$scroll=[Diagnostics.Stopwatch]::StartNew()
for($i=0;$i -lt 30;$i++){
[void][SakjoPaintTest]::SendMessageW($h,522,-7864320,0); if(![SakjoPaintTest]::RedrawWindow($h,0,0,257)){throw "redraw failed"}
[void][SakjoPaintTest]::SendMessageW($h,522,7864320,0); if(![SakjoPaintTest]::RedrawWindow($h,0,0,257)){throw "redraw failed"}
}
$scroll.Stop()
if($p.HasExited -or [SakjoPaintTest]::IsIconic($h) -or ![SakjoPaintTest]::IsWindowVisible($h)){throw "window lost"}
"$mode $mem $idle $($t.Elapsed.TotalMilliseconds) $($scroll.Elapsed.TotalMilliseconds) $(Get-Content first-paint.txt -Tail 1)"|Tee-Object -FilePath verified.txt -Append
}finally{[void]$p.CloseMainWindow();[void]$p.WaitForExit(3000)}
}
