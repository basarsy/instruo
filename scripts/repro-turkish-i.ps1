<#
.SYNOPSIS
  Types Turkish Q text into instruo-app's step sentence without global input,
  and checks what reaches edits.json.

.DESCRIPTION
  Copies a session folder to a temp folder, opens it in instruo-app.exe and
  posts window messages to the app's own window only: WM_SETFOCUS, a click
  in Step 1's sentence box, then WM_KEYDOWN/WM_KEYUP per key (the app's own
  TranslateMessage makes the WM_CHAR with the app's keyboard layout). Shift,
  Ctrl and Alt are set in the app thread's key state through
  AttachThreadInput + SetKeyboardState, so nothing reaches other windows.
  Ctrl+Enter commits the sentence; the script then reads edits.json.

  Each check types one string in one of two ways:
  - sendkeys: the keys WinForms SendKeys presses, from VkKeyScanEx on the
    Turkish Q layout. On Turkish Q, "i" comes back as Ctrl+Alt+VK_I (AltGr
    + the dotless-i key), and SendKeys holds Ctrl and the LEFT Alt for it.
  - keys: explicit "vk:scancode:mods" items, mods s=Shift, g=AltGr
    (Ctrl+Right Alt), c=Ctrl+Left Alt; for the real keys of a keyboard.

  Needs the Turkish Q layout (0000041F) to be the app's input layout.
  Exit code 0 when every check passes.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\repro-turkish-i.ps1 -Session C:\path\to\session
#>
param(
    [Parameter(Mandatory)] [string]$Session,
    [string]$Exe
)
$ErrorActionPreference = "Stop"
# Windows PowerShell 5.1 leaves $PSScriptRoot empty in parameter defaults.
if (-not $Exe) { $Exe = Join-Path $PSScriptRoot "..\target\release\instruo-app.exe" }

Add-Type @"
using System; using System.Runtime.InteropServices;
public static class TrRepro {
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
  [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool f);
  [DllImport("user32.dll")] public static extern bool GetKeyboardState(byte[] s);
  [DllImport("user32.dll")] public static extern bool SetKeyboardState(byte[] s);
  [DllImport("user32.dll")] public static extern IntPtr GetKeyboardLayout(uint tid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern short VkKeyScanExW(char c, IntPtr hkl);
  [DllImport("user32.dll")] public static extern uint MapVirtualKeyExW(uint c, uint t, IntPtr hkl);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, System.Text.StringBuilder s, int n);
  // The editor window: its title is "<document> (en dash) Instruo" once the editor has drawn.
  public static IntPtr Find(uint pid) { IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
      var t = new System.Text.StringBuilder(512); GetWindowTextW(h, t, 512);
      if (p == pid && IsWindowVisible(h) && t.ToString().EndsWith(" " + (char)0x2013 + " Instruo")) { found = h; return false; } return true; }, IntPtr.Zero);
    return found; }
}
"@

$TurkishQ = 0x041F
# Test strings built from code points: Windows PowerShell 5.1 reads scripts
# without a BOM as ANSI, which would mangle the letters.
$tr = -join ([char[]](0x0131, 0x0130, 0x015F, 0x011F, 0x00FC, 0x00F6, 0x00E7, 0x015E, 0x011E, 0x00DC, 0x00D6, 0x00C7))

