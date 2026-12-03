# Records real apps end to end, for trying the recorder outside the e2e test
# window and for regenerating the README images:
#   web         a supplier form (scripts/demo/supplier-form.html) in an Edge app window
#   calculator  Windows Calculator
#   notepad     Windows Notepad, editing a scratch file (only when asked for)
# Each scenario records its own session under -Out and exports it (DOCX + Markdown).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts/demo.ps1 -Exe target/release/instruo.exe [-Out <dir>] [-Scenario web,calculator[,notepad]]
# Takes over the mouse and keyboard: do not touch them while it runs.
# Keystrokes are only sent after checking that the target window is in front.
param(
    [Parameter(Mandatory)] [string]$Exe,
    [string]$Out = (Join-Path $env:TEMP 'instruo-demo'),
    # notepad is opt-in: Notepad restores the tabs of whoever runs it, and
    # those end up in the screenshots.
    [string[]]$Scenario = @('web', 'calculator')
)
$ErrorActionPreference = 'Stop'
# With -File, "-Scenario web,notepad" arrives as one string.
$Scenario = @($Scenario | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$Exe = (Resolve-Path $Exe).Path
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Native {
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, UIntPtr e);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint flags);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hgt, bool repaint);
  public static void Click(int x, int y) {
    SetCursorPos(x, y);
    mouse_event(0x0002u, 0, 0, 0, UIntPtr.Zero);
    mouse_event(0x0004u, 0, 0, 0, UIntPtr.Zero);
  }
}
'@
# Same pixel space as the recorder (per-monitor-v2), so UIA rectangles and
# cursor positions agree at any display scaling.
[void][Native]::SetProcessDpiAwarenessContext([IntPtr]::new(-4))

$UIA = [System.Windows.Automation.AutomationElement]
$Scope = [System.Windows.Automation.TreeScope]
function Wait-Until([scriptblock]$probe, [int]$seconds, [string]$what) {
    $until = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $until) {
        $r = & $probe
        if ($r) { return $r }
        Start-Sleep -Milliseconds 200
    }
    throw "timed out waiting for $what"
}
function Find-Window([string]$titleLike) {
    Wait-Until {
        $UIA::RootElement.FindAll($Scope::Children, [System.Windows.Automation.Condition]::TrueCondition) |
            Where-Object { $_.Current.Name -like $titleLike } | Select-Object -First 1
    } 30 "window '$titleLike'"
}
function Find-El($root, [string]$name, $type = $null) {
    $cond = [System.Windows.Automation.PropertyCondition]::new($UIA::NameProperty, $name)
    if ($type) {
        $cond = [System.Windows.Automation.AndCondition]::new($cond,
            [System.Windows.Automation.PropertyCondition]::new($UIA::ControlTypeProperty, $type))
    }
    Wait-Until { $root.FindFirst($Scope::Descendants, $cond) } 15 "element '$name'"
}
function Focus-Window($win) {
    $h = [IntPtr]$win.Current.NativeWindowHandle
    # A tap of Alt lets a background process take the foreground.
    [Native]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero); [Native]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
    [void][Native]::SetForegroundWindow($h)
    Start-Sleep -Milliseconds 300
}
function Assert-Foreground($win) {
    $want = [IntPtr]$win.Current.NativeWindowHandle
    $got = [Native]::GetAncestor([Native]::GetForegroundWindow(), 2)   # GA_ROOT
    if ($got -ne $want) { throw "refusing to type: '$($win.Current.Name)' is not the foreground window" }
}
# Clicks an element's center, after checking that the element under the
# cursor is that element (or inside it): a stray click could land anywhere.
function Click-El($el, [int]$pause = 700) {
    $r = $el.Current.BoundingRectangle
    $x = [int]($r.X + $r.Width / 2); $y = [int]($r.Y + $r.Height / 2)
    [void][Native]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 120
    $hit = $UIA::FromPoint([System.Windows.Point]::new($x, $y))
    $walker = [System.Windows.Automation.TreeWalker]::RawViewWalker
    $ok = $false; $n = $hit
    for ($i = 0; $n -and $i -lt 6; $i++) {
        if ([System.Windows.Automation.Automation]::Compare($n, $el)) { $ok = $true; break }
        $n = $walker.GetParent($n)
    }
    # The managed client's hit test can stop short of the element: at a
    # WinUI 3 island's host pane (Notepad) or at the page document (Edge).
    # A hit on one of the element's ancestors is accepted too: the point is
    # the element's center, so the click still lands on it.
    $n = $walker.GetParent($el)
    for ($i = 0; -not $ok -and $n -and $i -lt 30; $i++) {
        if ([System.Windows.Automation.Automation]::Compare($n, $hit)) { $ok = $true }
        $n = $walker.GetParent($n)
    }
    if (-not $ok) { throw "refusing to click: '$($el.Current.Name)' is not under the cursor at ($x,$y) (found '$($hit.Current.Name)')" }
    [Native]::Click($x, $y); Start-Sleep -Milliseconds $pause
}
# Types like a person would (real keystrokes), only into the expected window.
function Type-Text($win, [string]$text) {
    Assert-Foreground $win
    $escaped = [regex]::Replace($text, '[+^%~(){}\[\]]', '{$0}')
    [System.Windows.Forms.SendKeys]::SendWait($escaped); Start-Sleep -Milliseconds 400
}
function Press-Key($win, [string]$key) { Assert-Foreground $win; [System.Windows.Forms.SendKeys]::SendWait($key); Start-Sleep -Milliseconds 400 }

