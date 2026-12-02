# End-to-end smoke test: run the recorder, drive a WinForms window with
# synthetic input, then check what was recorded.
# Usage: powershell -ExecutionPolicy Bypass -File scripts/e2e.ps1 -Exe target/debug/sop.exe -Out "$env:TEMP/sop-e2e/session"
# Moves the mouse and clicks: do not touch the mouse while it runs.
param([string]$Exe, [string]$Out)

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Mouse {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, uint d, UIntPtr e);
  public static void Click(int x, int y, bool right) {
    SetCursorPos(x, y);
    mouse_event(right ? 0x0008u : 0x0002u, 0, 0, 0, UIntPtr.Zero);
    mouse_event(right ? 0x0010u : 0x0004u, 0, 0, 0, UIntPtr.Zero);
  }
}
'@

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }

$form = New-Object System.Windows.Forms.Form -Property @{ Text = 'Change Request - Test App'; Width = 520; Height = 360; StartPosition = 'Manual'; Left = 200; Top = 150; TopMost = $true }
$lbl  = New-Object System.Windows.Forms.Label   -Property @{ Text = 'Part number'; Left = 20; Top = 24; Width = 100 }
$tb   = New-Object System.Windows.Forms.TextBox -Property @{ Left = 130; Top = 20; Width = 200; AccessibleName = 'Part number' }
$pw   = New-Object System.Windows.Forms.TextBox -Property @{ Left = 130; Top = 60; Width = 200; UseSystemPasswordChar = $true; AccessibleName = 'Password' }
$btn  = New-Object System.Windows.Forms.Button  -Property @{ Text = 'Save'; Left = 350; Top = 18; Width = 100 }
$list = New-Object System.Windows.Forms.ListBox -Property @{ Left = 20; Top = 110; Width = 200; Height = 100 }
[void]$list.Items.AddRange(@('Item A', 'Item B', 'Item C'))
$chk  = New-Object System.Windows.Forms.CheckBox -Property @{ Text = 'Approved'; Left = 250; Top = 110; Width = 150 }
$btn.Add_Click({ $tb.Text = '' })   # like a "Send" button: clears the field on click
$form.Controls.AddRange(@($lbl, $tb, $pw, $btn, $list, $chk))
$form.Show()
function Pump($ms) { $end = (Get-Date).AddMilliseconds($ms); while ((Get-Date) -lt $end) { [System.Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 20 } }
function Center($c) { $p = $c.PointToScreen([System.Drawing.Point]::new([int]($c.Width / 2), [int]($c.Height / 2))); $p }
Pump 500

$log = Join-Path (Split-Path $Out) 'recorder.log'
$proc = Start-Process -FilePath $Exe -ArgumentList @('record', '--title', '"Submit a change request"', '--out', "`"$Out`"", '--duration', '40', '--max-clicks', '7') -PassThru -NoNewWindow -RedirectStandardError $log
Pump 2500

$p = Center $tb;   [Mouse]::Click($p.X, $p.Y, $false); Pump 600
[System.Windows.Forms.SendKeys]::SendWait('PN-1234'); Pump 400
$p = Center $btn;  [Mouse]::Click($p.X, $p.Y, $false); Pump 800
$p = Center $pw;   [Mouse]::Click($p.X, $p.Y, $false); Pump 600
[System.Windows.Forms.SendKeys]::SendWait('s3cret!'); Pump 400
$r = $list.GetItemRectangle(1); $p = $list.PointToScreen([System.Drawing.Point]::new($r.X + 30, $r.Y + [int]($r.Height / 2)))
[Mouse]::Click($p.X, $p.Y, $false); Pump 120; [Mouse]::Click($p.X, $p.Y, $false); Pump 800
$p = $chk.PointToScreen([System.Drawing.Point]::new(8, [int]($chk.Height / 2))); [Mouse]::Click($p.X, $p.Y, $false); Pump 800
$p = Center $btn;  [Mouse]::Click($p.X, $p.Y, $true); Pump 800

if (-not $proc.WaitForExit(30000)) { $proc.Kill(); Write-Output 'RECORDER DID NOT EXIT' }
$form.Close()
Write-Output "exit code: $($proc.ExitCode)"
Get-Content $log
