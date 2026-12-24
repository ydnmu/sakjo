$ErrorActionPreference="Stop"
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class SakjoStorageTest {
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
$prev=[SakjoStorageTest]::SetThreadDpiAwarenessContext(-4)
$p=Start-Process -FilePath "$PSScriptRoot/../Sakjo.exe" -ArgumentList '--profile --glass' -PassThru -WindowStyle Hidden
try{
Start-Sleep -Seconds 15
$p.Refresh()
$h=$p.MainWindowHandle
if(!$h -or $p.MainWindowTitle -ne "Sakjo"){throw "no window"}
$cpu=$p.CPU
$mem=$p.WorkingSet64
Start-Sleep -Seconds 5
$p.Refresh()
"settled 5s CPU $($p.CPU-$cpu) WS $mem"
$cpu=$p.CPU
# F10 opens navigation at Leftovers. The next item is Storage.
[void][SakjoStorageTest]::SendMessageW($h,260,121,0)
[void][SakjoStorageTest]::SendMessageW($h,256,40,0)
[void][SakjoStorageTest]::SendMessageW($h,256,13,0)
foreach($i in 1..5){
Start-Sleep -Seconds 2
$p.Refresh()
"storage $($i*2)s CPU $($p.CPU-$cpu) WS $($p.WorkingSet64)"
}
}finally{[void]$p.CloseMainWindow();[void]$p.WaitForExit(3000)}