function Start-Recorder([string]$name, [string]$title) {
    $session = Join-Path $Out $name
    $log = Join-Path $Out "$name.log"
    $proc = Start-Process -FilePath $Exe -PassThru -NoNewWindow -RedirectStandardError $log `
        -ArgumentList @('record', '--title', "`"$title`"", '--out', "`"$session`"", '--duration', '90')
    $null = $proc.Handle
    Wait-Until { (Test-Path $log) -and ((Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'Perform the task now') } 30 'recorder ready' | Out-Null
    Start-Sleep -Milliseconds 800
    $script:recorders += $proc
    @{ Proc = $proc; Session = $session; Log = $log; Name = $name }
}
# If a step fails, do not leave a recorder hooking the mouse.
$script:recorders = @()
trap { foreach ($p in $script:recorders) { if (-not $p.HasExited) { $p.Kill() } }; break }
function Stop-Recorder($rec) {
    [System.Windows.Forms.SendKeys]::SendWait('^+{F9}')
    if (-not $rec.Proc.WaitForExit(30000)) { $rec.Proc.Kill(); throw "recorder '$($rec.Name)' did not stop" }
    Write-Output "--- $($rec.Name): recorder output ---"; Get-Content $rec.Log
    $exp = Join-Path $Out "$($rec.Name)-export"
    & $Exe export $rec.Session --docx (Join-Path $exp 'procedure.docx') --md (Join-Path $exp 'md') --doc-number WI-DEMO-1 --revision A --author 'Demo'
    if ($LASTEXITCODE -ne 0) { throw "export of '$($rec.Name)' failed" }
    & $Exe show $rec.Session
}

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force $Out | Out-Null

