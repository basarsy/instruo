# End-to-end test of the capture path: runs `instruo record`, drives a WinForms
# window with synthetic mouse clicks and typed text, then asserts on the recorded
# session and the exports. Exits non-zero on any failure.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts/e2e.ps1 -Exe target/debug/instruo.exe [-Out <dir>]
# Moves the mouse and clicks: do not touch the mouse while it runs.
# Needs an interactive desktop (works on GitHub-hosted windows runners).
param(
    [Parameter(Mandatory)] [string]$Exe,
    [string]$Out = (Join-Path $env:TEMP 'instruo-e2e')
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path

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
// Types straight into a control. SendKeys goes to the foreground window,
// which on CI runners is intermittently not the test window, so the text
// never arrived. The recorder reads field values through UI Automation and
// has no keyboard hook, so how the characters get there does not matter.
public static class Keys {
  [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
  public static void Type(IntPtr h, string s) {
    foreach (char c in s) SendMessage(h, 0x0102 /* WM_CHAR */, (IntPtr)c, IntPtr.Zero);
  }
}
'@

$failures = [System.Collections.Generic.List[string]]::new()
function Check([bool]$cond, [string]$msg) {
    if ($cond) { Write-Output "  ok   $msg" } else { Write-Output "  FAIL $msg"; $failures.Add($msg) }
}

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force $Out | Out-Null
$session = Join-Path $Out 'session'
$log = Join-Path $Out 'recorder.log'

# --- test window -----------------------------------------------------------
$appTitle = 'Change Request - Test App'
$form = New-Object System.Windows.Forms.Form -Property @{ Text = $appTitle; Width = 520; Height = 360; StartPosition = 'Manual'; Left = 200; Top = 150; TopMost = $true }
$lbl  = New-Object System.Windows.Forms.Label   -Property @{ Text = 'Part number'; Left = 20; Top = 24; Width = 100 }
$tb   = New-Object System.Windows.Forms.TextBox -Property @{ Left = 130; Top = 20; Width = 200; AccessibleName = 'Part number' }
$pw   = New-Object System.Windows.Forms.TextBox -Property @{ Left = 130; Top = 60; Width = 200; UseSystemPasswordChar = $true; AccessibleName = 'Password' }
$btn  = New-Object System.Windows.Forms.Button  -Property @{ Text = 'Save'; Left = 350; Top = 18; Width = 100 }
$list = New-Object System.Windows.Forms.ListBox -Property @{ Left = 20; Top = 110; Width = 200; Height = 100 }
[void]$list.Items.AddRange(@('Item A', 'Item B', 'Item C'))
$chk  = New-Object System.Windows.Forms.CheckBox -Property @{ Text = 'Approved'; Left = 250; Top = 110; Width = 150 }
# Sensitive text that is only visible on screen: OCR must find and mask it.
$mailPrefix = 'Contact: '; $mailText = 'jane.doe@example.com'
$mail = New-Object System.Windows.Forms.Label -Property @{ Text = "$mailPrefix$mailText"; Left = 20; Top = 230; Width = 400 }
$btn.Add_Click({ $tb.Text = '' })   # like a "Send" button: clears the field on click
$form.Controls.AddRange(@($lbl, $tb, $pw, $btn, $list, $chk, $mail))
$form.Show()
function Pump($ms) { $end = (Get-Date).AddMilliseconds($ms); while ((Get-Date) -lt $end) { [System.Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 20 } }
function Center($c) { $c.PointToScreen([System.Drawing.Point]::new([int]($c.Width / 2), [int]($c.Height / 2))) }
Pump 500
# Screen box around the email address's glyphs (inset to stay clear of
# measuring padding), for the OCR check.
$x0 = [System.Windows.Forms.TextRenderer]::MeasureText($mailPrefix, $mail.Font).Width
$sz = [System.Windows.Forms.TextRenderer]::MeasureText($mailText, $mail.Font)
$tl = $mail.PointToScreen([System.Drawing.Point]::new($x0 + 4, 3))
$mailBox = [System.Drawing.Rectangle]::new($tl.X, $tl.Y, $sz.Width - 8, $sz.Height - 6)

# --- record ----------------------------------------------------------------
# Per-click timings in recorder.log, for diagnosing slow clicks; set only
# while starting the recorder so it does not leak into the caller's shell.
$env:INSTRUO_TRACE_TIMING = '1'
try {
$proc = Start-Process -FilePath $Exe -PassThru -NoNewWindow -RedirectStandardError $log `
    -ArgumentList @('record', '--title', '"Submit a change request"', '--out', "`"$session`"", '--duration', '60')
} finally { Remove-Item Env:INSTRUO_TRACE_TIMING -ErrorAction SilentlyContinue }
$null = $proc.Handle   # keep a handle so ExitCode is available after exit
# Clicks are only hooked once the recorder says it is ready.
$ready = $false
$until = (Get-Date).AddSeconds(30)
while (-not $ready -and -not $proc.HasExited -and (Get-Date) -lt $until) {
    Pump 100
    $ready = (Test-Path $log) -and ((Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'Perform the task now')
}
if (-not $ready) { throw "recorder did not become ready; log:`n$(Get-Content $log -Raw -ErrorAction SilentlyContinue)" }
Pump 1500   # let the test window settle before driving it

$p = Center $tb;   [Mouse]::Click($p.X, $p.Y, $false); Pump 600
[Keys]::Type($tb.Handle, 'PN-1234'); Pump 400
$typedPart = $tb.Text   # harness self-check: did the text reach the field?
$p = Center $btn;  [Mouse]::Click($p.X, $p.Y, $false); Pump 800
$p = Center $pw;   [Mouse]::Click($p.X, $p.Y, $false); Pump 600
[Keys]::Type($pw.Handle, 's3cret!'); Pump 400
$typedPw = $pw.Text
$r = $list.GetItemRectangle(1); $p = $list.PointToScreen([System.Drawing.Point]::new($r.X + 30, $r.Y + [int]($r.Height / 2)))
[Mouse]::Click($p.X, $p.Y, $false); Pump 120; [Mouse]::Click($p.X, $p.Y, $false); Pump 800
$p = $chk.PointToScreen([System.Drawing.Point]::new(8, [int]($chk.Height / 2))); [Mouse]::Click($p.X, $p.Y, $false); Pump 800
$p = Center $btn;  [Mouse]::Click($p.X, $p.Y, $true); Pump 800
[System.Windows.Forms.SendKeys]::SendWait("^+{F9}")   # stop hotkey (Ctrl+Shift+F9)

$exited = $proc.WaitForExit(30000)
if (-not $exited) { $proc.Kill() }
$form.Close()
Write-Output '--- recorder output ---'; Get-Content $log; Write-Output '-----------------------'

# --- assertions ------------------------------------------------------------
# Harness checks first: if input never reached the app, the recorder checks
# below would blame the recorder for it.
Check ($typedPart -eq 'PN-1234') "harness: typed text reached the Part number field (got '$typedPart')"
Check ($typedPw -eq 's3cret!') 'harness: typed text reached the Password field'
Check $exited 'recorder stops on the Ctrl+Shift+F9 hotkey'
if ($exited) { Check ($proc.ExitCode -eq 0) "recorder exit code is 0 (got $($proc.ExitCode))" }

$json = Join-Path $session 'session.json'
Check (Test-Path $json) 'session.json written'
if (Test-Path $json) {
    $raw = Get-Content $json -Raw
    Check (-not $raw.Contains('s3cret')) 'password text is never stored'
    $s = $raw | ConvertFrom-Json
    # Ignore clicks that landed outside the test window (e.g. a person using
    # the machine while the test runs); the sequence inside it must be exact.
    $steps = @($s.steps | Where-Object { $_.window.title -eq $appTitle })
    if ($steps.Count -ne $s.steps.Count) { Write-Output "  note ignored $($s.steps.Count - $steps.Count) step(s) outside the test window" }
    # The click into Part number is merged with the text typed into it.
    $expected = @(
        @('enter_text',   'Part number'),
        @('click',        'Save'),
        @('click',        'Password'),
        @('double_click', 'Item B'),
        @('click',        'Approved'),
        @('click',        'Save')
    )
    Check ($steps.Count -eq $expected.Count) "$($expected.Count) steps recorded in the test window (got $($steps.Count))"
    for ($i = 0; $i -lt [Math]::Min($steps.Count, $expected.Count); $i++) {
        $st = $steps[$i]; $kind, $name = $expected[$i]
        Check ($st.action.kind -eq $kind -and $st.element.name -eq $name) "step $($i + 1) is $kind on '$name' (got $($st.action.kind) on '$($st.element.name)')"
    }
    if ($steps.Count -ge 1) { Check ($steps[0].action.text -eq 'PN-1234') 'typed text survives a click that clears the field' }
    if ($steps.Count -ge 5) { Check ($steps[4].element.checked -eq $true) "the checkbox click records that it ended up ticked (got '$($steps[4].element.checked)')" }
    if ($steps.Count -ge 6) { Check ($steps[5].action.button -eq 'right') 'last step is a right-click' }
    $missing = @($s.steps | Where-Object { $_.screenshot -and -not (Test-Path (Join-Path $session $_.screenshot.file)) })
    Check ($missing.Count -eq 0) 'every referenced screenshot exists'

    # --- export --------------------------------------------------------------
    $docx = Join-Path $Out 'export/procedure.docx'
    & $Exe export $session --docx $docx --md (Join-Path $Out 'export/md') --doc-number WI-E2E-1 --revision A | Out-Null
    Check ($LASTEXITCODE -eq 0) 'export succeeds'
    Check ((Test-Path $docx) -and (Get-Item $docx).Length -gt 10KB) 'DOCX written with images'
    Check (Test-Path (Join-Path $Out 'export/md/procedure.md')) 'Markdown written'

    # The email label is never clicked or typed: only OCR can find it.
    # Black text on a light background is partly dark anyway, so the box
    # must be almost entirely black, and an export without OCR is the
    # control that it is not.
    function DarkShare($dir) {
        $img = Join-Path $dir 'images/step-001.png'
        if (-not (Test-Path $img)) { return -1 }
        $screen = [System.Windows.Forms.Screen]::FromRectangle($mailBox).Bounds
        $bmp = [System.Drawing.Bitmap]::new($img)
        $k = $bmp.Width / $screen.Width
        $dark = 0; $all = 0
        for ($y = $mailBox.Top; $y -lt $mailBox.Bottom; $y++) {
            for ($x = $mailBox.Left; $x -lt $mailBox.Right; $x++) {
                $c = $bmp.GetPixel([int](($x - $screen.X) * $k), [int](($y - $screen.Y) * $k))
                $all++; if ($c.R -lt 40 -and $c.G -lt 40 -and $c.B -lt 40) { $dark++ }
            }
        }
        $bmp.Dispose()
        return $dark / [Math]::Max($all, 1)
    }
    $ocrDir = Join-Path $Out 'export/ocr'
    & $Exe export $session --md $ocrDir --full-screen | Out-Null
    Check ($LASTEXITCODE -eq 0) 'export with OCR succeeds'
    $plainDir = Join-Path $Out 'export/no-ocr'
    & $Exe export $session --md $plainDir --full-screen --no-ocr | Out-Null
    $masked = DarkShare $ocrDir; $plain = DarkShare $plainDir
    Check ($masked -ge 0.8) ("on-screen email address is blacked out ({0:P0} of its box is black)" -f $masked)
    Check ($plain -ge 0 -and $plain -lt 0.5) ("without OCR it stays readable ({0:P0} black; control)" -f $plain)
}

if ($failures.Count -gt 0) {
    Write-Output "`n$($failures.Count) check(s) failed."
    exit 1
}
Write-Output "`nAll e2e checks passed."
exit 0
