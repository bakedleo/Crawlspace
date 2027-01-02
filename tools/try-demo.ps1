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
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int t, bool r);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, int d, UIntPtr e);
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
function Find($name, $tries = 20) {
  $of = New-Object System.Windows.Automation.PropertyCondition($auto::ProcessIdProperty, $p.Id)
  $is = New-Object System.Windows.Automation.PropertyCondition($auto::NameProperty, $name)
  for ($n = 0; $n -lt $tries; $n++) {
    foreach ($w in $auto::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, $of)) {
      $e = $w.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $is)
      if ($e) { return $e }
    }
    Start-Sleep -Milliseconds 250
  }
  # (it can be further down on the page)
  if ($tries -gt 1) { Reach $name; return Find $name 1 }
  throw "not found: $name"
}
function Gone($name) {
  for ($n = 0; $n -lt 40; $n++) {
    try { [void](Find $name 1) } catch { return }
    Start-Sleep -Milliseconds 250
  }
  throw "still there: $name"
}
function Press($name) {
  [void](Find $name)
  $of = New-Object System.Windows.Automation.PropertyCondition($auto::ProcessIdProperty, $p.Id)
  $is = New-Object System.Windows.Automation.PropertyCondition($auto::NameProperty, $name)
  # (a card can have a text with the name of its button)
  foreach ($w in $auto::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, $of)) {
    foreach ($e in $w.FindAll([System.Windows.Automation.TreeScope]::Descendants, $is)) {
      $pattern = $null
      if ($e.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
        if (-not $e.Current.IsEnabled) { throw "cannot be pressed now: $name" }
        $pattern.Invoke()
      }
      elseif ($e.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) { $pattern.Toggle() }
      elseif ($e.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) { $pattern.Select() }
      else { continue }
      Start-Sleep -Milliseconds 700
      return
    }
  }
  throw "cannot press: $name"
}
# Opens a list with choices and moves in it with the keys.
function Choose($name, $keys) {
  $is = New-Object System.Windows.Automation.AndCondition(
    (New-Object System.Windows.Automation.PropertyCondition($auto::ProcessIdProperty, $p.Id)),
    (New-Object System.Windows.Automation.PropertyCondition($auto::NameProperty, $name)),
    (New-Object System.Windows.Automation.PropertyCondition($auto::ControlTypeProperty, [System.Windows.Automation.ControlType]::ComboBox)))
  $e = $auto::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $is)
  if (-not $e) { Reach $name; $e = $auto::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $is) }
  if (-not $e) { throw "no list: $name" }
  $b = $e.Current.BoundingRectangle
  # (the window can be larger than the screen, and the mouse can't go there)
  for ($n = 0; $n -lt 10 -and $b.Y + $b.Height -gt 700; $n++) { Scroll "Crawlspace" -1 264; $b = $e.Current.BoundingRectangle }
  [void][W]::SetCursorPos([int]($b.X + $b.Width / 2), [int]($b.Y + $b.Height / 2))
  Start-Sleep -Milliseconds 200
  [W]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); [W]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 500
  [System.Windows.Forms.SendKeys]::SendWait($keys)
  Start-Sleep -Milliseconds 500
}
function Fill($name, $text) {
  $is = New-Object System.Windows.Automation.AndCondition(
    (New-Object System.Windows.Automation.PropertyCondition($auto::ProcessIdProperty, $p.Id)),
    (New-Object System.Windows.Automation.PropertyCondition($auto::NameProperty, $name)),
    (New-Object System.Windows.Automation.PropertyCondition($auto::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit)))
  $e = $auto::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $is)
  if (-not $e) { Reach $name; $e = $auto::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $is) }
  if (-not $e) { throw "no text box: $name" }
  $e.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($text)
  Start-Sleep -Milliseconds 300
}
# The wheel over the left edge of a window: what is out of view is not in its tree.
function Scroll($title, $notches, $right = 14) {
  $r = $auto::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Children, (New-Object System.Windows.Automation.PropertyCondition($auto::NameProperty, $title))).Current.BoundingRectangle
  [void][W]::SetCursorPos([int]($r.Left + $right), [int]($r.Top + 300))
  Start-Sleep -Milliseconds 200
  for ($n = 0; $n -lt [Math]::Abs($notches); $n++) { [W]::mouse_event(0x0800, 0, 0, 120 * [Math]::Sign($notches), [UIntPtr]::Zero); Start-Sleep -Milliseconds 50 }
  Start-Sleep -Milliseconds 500
}
# From the top of the page down to where something is in view, and a little further.
function Reach($name) {
  Scroll "Crawlspace" 40 264
  for ($n = 0; $n -lt 30; $n++) {
    try { [void](Find $name 1); Scroll "Crawlspace" -1 264; return } catch { Scroll "Crawlspace" -1 264 }
  }
  throw "not found: $name"
}
$failed = @()
# Each part begins on the Overview and ends with nothing open that is not saved, so that one that
# fails does not take the others with it. What the pages do is tried by examples/pictures (also
# here on Windows); this is about the real window: what the mouse, the keys and a screen reader get.
function Part($name, $steps) {
  try { Press "Overview"; & $steps; "fine: $name" }
  catch {
    "FAILED: $name, $_, at $($_.InvocationInfo.ScriptLineNumber)"
    Shot "failed-$name"
    Names
    $script:failed += $name
    try { Press "Overview"; Press "Leave" } catch { }
  }
}
function Names {
  foreach ($w in $auto::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition)) {
    if ($w.Current.ProcessId -ne $p.Id) { continue }
    "window: $($w.Current.Name)"
    foreach ($e in $w.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)) { "  $($e.Current.ControlType.ProgrammaticName) $($e.Current.Name)" }
  }
}
try {
  Start-Sleep 3
  Shot "1-start"
  # (the whole window has to be on the small screen of the build machine for the mouse)
  $main = [W]::FindWindowW([NullString]::Value, "Crawlspace")
  if ($main -eq [IntPtr]::Zero) { throw "no main window" }
  [void][W]::MoveWindow($main, 0, 0, 1020, 720, $true)
  Start-Sleep 1
  Shot "1-overview"
  Part "overview" {
    [void](Find "Problems" 60)
    Press "Dismiss Disk sdd in pool tank has 3 errors"
    [void](Find "Open Pool tank is 83% full, 615 GB are free")
    Press "Open Attic"
    [void](Find "Summary")
    Press "Back"
    [void](Find "Hosts")
  }
  Part "lists" {
    Press "Machines"
    Press "media-server"
    Press "desk"
    [void](Find "Restart Selected")
    Shot "3-selected"
    Press "Cancel Selection"
    Press "Show Off"
    Gone "Open media-server"
    Press "Show All"
    Press "Sort by Name"
    Press "Group by Host"
    Gone "All of Attic"
    Press "Group by Host"
    [void](Find "All of Attic")
  }
  Part "machine" {
    Press "Machines"
    Press "Start test-bench"
    Gone "Start test-bench"
    Press "Open media-server"
    Press "Shut Down"              # asks first
    Press "Cancel"
    Press "Snapshots and Backup"
    Press "Take Snapshot"
    Shot "2-machine-snapshots"
    Press "Cancel"
    Press "Hardware"
    Choose "Memory" "{DOWN}{ENTER}"
    Shot "2-machine-hardware"
    Press "Overview"               # asks, as the memory is not saved
    Press "Leave"                  # (Machines is still marked here, and Windows does not pick what is picked)
    [void](Find "Hosts")
  }
  Part "keys" {
    Press "Machines"
    Press "Open media-server"
    [System.Windows.Forms.SendKeys]::SendWait("{ESC}")   # the same as Back
    [void](Find "Add Machine")
    [System.Windows.Forms.SendKeys]::SendWait("^f")
    Start-Sleep -Milliseconds 300
    [System.Windows.Forms.SendKeys]::SendWait("jelly")
    [void](Find "Open jellyfin")
    Shot "3-search"
    Gone "Add Machine"
    [System.Windows.Forms.SendKeys]::SendWait("{ESC}")
    [void](Find "Add Machine")
  }
  Part "search" {
    [System.Windows.Forms.SendKeys]::SendWait("^f")
    Start-Sleep -Milliseconds 300
    [System.Windows.Forms.SendKeys]::SendWait("jelly")
    [void](Find "Open jellyfin")
    Press "Backups"                # an entry of the menu ends the search
    [void](Find "Open archive on truenas")
    Gone "Open jellyfin"
  }
  Part "apps" {
    Press "Apps"
    Press "Stop jellyfin on media-server"
    [void](Find "Start jellyfin on media-server" 40)
    Press "Start jellyfin on media-server"
    [void](Find "Stop jellyfin on media-server" 40)
    Shot "4-apps"
  }
  Part "backups" {
    Press "Backups"
    Press "Back Up Now archive on truenas"
    [void](Find "Stop archive on truenas" 40)
    Press "Pause archive on truenas"
    [void](Find "Resume archive on truenas" 40)
    Shot "5-backups-paused"
    Start-Sleep 2                  # (the pause is still being saved for a moment)
    Press "Resume archive on truenas"
    [void](Find "Stop archive on truenas" 40)
    Press "Open archive on truenas"
    [void](Find "Protection")
    Press "Stop Last Backup"       # (one that runs can't be ended), asks first
    Press "Stop"
    [void](Find "Resume Last Backup" 40)
    Start-Sleep 2
    Press "End Last Backup"
    Shot "5-backup-end"
    Press "Cancel"
  }
  Part "dataset" {
    Press "Storage"
    Press "Open videos on truenas"
    Press "Add People"
    Press "alex"
    Press "Add People"
    [void](Find "alex in videos")
    Shot "6-dataset"
    Press "Save"
    Gone "Save"
    Press "Storage"
    Press "Open videos on truenas"
    Press "Snapshots and Backup"
    Choose "Protection" "{DOWN}{ENTER}"
    [void](Find "Schedule" 40)
    Shot "6-dataset-snapshots"
  }
  Part "forms" {
    Press "Storage"
    Press "Add Dataset"
    Fill "Name of the Dataset" "music"
    Shot "7-dataset"
    Press "Overview"               # asks, as the name is not saved
    Press "Leave"
    Press "Machines"
    Press "Add Machine"
    Fill "Name" "photos"
    Choose "App" "{DOWN 2}{ENTER}"
    Shot "7-machine"
    Press "Add Machine"
    [void](Find "pve-photos-1 Is Ready" 90)
    [void](Find "Open Jellyfin")
    Shot "7-machine-ready"
    Press "Close"
    [void](Find "Open pve-photos-1")
  }
  Part "key" {
    Press "Settings"
    Press "New Machines"
    Press "More About the SSH Key"
    [System.Windows.Forms.Clipboard]::SetText("PuTTY-User-Key-File-3: ssh-ed25519")
    Press "Paste Key"
    [void](Find "This is a key of PuTTY (.ppk), which Windows' own ssh can't read. Open it in PuTTYgen, pick Conversions > Export OpenSSH key, and import that file.")
    Press "Copy Private Key"       # only text, not for the clipboard history, and gone after a while
    $held = [System.Windows.Forms.Clipboard]::GetDataObject()
    if ($held.GetData("UnicodeText") -notlike "a made-up private key*") { throw "the private key was not copied" }
    foreach ($f in "ExcludeClipboardContentFromMonitorProcessing", "CanIncludeInClipboardHistory", "CanUploadToCloudClipboard") { if ($held.GetFormats() -notcontains $f) { throw "the clipboard has no $f" } }
    Start-Sleep 6
    if ([System.Windows.Forms.Clipboard]::ContainsText()) { throw "the private key is still in the clipboard" }
  }
  Part "connections" {
    Press "Settings"
    Press "Add a Proxmox Cluster"
    Fill "DNS Name of Host 1" "pve-a.lan"
    Fill "DNS Name of Host 2" "pve-b.lan"
    Press "Add a Host"
    Fill "DNS Name of Host 3" "pve-c.lan"
    Press "Move Host 3 Up"
    Press "Take Out Host 1"        # leaves c and then b
    $first = (Find "DNS Name of Host 1").GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value
    if ($first -ne "pve-c.lan") { throw "the first host is $first" }
    Shot "8-cluster"
    Press "Back"                   # asks, because something is typed
    Press "Leave"
  }
  Part "schedule" {
    Press "Settings"
    Press "Schedule"
    Choose "Time" "{DOWN}{ENTER}"
    Press "Update Servers"
    Shot "8-schedule"
    Press "Notifications"
    Shot "8-notifications"
    Press "Crawlspace"
    Press "Check Now"
    Shot "8-crawlspace"
  }
  Part "page" {
    foreach ($page in "Updates", "Activity") { Press $page; Shot "9-$page" }
  }
  # a click on the tray icon, as Windows reports it
  $tray = [W]::FindWindowW("CrawlspaceTray", "CrawlspaceTray")
  if ($tray -eq [IntPtr]::Zero) { throw "no tray window" }
  [void][W]::PostMessageW($tray, 0x800A, [IntPtr]::Zero, [IntPtr]0x400)
  Start-Sleep 2
  Start-Sleep 4                 # it closed by itself once, the first time it was opened
  [void](Find "Quit Crawlspace")
  Shot "7-panel"
  if ($p.HasExited) { throw "Crawlspace ended by itself" }
  Press "Quit Crawlspace"
  if (-not $p.WaitForExit(5000)) { throw "Crawlspace did not quit" }
  if ($failed) { throw "failed: $failed" }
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
