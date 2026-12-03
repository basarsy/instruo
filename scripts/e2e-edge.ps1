# End-to-end check of the first click into a freshly opened Chromium app.
#
# Chromium builds its UI Automation tree only when first asked about a point
# in its page, so the recorder's first lookup gets a pane covering the whole
# page instead of the clicked field. This test opens a fresh Edge window,
# records one click into a text field and some typing, and checks that the
# step names the field and keeps the typed text.
#
# The driver must not query UI Automation before the click (that would build
# the tree and hide the problem): the page reports the field's screen
# position in its window title, read with GetWindowText.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts/e2e-edge.ps1 -Exe target/debug/instruo.exe [-Out <dir>]
# Moves the mouse and types: do not touch the mouse or keyboard while it runs.
param(
    [Parameter(Mandatory)] [string]$Exe,
    [string]$Out = (Join-Path $env:TEMP 'instruo-e2e-edge')
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class EW {
  public delegate bool P(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(P p, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, UIntPtr e);
  public static IntPtr Find(string prefix, out string title) {
    IntPtr found = IntPtr.Zero; string t = null;
    EnumWindows((h, l) => { if (!IsWindowVisible(h)) return true; var s = new StringBuilder(512); GetWindowText(h, s, 512);
      if (s.ToString().StartsWith(prefix)) { found = h; t = s.ToString(); return false; } return true; }, IntPtr.Zero);
    title = t; return found;
  }
  public static void Click(int x, int y) { SetCursorPos(x, y); System.Threading.Thread.Sleep(100);
    mouse_event(2,0,0,0,UIntPtr.Zero); System.Threading.Thread.Sleep(60); mouse_event(4,0,0,0,UIntPtr.Zero); }
}
'@
# Same pixel space as the recorder and the page's reported coordinates.
[void][EW]::SetProcessDpiAwarenessContext([IntPtr]::new(-4))

$failures = [System.Collections.Generic.List[string]]::new()
function Check([bool]$cond, [string]$msg) {
    if ($cond) { Write-Output "  ok   $msg" } else { Write-Output "  FAIL $msg"; $failures.Add($msg) }
}

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force $Out | Out-Null
$session = Join-Path $Out 'session'
$log = Join-Path $Out 'recorder.log'
$profileDir = Join-Path $Out 'edge-profile'

$edge = @("${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe") |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $edge) { throw 'Microsoft Edge not found' }
$page = ([Uri](Join-Path $PSScriptRoot 'e2e-edge/form.html')).AbsoluteUri

$proc = $null
try {
    # --- recorder first, so the Edge window is opened while recording --------
    $proc = Start-Process -FilePath $Exe -PassThru -NoNewWindow -RedirectStandardError $log `
        -ArgumentList @('record', '--title', '"First click into Edge"', '--out', "`"$session`"", '--duration', '90')
    $null = $proc.Handle
    $until = (Get-Date).AddSeconds(30)
    while (-not ((Test-Path $log) -and ((Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'Perform the task now'))) {
        if ($proc.HasExited -or (Get-Date) -gt $until) { throw "recorder did not become ready; log:`n$(Get-Content $log -Raw -ErrorAction SilentlyContinue)" }
        Start-Sleep -Milliseconds 100
    }

    Start-Process $edge -ArgumentList @("--app=$page", "--user-data-dir=`"$profileDir`"", '--no-first-run',
        '--no-default-browser-check', '--window-position=80,60', '--window-size=760,520')
    $title = $null; $h = [IntPtr]::Zero
    $until = (Get-Date).AddSeconds(30)
    while (-not ($title -and $title -match '@(\d+),(\d+)$')) {
        if ((Get-Date) -gt $until) { throw "Edge did not report the field position (title: '$title')" }
        Start-Sleep -Milliseconds 200
        $h = [EW]::Find('Edge e2e form', [ref]$title)
    }
    $x = [int]$Matches[1]; $y = [int]$Matches[2]
    Write-Output "field centre reported at ($x, $y)"
    [EW]::keybd_event(0x12,0,0,[UIntPtr]::Zero); [EW]::keybd_event(0x12,0,2,[UIntPtr]::Zero)
    [void][EW]::SetForegroundWindow($h); Start-Sleep -Milliseconds 500

    # --- the first click into the app, then typing --------------------------
    [EW]::Click($x, $y); Start-Sleep -Milliseconds 700
    [System.Windows.Forms.SendKeys]::SendWait('Northwind'); Start-Sleep -Milliseconds 700
    [EW]::Click($x, $y + 120); Start-Sleep -Milliseconds 1000   # settle the typed text with a click below the form
    [System.Windows.Forms.SendKeys]::SendWait('^+{F9}')
    if (-not $proc.WaitForExit(30000)) { $proc.Kill() }
} finally {
    Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" |
        Where-Object { $_.CommandLine -like "*$profileDir*" } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
    if ($proc -and -not $proc.HasExited) { $proc.Kill() }
}
Write-Output '--- recorder output ---'; Get-Content $log; Write-Output '-----------------------'

$json = Join-Path $session 'session.json'
Check (Test-Path $json) 'session.json written'
if (Test-Path $json) {
    $s = Get-Content $json -Raw | ConvertFrom-Json
    $steps = @($s.steps | Where-Object { $_.window.title -like 'Edge e2e form*' })
    Check ($steps.Count -ge 2) "at least 2 steps in the Edge window (got $($steps.Count))"
    if ($steps.Count -ge 1) {
        $first = $steps[0]
        Check ($first.action.kind -eq 'click' -and $first.element.name -eq 'Supplier name') `
            "first click names the field (got $($first.action.kind) on '$($first.element.name)')"
    }
    $typed = @($steps | Where-Object { $_.action.kind -eq 'enter_text' })
    Check ($typed.Count -ge 1 -and $typed[0].action.text -eq 'Northwind' -and $typed[0].element.name -eq 'Supplier name') `
        "typed text is kept on the field (got '$($typed[0].action.text)' on '$($typed[0].element.name)')"
}

if ($failures.Count -gt 0) { Write-Output "`n$($failures.Count) check(s) failed."; exit 1 }
Write-Output "`nAll Edge e2e checks passed."
exit 0