function Start-App {
    $dir = Join-Path ([IO.Path]::GetTempPath()) ("instruo-tr-" + [guid]::NewGuid())
    Copy-Item -Recurse $Session $dir
    $p = Start-Process $Exe -ArgumentList "`"$dir`"" -PassThru
    for ($i = 0; $i -lt 60; $i++) {
        Start-Sleep -Milliseconds 250
        $h = [TrRepro]::Find([uint32]$p.Id)
        if ($h -ne [IntPtr]::Zero) { break }
    }
    if ($h -eq [IntPtr]::Zero) { Stop-Process -Id $p.Id -ErrorAction SilentlyContinue; throw "instruo-app opened no editor window" }
    Start-Sleep 2
    [pscustomobject]@{ Process = $p; Hwnd = $h; Dir = $dir }
}

function Send-Keys($app, [string[]]$keys) {
    $h = $app.Hwnd
    $o = 0; $tid = [TrRepro]::GetWindowThreadProcessId($h, [ref]$o); $me = [TrRepro]::GetCurrentThreadId()
    if (-not [TrRepro]::AttachThreadInput($me, $tid, $true)) { throw "AttachThreadInput failed" }
    try {
        foreach ($k in $keys) {
            if ($app.Process.HasExited) { return }
            if ($k -eq "focus") {
                [void][TrRepro]::PostMessageW($h, 0x0007, [IntPtr]0, [IntPtr]0) # WM_SETFOCUS
                Start-Sleep -Milliseconds 300; continue
            }
            if ($k -like "click:*") {
                $scale = [TrRepro]::GetDpiForWindow($h) / 96.0
                $x, $y = $k.Split(":")[1..2] | ForEach-Object { [int]([double]$_ * $scale) }
                $l = [IntPtr]($x -bor ($y -shl 16))
                # A WM_MOUSEMOVE right before each button message: the real
                # cursor is elsewhere, so Windows may report the mouse as
                # having left the window in between.
                [void][TrRepro]::PostMessageW($h, 0x0200, [IntPtr]0, $l) # WM_MOUSEMOVE
                [void][TrRepro]::PostMessageW($h, 0x0201, [IntPtr]1, $l) # WM_LBUTTONDOWN
                Start-Sleep -Milliseconds 100
                [void][TrRepro]::PostMessageW($h, 0x0200, [IntPtr]1, $l)
                [void][TrRepro]::PostMessageW($h, 0x0202, [IntPtr]0, $l) # WM_LBUTTONUP
                Start-Sleep -Milliseconds 300; continue
            }
            $vk, $sc, $mods = $k.Split(":")
            $vk = [Convert]::ToInt32($vk, 16); $sc = [Convert]::ToInt32($sc, 16)
            $ks = New-Object byte[] 256; [void][TrRepro]::GetKeyboardState($ks)
            $set = { param($v, $on) $ks[$v] = $(if ($on) { 0x80 } else { 0 }) }
            & $set 0x10 ($mods -match "s"); & $set 0xA0 ($mods -match "s")        # Shift, LShift
            & $set 0x11 ($mods -match "[gck]"); & $set 0xA2 ($mods -match "[gck]") # Ctrl, LCtrl
            & $set 0x12 ($mods -match "[gc]")                                      # Alt
            & $set 0xA4 ($mods -match "c"); & $set 0xA5 ($mods -match "g")         # LAlt, RAlt
            & $set $vk $true
            [void][TrRepro]::SetKeyboardState($ks)
            [void][TrRepro]::PostMessageW($h, 0x0100, [IntPtr]$vk, [IntPtr](1 -bor ($sc -shl 16)))
            # Let the app translate the key down before the key up is queued.
            Start-Sleep -Milliseconds 80
            $ks[$vk] = 0; [void][TrRepro]::SetKeyboardState($ks)
            [void][TrRepro]::PostMessageW($h, 0x0101, [IntPtr]$vk, [IntPtr]([int64](1 -bor ($sc -shl 16) -bor 0xC0000000)))
            Start-Sleep -Milliseconds 120
        }
    } finally {
        $ks = New-Object byte[] 256; [void][TrRepro]::GetKeyboardState($ks)
        foreach ($v in 0x10, 0x11, 0x12, 0xA0, 0xA2, 0xA4, 0xA5) { $ks[$v] = 0 }
        [void][TrRepro]::SetKeyboardState($ks)
        [void][TrRepro]::AttachThreadInput($me, $tid, $false)
    }
}

# The keys SendKeys presses for $text on the app's layout.
function SendKeys-Keys($app, [string]$text) {
    $o = 0; $tid = [TrRepro]::GetWindowThreadProcessId($app.Hwnd, [ref]$o)
    $hkl = [TrRepro]::GetKeyboardLayout($tid)
    if ((($hkl.ToInt64() -shr 16) -band 0xFFFF) -ne $TurkishQ) {
        throw ("the app's keyboard layout is {0:X8}, not Turkish Q" -f $hkl.ToInt64())
    }
    foreach ($c in $text.ToCharArray()) {
        $v = [TrRepro]::VkKeyScanExW($c, $hkl)
        if ($v -eq -1) { throw ("no key types U+{0:X4}" -f [int]$c) }
        $vk = $v -band 0xFF; $state = ($v -shr 8) -band 0xFF
        $mods = ""
        if ($state -band 1) { $mods += "s" }
        if (($state -band 6) -eq 6) { $mods += "c" }
        "{0:X2}:{1:X2}:{2}" -f $vk, [TrRepro]::MapVirtualKeyExW($vk, 0, $hkl), $mods
    }
}

# Types the keys into Step 1's sentence in a fresh app and returns
# @{ Typed; Quit }. "a" goes first, as a check that the click focused the
# box: posted clicks can be lost when the real mouse moves over the window.
function Invoke-Typing([scriptblock]$keysFor) {
    $app = Start-App
    try {
        # Ctrl+A selects the sentence so the typing replaces it; Ctrl+Enter commits.
        $keys = @("focus", "click:900:120", "41:1E:k", "41:1E:") + (& $keysFor $app) + @("0D:1C:k")
        Send-Keys $app $keys
        Start-Sleep 1
        $quit = $app.Process.HasExited
        if ($quit) { Start-Sleep 1 }
        $edits = [IO.File]::ReadAllText((Join-Path $app.Dir "edits.json"), [Text.Encoding]::UTF8) | ConvertFrom-Json
        $text = ($edits.steps | Where-Object { $_.recorded -eq 0 }).text
        @{ Typed = $(if ($text) { [string]$text } else { "" }); Quit = $quit }
    } finally {
        if (-not $app.Process.HasExited) { Stop-Process -Id $app.Process.Id; $app.Process.WaitForExit(5000) | Out-Null }
        Start-Sleep -Milliseconds 500
        Remove-Item -Recurse -Force $app.Dir -ErrorAction SilentlyContinue
    }
}

function Test-Typing([string]$name, [scriptblock]$keysFor, [string]$expected) {
    for ($try = 1; $try -le 3; $try++) {
        $r = Invoke-Typing $keysFor
        if ($r.Typed.StartsWith("a")) { break }
        Write-Host "  (${name}: the click did not focus the sentence, trying again)"
    }
    if (-not $r.Typed.StartsWith("a")) {
        Write-Host "FAIL ${name}: could not focus the sentence"
        return $false
    }
    $typed = $r.Typed.Substring(1)
    $codes = ($typed.ToCharArray() | ForEach-Object { "U+{0:X4}" -f [int]$_ }) -join " "
    $ok = (-not $r.Quit) -and ($typed -ceq $expected)
    $verdict = if ($ok) { "PASS" } else { "FAIL" }
    Write-Host ("{0} {1}: typed [{2}]{3}" -f $verdict, $name, $codes, $(if ($r.Quit) { " - the app quit" } else { "" }))
    return $ok
}

$results = @(
    # The manual check: SendKeys "iIi-wind-Ii" gave "I-wnd-I".
    Test-Typing "sendkeys iIi-wind-Ii" { param($a) SendKeys-Keys $a "iIi-wind-Ii" } "iIi-wind-Ii"
    # The letters on their own keys: i, I (Shift+dotless key), dotless i, dotted I, s g u o c cedilla.
    Test-Typing "keys of a Turkish Q keyboard" {
        "DE:28:", "49:17:s", "49:17:", "DE:28:s", "BA:27:", "DB:1A:", "DD:1B:", "BF:33:", "DC:34:", "BA:27:s"
    } (-join ([char[]](0x69, 0x49, 0x0131, 0x0130, 0x015F, 0x011F, 0x00FC, 0x00F6, 0x00E7, 0x015E)))
    # The other Turkish letters the SendKeys way.
    Test-Typing "sendkeys Turkish letters" { param($a) SendKeys-Keys $a $tr } $tr
    # @ is AltGr+Q; Ctrl+Left Alt+Q is the same key to Windows and must not quit.
    Test-Typing "@ with AltGr and with Ctrl+Left Alt" { "51:10:g", "51:10:c", "49:17:g", "49:17:c" } "@@ii"
)
if ($results -contains $false) { exit 1 }
exit 0
