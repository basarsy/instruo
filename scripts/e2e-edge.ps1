# End-to-end check of the first click into a freshly opened Chromium app.
#
# Chromium builds its UI Automation tree only when first asked about a point
# in its page, so the recorder's first lookup in a page gets a pane covering
# the page instead of the clicked field. The recorder repeats that lookup.
# Two fresh Edge windows are recorded:
#   1. "typing": a click on the window's title bar first (it must not use up
#      the retry), then a click into an empty field and some typing. The
#      click must name the field, the typed text must be kept, and the
#      recorder's trace must show the retry ran (so the test cannot pass
#      because something else built the tree).
#   2. "prefilled": a click into a field that already holds text, no
#      typing. No typed-text step may appear.
#
# The driver must not query UI Automation before the clicks (that would
# build the tree and hide the problem): each page reports its field's screen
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
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public delegate bool P(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(P p, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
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
# Same pixel space as the recorder and the pages' reported coordinates.
[void][EW]::SetProcessDpiAwarenessContext([IntPtr]::new(-4))

$failures = [System.Collections.Generic.List[string]]::new()
function Check([bool]$cond, [string]$msg) {
    if ($cond) { Write-Output "  ok   $msg" } else { Write-Output "  FAIL $msg"; $failures.Add($msg) }
}

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force $Out | Out-Null
$session = Join-Path $Out 'session'
$log = Join-Path $Out 'recorder.log'

$edge = @("${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe") |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $edge) { throw 'Microsoft Edge not found' }
$form = ([Uri](Join-Path $PSScriptRoot 'e2e-edge/form.html')).AbsoluteUri

# Opens a fresh Edge window (own profile) and returns its handle and the
# field centre it reports.
function Open-Form([string]$label, [string]$query) {
    $profileDir = Join-Path $Out "edge-$label"
    Start-Process $edge -ArgumentList @("--app=$($form)?label=$label$query", "--user-data-dir=`"$profileDir`"", '--no-first-run',
        '--no-default-browser-check', '--disable-features=msEdgeFirstRunExperience', '--window-position=80,60', '--window-size=760,520')
    $title = $null; $h = [IntPtr]::Zero
    $until = (Get-Date).AddSeconds(30)
    while (-not ($title -and $title -match '@(\d+),(\d+)$')) {
        if ((Get-Date) -gt $until) { throw "Edge window '$label' did not report the field position (title: '$title')" }
        Start-Sleep -Milliseconds 200
        $h = [EW]::Find("$label @", [ref]$title)
    }
    $r = New-Object EW+RECT; [void][EW]::GetWindowRect($h, [ref]$r)
    $x = [int]$Matches[1]; $y = [int]$Matches[2]
    Write-Output "window '$label' at ($($r.L),$($r.T))-($($r.R),$($r.B)), field centre ($x, $y)" | Out-Host
    [EW]::keybd_event(0x12,0,0,[UIntPtr]::Zero); [EW]::keybd_event(0x12,0,2,[UIntPtr]::Zero)
    [void][EW]::SetForegroundWindow($h); Start-Sleep -Milliseconds 500
    @{ Handle = $h; Rect = $r; X = $x; Y = $y; Profile = $profileDir }
}

$proc = $null
$windows = @()
try {
    # Per-click trace, including the retry line asserted below.
    $env:INSTRUO_TRACE_TIMING = '1'
    try {
        $proc = Start-Process -FilePath $Exe -PassThru -NoNewWindow -RedirectStandardError $log `
            -ArgumentList @('record', '--title', '"First click into Edge"', '--out', "`"$session`"", '--duration', '120')
    } finally { Remove-Item Env:INSTRUO_TRACE_TIMING -ErrorAction SilentlyContinue }
    $null = $proc.Handle
    $until = (Get-Date).AddSeconds(30)
    while (-not ((Test-Path $log) -and ((Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'Perform the task now'))) {
        if ($proc.HasExited -or (Get-Date) -gt $until) { throw "recorder did not become ready; log:`n$(Get-Content $log -Raw -ErrorAction SilentlyContinue)" }
        Start-Sleep -Milliseconds 100
    }

    # 1. typing: title bar first, then the field, then typing.
    $w = Open-Form 'typing' ''; $windows += $w
    [EW]::Click($w.Rect.L + 200, $w.Rect.T + 12); Start-Sleep -Milliseconds 700
    [EW]::Click($w.X, $w.Y); Start-Sleep -Milliseconds 700
    [System.Windows.Forms.SendKeys]::SendWait('Northwind'); Start-Sleep -Milliseconds 700
    [EW]::Click($w.X, $w.Y + 120); Start-Sleep -Milliseconds 1000   # settle the typed text

    # 2. prefilled: click the field, do not type.
    $w = Open-Form 'prefilled' '&prefill=PN-PREFILLED'; $windows += $w
    [EW]::Click($w.X, $w.Y); Start-Sleep -Milliseconds 1000
    [EW]::Click($w.X, $w.Y + 120); Start-Sleep -Milliseconds 1000

    [System.Windows.Forms.SendKeys]::SendWait('^+{F9}')
    if (-not $proc.WaitForExit(30000)) { $proc.Kill() }
} finally {
    foreach ($w in $windows) {
        Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" |
            Where-Object { $_.CommandLine -like "*$($w.Profile)*" } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
    }
    if ($proc -and -not $proc.HasExited) { $proc.Kill() }
}
Write-Output '--- recorder output ---'; Get-Content $log; Write-Output '-----------------------'

$json = Join-Path $session 'session.json'
Check (Test-Path $json) 'session.json written'
if (Test-Path $json) {
    $s = Get-Content $json -Raw | ConvertFrom-Json

    $typing = @($s.steps | Where-Object { $_.window.title -like 'typing @*' })
    # The click into the field is merged with the text typed into it, so the
    # step after the title-bar click is the typed text, named from that click.
    $fieldStep = $typing | Select-Object -Index 1
    Check ($null -ne $fieldStep -and $fieldStep.element.name -eq 'Supplier name' -and $fieldStep.action.kind -eq 'enter_text') `
        "click into the page after a title-bar click names the field and merges with the typed text (got $($fieldStep.action.kind) on '$($fieldStep.element.name)')"
    $typed = @($typing | Where-Object { $_.action.kind -eq 'enter_text' })
    Check ($typed.Count -ge 1 -and $typed[0].action.text -eq 'Northwind' -and $typed[0].element.name -eq 'Supplier name') `
        "typed text is kept on the field (got '$($typed[0].action.text)' on '$($typed[0].element.name)')"

    $prefilled = @($s.steps | Where-Object { $_.window.title -like 'prefilled @*' })
    $firstPre = @($prefilled | Where-Object { $_.action.kind -eq 'click' }) | Select-Object -First 1
    Check ($null -ne $firstPre -and $firstPre.element.name -eq 'Supplier name') `
        "first click into the prefilled page names the field (got '$($firstPre.element.name)')"
    Check (@($prefilled | Where-Object { $_.action.kind -eq 'enter_text' }).Count -eq 0) `
        'a prefilled field that was only clicked gives no typed-text step'
}
$logText = Get-Content $log -Raw -ErrorAction SilentlyContinue
Check ($logText -match 'first lookup in a new window retried') 'the recorder retried the first lookup in a fresh page (the test exercised the fix)'

if ($failures.Count -gt 0) { Write-Output "`n$($failures.Count) check(s) failed."; exit 1 }
Write-Output "`nAll Edge e2e checks passed."
exit 0
