# Starts the demo on a Windows PC with a screen, clicks through it by its windows, and takes
# pictures of the screen. Used on GitHub's Windows machines, to see that the real program works.
#   pwsh tools/try-demo.ps1 -Exe target/release/crawlspace.exe -Out pictures/real
param([string]$Exe, [string]$Out)
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Out | Out-Null
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class W {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][W]::SetProcessDPIAware()
function Shot($name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $i = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($i)
  $g.CopyFromScreen(0, 0, 0, 0, $i.Size)
  $i.Save((Join-Path (Resolve-Path $Out) "$name.png"))
  $g.Dispose(); $i.Dispose()
}
$auto = [System.Windows.Automation.AutomationElement]
$p = Start-Process $Exe "--demo" -PassThru
function Find($name) {
  $of = New-Object System.Windows.Automation.PropertyCondition($auto::ProcessIdProperty, $p.Id)
  $is = New-Object System.Windows.Automation.PropertyCondition($auto::NameProperty, $name)
  for ($n = 0; $n -lt 20; $n++) {
    foreach ($w in $auto::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, $of)) {
      $e = $w.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $is)
      if ($e) { return $e }
    }
    Start-Sleep -Milliseconds 250
  }
  throw "not found: $name"
}
function Press($name) {
  $e = Find $name
  $pattern = $null
  if ($e.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) { $pattern.Invoke() }
  elseif ($e.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) { $pattern.Toggle() }
  elseif ($e.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) { $pattern.Select() }
  else { throw "cannot press: $name" }
  Start-Sleep -Milliseconds 700
}
try {
  Start-Sleep 3
  Shot "1-start"
  Press "media-server"          # its power button: asks first
  Shot "2-question"
  Press "Shut Down"
  Shot "3-shutting-down"
  Start-Sleep 4
  Shot "4-stopped"
  Press "SSH Keys"
  Shot "5-ssh-keys"
  Press "Connections"
  Shot "6-connections"
  # a click on the tray icon, as Windows reports it
  $tray = [W]::FindWindowW("CrawlspaceTray", "CrawlspaceTray")
  if ($tray -eq [IntPtr]::Zero) { throw "no tray window" }
  [void][W]::PostMessageW($tray, 0x800A, [IntPtr]::Zero, [IntPtr]0x400)
  Start-Sleep 2
  Shot "7-panel"
  if ($p.HasExited) { throw "Crawlspace ended by itself" }
  Press "Quit Crawlspace"
  if (-not $p.WaitForExit(5000)) { throw "Crawlspace did not quit" }
  "The demo works."
} catch {
  Shot "failed"
  foreach ($w in $auto::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition)) {
    if ($w.Current.ProcessId -ne $p.Id) { continue }
    "window: $($w.Current.Name)"
    foreach ($e in $w.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)) { "  $($e.Current.ControlType.ProgrammaticName) $($e.Current.Name)" }
  }
  Get-Content "$env:LOCALAPPDATA\Crawlspace\crawlspace.log" -ErrorAction SilentlyContinue
  if (-not $p.HasExited) { $p.Kill() }
  throw
}