# --- web form in an Edge app window ------------------------------------------
if ($Scenario -contains 'web') {
    $edge = @("${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe") |
        Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $edge) { throw 'Microsoft Edge not found' }
    $page = ([Uri](Join-Path $here 'demo/supplier-form.html')).AbsoluteUri
    # Throwaway profile: no sign-in, history or extensions in the screenshots.
    $profileDir = Join-Path $Out 'edge-profile'
    $edgeProc = Start-Process $edge -PassThru -ArgumentList @("--app=$page", "--user-data-dir=`"$profileDir`"", '--no-first-run',
        '--no-default-browser-check', '--force-renderer-accessibility', '--window-position=240,90', '--window-size=1100,760')
    try {
        $win = Find-Window 'New supplier*'
        Start-Sleep -Seconds 2
        Focus-Window $win
        $rec = Start-Recorder 'web' 'Register a new supplier'
        Focus-Window $win
        $edit = [System.Windows.Automation.ControlType]::Edit
        Click-El (Find-El $win 'Supplier name' $edit)
        Type-Text $win 'Northwind Components GmbH'
        Press-Key $win '{TAB}'                       # leave the field with Tab, not a click
        Type-Text $win 'DE811907980'
        Click-El (Find-El $win 'Contact email' $edit)
        Type-Text $win 'orders@northwind.example'
        Click-El (Find-El $win 'Bank transfer' ([System.Windows.Automation.ControlType]::RadioButton))
        Click-El (Find-El $win 'Payment terms approved by finance' ([System.Windows.Automation.ControlType]::CheckBox))
        Click-El (Find-El $win 'Submit' ([System.Windows.Automation.ControlType]::Button)) 1200
        Stop-Recorder $rec
    } finally {
        Get-Process msedge -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $edge -and $_.StartTime -ge $edgeProc.StartTime.AddSeconds(-1) } |
            ForEach-Object { try { $_.Kill() } catch {} }
    }
}

# --- Calculator -----------------------------------------------------------------
if ($Scenario -contains 'calculator') {
    Start-Process calc.exe
    $win = Find-Window 'Calculator'
    [void][Native]::MoveWindow([IntPtr]$win.Current.NativeWindowHandle, 300, 120, 420, 640, $true)
    Start-Sleep -Seconds 1
    Focus-Window $win
    $rec = Start-Recorder 'calculator' 'Add two numbers in Calculator'
    Focus-Window $win
    foreach ($b in 'One', 'Two', 'Plus', 'Three', 'Zero', 'Equals') {
        Click-El (Find-El $win $b ([System.Windows.Automation.ControlType]::Button)) 500
    }
    Stop-Recorder $rec
    Get-Process CalculatorApp -ErrorAction SilentlyContinue | ForEach-Object { try { $_.CloseMainWindow() | Out-Null } catch {} }
}

# --- Notepad ----------------------------------------------------------------------
if ($Scenario -contains 'notepad') {
    $file = Join-Path $Out 'shift-notes.txt'
    Set-Content -Path $file -Value '' -Encoding utf8
    $np = Start-Process notepad.exe -PassThru -ArgumentList "`"$file`""
    $win = Find-Window 'shift-notes*'
    [void][Native]::MoveWindow([IntPtr]$win.Current.NativeWindowHandle, 260, 110, 1000, 640, $true)
    Start-Sleep -Seconds 1
    Focus-Window $win
    $rec = Start-Recorder 'notepad' 'Write the shift handover note'
    Focus-Window $win
    $editor = Wait-Until {
        $win.FindFirst($Scope::Descendants, [System.Windows.Automation.PropertyCondition]::new($UIA::ControlTypeProperty, [System.Windows.Automation.ControlType]::Document))
    } 15 'Notepad editor'
    Click-El $editor
    Type-Text $win 'Line 3 stopped at 14:20, restarted 14:45.'
    Click-El (Find-El $win 'File' ([System.Windows.Automation.ControlType]::MenuItem)) 900
    Click-El (Find-El $win 'Save' ([System.Windows.Automation.ControlType]::MenuItem)) 1000
    Stop-Recorder $rec
    Write-Output "saved file contains: '$((Get-Content $file -Raw).Trim())'"
    Get-Process notepad -ErrorAction SilentlyContinue | Where-Object { $_.StartTime -ge $np.StartTime.AddSeconds(-1) } |
        ForEach-Object { try { $_.Kill() } catch {} }
}
Write-Output "`nDone. Output in $Out"
