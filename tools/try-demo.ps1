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
# With the mouse, as its menu opens where that is.
function RightClick($name) {
  $e = Find $name
  $b = $e.Current.BoundingRectangle
  # (the window can be larger than the screen, and the mouse can't go there)
  for ($n = 0; $n -lt 10 -and $b.Y + $b.Height -gt 700; $n++) { Scroll "Crawlspace" -1 264; $b = (Find $name).Current.BoundingRectangle }
  [void][W]::SetCursorPos([int]($b.X + 200), [int]($b.Y + $b.Height / 2))
  Start-Sleep -Milliseconds 200
  [W]::mouse_event(8, 0, 0, 0, [UIntPtr]::Zero); [W]::mouse_event(16, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 700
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
function Part($name, $steps) {
  # (a menu entry that is picked already does nothing for this script, so each starts elsewhere)
  try { Press "Settings"; & $steps; "fine: $name" }
  catch {
    "FAILED: $name, $_, at $($_.InvocationInfo.ScriptLineNumber)"
    Shot "failed-$name"
    Names
    $script:failed += $name
    # (a page with something not saved asks)
    try { Press "Overview"; Press "Leave" } catch { }
    # (and the next parts need the whole lists)
    foreach ($list in "Shares", "Machines") { try { Press $list; Fill "Search" "" } catch { } }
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
  # the pages of 0.9.0, each from the menu, so that one that fails does not hide the others
  Part "apps" {
    Press "Apps"
    [void](Find "Stop jellyfin on media-server" 40)
    Shot "3-apps"
    Press "Stop jellyfin on media-server"
    [void](Find "Start jellyfin on media-server" 40)
    Shot "3-apps-stopped"
    Press "Start jellyfin on media-server"
    [void](Find "Stop jellyfin on media-server" 40)
    Press "Select"                 # two at once, one after the other
    Press "jellyfin"
    Press "photos-web"
    Shot "3-apps-select"
    Press "Stop Selected"
    [void](Find "Stop jellyfin and photos-web?" 20)
    Press "Stop"
    [void](Find "Start jellyfin on media-server" 40)
    [void](Find "Start photos-web on media-server" 40)
    Press "Select"
    Press "Select All"
    Press "Start Selected"
    [void](Find "Stop jellyfin on media-server" 40)
    [void](Find "Stop photos-web on media-server" 40)
    [void](Find "Stop speedtest on media-server" 40)   # the last one: the buttons work again
    Press "Restart jellyfin on media-server"
    [void](Find "Restart jellyfin on media-server" 40)
    Press "Open jellyfin"
    [void](Find "Log" 40)
    Press "Back"
    [void](Find "Stop jellyfin on media-server")
  }
  Part "overview" {
    Press "Overview"
    [void](Find "Needs a Look" 60)
    [void](Find "Open truenas Has a Disk with Errors" 40)
    Press "Open truenas Has a Disk with Errors"
    [void](Find "Disks")
    Shot "10-truenas"
    Press "Dismiss News"
    Gone "Dismiss News"
    Press "Start Now Check of All Files"
    Press "Back"
    [void](Find "Hosts and Storage")
    Press "Dismiss truenas Has a Disk with Errors"
    Gone "Open truenas Has a Disk with Errors"
    Press "Open Dismissed Warnings"
    Shot "10-dismissed"
    Press "Show Again truenas Has a Disk with Errors"
    Press "Back"
    [void](Find "Open truenas Has a Disk with Errors")
    Press "Show All What Crawlspace Did"
    Shot "10-history"
    Press "Back"
  }
  Part "weekly" {
    Press "Settings"
    Press "Open Machine Defaults"
    Reach "Open Weekly Updates"
    Press "Open Weekly Updates"
    Press "Update Servers Each Week"
    Choose "Day" "{DOWN}{ENTER}"
    Shot "10-weekly"
    Press "Back"
    [void](Find "Updates of Ubuntu Servers")
    Press "Back"
    [void](Find "Open Machine Defaults")
  }
  Part "host" {
    Press "Overview"
    Press "Open Attic"
    [void](Find "4 processors, 8 GB memory")
    Shot "11-host"
    Press "Open media-server"
    [void](Find "SSH and Console")
    Press "Back"                 # to the host, and not to the list
    [void](Find "4 processors, 8 GB memory")
    [System.Windows.Forms.SendKeys]::SendWait("{ESC}")   # the same as Back
    [void](Find "Hosts and Storage")
  }
  Part "right-click" {
    Press "Shares"
    Fill "Search" "photos"       # (or it is below the edge of the small screen)
    Gone "Open archive"
    RightClick "Open photos"
    Shot "11-menu"
    [System.Windows.Forms.SendKeys]::SendWait("{DOWN}{DOWN}{ENTER}")
    [void](Find "Older Versions of photos")
    Press "Back"
    Fill "Search" ""
    Press "Machines"
    RightClick "Open media-server"
    Shot "11-menu-machine"
    [System.Windows.Forms.SendKeys]::SendWait("{ESC}")
    Start-Sleep -Milliseconds 300
    [System.Windows.Forms.SendKeys]::SendWait("^f")      # the search has the focus then
    Start-Sleep -Milliseconds 300
    [System.Windows.Forms.SendKeys]::SendWait("desk")
    Gone "Open media-server"
    Fill "Search" ""
    [void](Find "Open media-server")
  }
  Part "hardware" {
    Press "Machines"
    Press "Open media-server"
    Reach "Open Hardware"
    Shot "10-machine-more"
    Press "Open Hardware"
    Choose "Memory" "{DOWN}{ENTER}"
    Shot "10-hardware"
    Press "Save and Restart"
    [void](Find "Open Disk 1" 40)
    Press "Open Disk 1"
    Choose "Size" "{DOWN}{ENTER}"
    Shot "10-disk"
    Press "Save"
    Gone "Where It Is"
    Reach "Open VM Number"
    Press "Open VM Number"
    Fill "VM Number" "110"
    [void](Find "101 now. 110 is free" 40)
    Shot "10-number"
    Press "Cancel"
    [void](Find "Open Disk 1")
    Press "Back"
  }
  Part "snapshots" {
    Press "Machines"
    Press "Open media-server"
    Reach "Open Snapshots"
    Press "Open Snapshots"
    Press "Take a Snapshot"
    Fill "Name of the New Snapshot" "before-cleanup"
    Press "Take Take It Now"
    [void](Find "before-cleanup" 40)
    Shot "10-snapshots"
    Press "Back"
  }
  Part "backups" {
    Press "Backups"
    [void](Find "Running Now" 40)
    [void](Find "Back Up Now media-server" 40)
    Shot "12-backups"
    Press "Stop home-assistant"     # asks once more
    Press "Stop"
    [void](Find "The backup of home-assistant is stopped." 40)
    [void](Find "Nothing Is Running")
    Gone "Running"                  # in the menu, too
    Shot "12-backups-stopped"
    Press "OK"
    Press "Back Up Now media-server"
    [void](Find "Stop media-server" 40)
    Press "Back Up Now archive"
    [void](Find "Stop archive" 40)
    Press "Open archive"
    [void](Find "Stop This Backup" 40)
    Shot "12-backups-copy"
    Press "Stop This Backup"
    Press "Stop"
    [void](Find "Back Up Now" 40)
    Press "Back Up Each Night"
    Gone "Back Up Now"
    Shot "12-backups-off"
    Press "Back Up Each Night"
    [void](Find "Back Up Now" 40)
    Press "Stop Backing Up"
    Press "Stop"
    [void](Find "Running Now" 40)
    Press "OK"
    Press "Open truenas-archive"
    Press "Back Up Again"
    [void](Find "Back Up archive" 40)
    Shot "12-backups-again"
    Press "Start the Backup"
    [void](Find "Stop archive" 40)
    Press "OK"
    Press "Open archive"
    Press "Back"
    Press "OK"
    Press "Open media-server"
    [void](Find "Backups of media-server" 40)
    [void](Find "Stop Backing Up" 40)
    Shot "12-backups-machine"
    Press "Back"
    Choose "Show" "{DOWN}{DOWN}{ENTER}"    # those without one
    [void](Find "Open test-bench")
    Gone "Open media-server"
    Choose "Show" "{UP}{UP}{ENTER}"
    Press "Add Datasets"
    [void](Find "Open photos" 40)
    Press "Open photos"
    [void](Find "Back Up photos")
    Press "Cancel"
    [void](Find "Running Now" 40)
  }
  Part "app" {
    Press "Machines"
    Press "Open media-server"
    Press "Open Apps"
    Press "Open photos-web"
    [void](Find "Update A New Version Is There" 40)
    Press "Open SSH Server"      # the demo opens no window
    Press "Follow Log"
    Shot "10-app"
    Press "Stop Following Log"
    Press "Update A New Version Is There"
    Press "Update"
    [void](Find "Up to Date" 60)
    Press "Back"
    [void](Find "Open photos-web")    # the apps of that server
  }
  Part "older" {
    Press "Shares"
    Press "Open photos"
    Reach "Open Older Versions"
    Press "Open Older Versions"
    [void](Find "Open Each Night for the Backup" 40)
    Press "Keep One Each Night"
    [void](Find "Each Stays For" 40)
    Shot "10-older"
    Press "Open Each Night for the Backup"
    Shot "10-older-nightly"
    Press "Back"
    Press "Back"
    Press "Cancel"
  }
  Part "search" {
    Press "Machines"
    Fill "Search" "desk"
    Gone "Open media-server"
    Shot "10-search"
    Fill "Search" ""
    [void](Find "Open media-server")
  }
  Part "arrange" {
    Press "Machines"
    Choose "Show" "{DOWN}{DOWN}{ENTER}"          # those that are off
    Gone "Open media-server"
    [void](Find "Open test-bench")
    Shot "10-show-off"
    Choose "Show" "{UP}{UP}{ENTER}"
    [void](Find "Open media-server")
    Choose "Group By" "{DOWN}{ENTER}"            # by state
    Shot "10-group-by-state"
    Press "Select"
    Press "All of Off"
    [void](Find "1 selected")
    Choose "Show" "{DOWN}{ENTER}"                # those that run: what is picked is said, though not seen
    [void](Find "1 selected, 1 of them not in view here")
    Press "Cancel"
    Choose "Show" "{UP}{ENTER}"
    Choose "Group By" "{UP}{ENTER}"
    [void](Find "Add a Machine on Attic")
    Press "Apps"
    Choose "Group By" "{DOWN}{DOWN}{DOWN}{ENTER}"   # by kind
    [void](Find "Programs")
    Shot "10-apps-by-kind"
    Choose "Group By" "{UP}{UP}{UP}{ENTER}"
    Press "Shares"
    Choose "Sort By" "{DOWN}{DOWN}{ENTER}"       # by size
    Choose "Group By" "{DOWN}{ENTER}"            # by how they are shared
    [void](Find "Not Shared")
    Shot "10-shares-by-state"
    Choose "Group By" "{UP}{ENTER}"
    Choose "Sort By" "{UP}{UP}{ENTER}"
  }
  Part "delete-dataset" {
    Press "Shares"
    Press "Open videos"
    Reach "Delete videos"
    Press "Delete videos"
    [void](Find "Name to Confirm" 40)
    Scroll "Crawlspace" -40 264
    Shot "10-delete-dataset"
    Press "Cancel"
  }
  Part "power" {
    Press "Machines"
    Press "media-server"          # its power button: asks first
    Shot "2-question"
    Press "Shut Down"
    Shot "3-shutting-down"
    Start-Sleep 4
    Shot "4-stopped"
    Press "media-server"          # on again: does not ask
    Start-Sleep 4
    Press "Open media-server"     # its page, and back
    [void](Find "SSH and Console")
    Shot "4-machine"
    Press "Back"
    Press "Select"                # several at once: asks with their names
    Press "home-assistant"
    Press "desk"
    Shot "4-select"
    Press "Restart Selected"
    [void](Find "Restart home-assistant and desk?")
    Shot "4-select-question"
    Press "Restart"
    Gone "Select All"
  }
  Part "connections" {
    Shot "5-settings"
    Press "Open Machine Defaults"
    Shot "5-standard-setup"
    Press "Open SSH Key of This PC"
    Shot "5-ssh-key"
    [System.Windows.Forms.Clipboard]::SetText("PuTTY-User-Key-File-3: ssh-ed25519")
    Press "Paste Key"
    [void](Find "This is a key of PuTTY (.ppk), which Windows' own ssh can't read. Open it in PuTTYgen, pick Conversions > Export OpenSSH key, and import that file.")
    Press "Copy Private Key"      # only text, not for the clipboard history, and gone after a while
    $held = [System.Windows.Forms.Clipboard]::GetDataObject()
    if ($held.GetData("UnicodeText") -notlike "a made-up private key*") { throw "the private key was not copied" }
    foreach ($f in "ExcludeClipboardContentFromMonitorProcessing", "CanIncludeInClipboardHistory", "CanUploadToCloudClipboard") { if ($held.GetFormats() -notcontains $f) { throw "the clipboard has no $f" } }
    Start-Sleep 6
    if ([System.Windows.Forms.Clipboard]::ContainsText()) { throw "the private key is still in the clipboard" }
    Press "Back"
    Press "Back"
    Press "Open Connections"
    Press "Add a TrueNAS"
    [void](Find "Use nas-3.home.arpa")
    Shot "6-connect-truenas"
    Press "Cancel"
    Shot "6-connections"
    Press "Open Attic"            # opens on the saved values
    Press "Replace Token"
    Fill "Name" "Loft"
    Shot "6-connection-edit"
    Press "Back"                  # asks, because the name is not saved
    Press "Leave"
    Press "Add a Proxmox Host"
    Shot "6-connection-add"
    Press "Cancel"
    Press "Add a Proxmox Cluster"
    Fill "DNS Name of Host 1" "pve-a.lan"
    Fill "DNS Name of Host 2" "pve-b.lan"
    Press "Add a Host"
    Fill "DNS Name of Host 3" "pve-c.lan"
    Press "Move Host 3 Up"
    Press "Take Out Host 1"       # leaves c and then b
    $first = (Find "DNS Name of Host 1").GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value
    if ($first -ne "pve-c.lan") { throw "the first host is $first" }
    Shot "6-connection-add-cluster"
    Press "Back"                  # asks, because something is typed
    Press "Leave"
    Press "Back"
    Press "Open Machine Defaults"
    [void](Find "pve-photos-1 is photos-1.pve")   # by default
    Fill "Name in Proxmox" "vm-*-#"
    Fill "Name in DNS" "*-#.home.arpa"
    [void](Find "vm-photos-1 is photos-1.home.arpa")
    Shot "6-general"
    Press "Back"
    Press "Open Updates"
    Press "Check Now"
    Shot "6-updates"
  }
  Part "ubuntu" {
    Press "Machines"
    [void](Find "Put Key on web")
    Shot "6-machines"
    Press "Open media-server"
    Press "Update Now media-server"
    Press "Open What It Does Now"
    Shot "6-ubuntu-server-now"
    [void](Find "Packages" 80)    # the same page then says what was done
    Shot "6-ubuntu-server-done"
    Press "Back"
    [void](Find "Restart media-server")
    Shot "6-ubuntu-server"
    Press "Open Apps"             # an app of the server: off, and on again
    Press "Stop jellyfin"
    [void](Find "Start jellyfin" 40)
    Shot "6-ubuntu-server-apps"
    Press "Start jellyfin"
    [void](Find "Stop jellyfin" 40)
    Press "Back"
    Press "Open Mounted Shares"
    Press "Mount a Share"
    Choose "Share" "{DOWN}{ENTER}"       # the first one that it does not have yet
    Shot "6-ubuntu-server-pick"
    Press "Mount"
    [void](Find "Mount a Share" 40)
    Reach "/mnt/backup"
    Reach "Mount a Share"
    Press "Mount a Share"
    Choose "Share" "{DOWN 14}{ENTER}"   # the last one: to type it
    Fill "NAS" "truenas.home.arpa"
    Fill "Path on the NAS" "/mnt/tank/photos"
    Fill "Name on the Server" "photos"
    Press "Mount"
    [void](Find "Mount a Share" 40)
    Reach "/mnt/photos"
    Shot "6-ubuntu-server-share"
    Reach "Open /mnt/old-nas"
    Press "Open /mnt/old-nas"
    Shot "6-ubuntu-server-change"
    Press "Remove /mnt/old-nas"   # Crawlspace did not add it, so the question says that
    [void](Find "Take /mnt/old-nas off this server? Crawlspace did not add it.")
    Shot "6-ubuntu-server-remove"
    Press "Remove"
    Gone "Open /mnt/old-nas"
    Reach "Add Again /mnt/old-nas"   # it stays in the list of what the server had
    Shot "6-ubuntu-server-had"
    Press "Overview"
    Reach "Open Old Shares"
    Press "Open Old Shares"       # another one instead, from the page for all servers
    Choose "Instead of 192.168.1.9:/volume1/video" "{DOWN 3}{ENTER}"
    Shot "6-old-shares"
    Press "Apply to All Servers"
    [void](Find "Done" 40)
    Shot "6-old-shares-done"
    Press "Back"
    Press "Machines"
    Press "Open media-server"
    Press "Open Mounted Shares"
    Reach "Open /mnt/old-nas"
    Press "Open /mnt/old-nas"
    Reach "Force Remove /mnt/old-nas"
    Press "Force Remove /mnt/old-nas"
    Shot "6-ubuntu-server-force"
    Press "Force Remove"
    Gone "Open /mnt/old-nas"
    Press "Back"
    Press "Open Ubuntu 24.04.3 LTS"
    Shot "6-ubuntu-server-page"
    Press "Upgrade media-server"
    Press "Upgrade"               # asked once more
    Gone "Upgrade media-server"
    [void](Find "Open Last Upgrade")
    Reach "Open Package Sources"
    Press "Open Package Sources"
    Press "Turn On packages.example.com/apt"
    Gone "Turn On packages.example.com/apt"
    Shot "6-ubuntu-server-sources"
  }
  Part "shares" {
    Press "Shares"
    Shot "6-shares"
    Press "Open archive"
    Press "SMB for archive"       # the switch only plans it
    Reach "Share It by SMB"           # at the top of the page
    Press "Save"
    [void](Find "archive is changed." 40)
    Press "OK"
    Press "Open videos"           # open to the whole network until now
    Reach "Open NFS Options"
    Press "Open NFS Options"
    Choose "Who Can Connect" "{UP}{ENTER}"
    Shot "6-shares-closing"
    Press "Back"
    Reach "Remove an NFS Share"           # at the top of the page
    Press "Cancel"
    Press "Open videos"
    Press "NFS for videos"        # off: the server lets go of it first
    Reach "Take It Off media-server"           # at the top of the page
    Shot "6-shares-open"
    Press "Save"
    [void](Find "videos is changed." 60)
    Press "OK"
    Press "Open videos"
    Press "NFS for videos"
    [void](Find "None yet, so no server can open it. Press Add to mount it on one, or pick it on the page of a server.")
    [void](Find "No server can use it until you add one")
    Press "Cancel"                # forgets the switch
    Scroll "Crawlspace" -40 264
    Press "Open backup"
    [void](Find "NFS Shares Found")
    Press "Take Over the NFS Shares of backup"
    Reach "Let the Servers Read and Change All the Files"           # at the top of the page
    Shot "6-shares-take-over"
    Press "Save"
    [void](Find "backup is changed." 40)
    Press "OK"
    Scroll "Crawlspace" 40 264
    Press "Open audio"            # who gets in is added
    Press "Add People"
    Press "sam"
    Shot "6-shares-add"
    Press "Add People"
    [void](Find "sam in audio")
    Press "Save"
    [void](Find "audio is changed." 40)
    Press "OK"
  }
  Part "several-shares" {
    Press "Shares"
    Press "Select"
    Press "audio"
    Press "photos"
    Press "Change Selected"
    [void](Find "SMB for 2 Datasets")
    Shot "6-shares-several"
    Press "Back"
    Press "Select"                # all of one TrueNAS, and people for all of them
    Press "All of truenas.home.arpa"
    Press "All of truenas.home.arpa"       # and none again
    [void](Find "Pick the datasets that you want to change together.")
    Press "archive"
    Press "audio"
    Press "Reset Permissions Selected"
    [void](Find "Nobody can open archive from Windows then. Press Add to let somebody in.")
    Press "Add People"
    Press "alex"
    Press "Add People"
    [void](Find "alex in 2 Datasets")
    Gone "Nobody can open archive from Windows then. Press Add to let somebody in."
    Shot "6-shares-reset-several"
    Press "Reset the Permissions of 2 Datasets"
    [void](Find "The permissions of archive and audio are reset. alex can read them. A snapshot from before is on the TrueNAS." 40)
    Press "OK"
    Press "Open archive"
    [void](Find "alex in archive")
    Press "Back"
    Press "Open apps"             # nobody yet: the same as before with one click
    Press "Use the Access of Your Last Reset"
    [void](Find "alex in apps")
    Press "Cancel"
    Press "Open archive"
    Reach "Open Reset Permissions"
    Press "Open Reset Permissions"
    Shot "6-shares-reset"
    Press "Reset the Permissions of archive"
    [void](Find "The permissions of archive are reset. alex can read it. A snapshot from before is on the TrueNAS." 40)
    Press "OK"
  }
  Part "dataset-backup" {
    Press "Shares"
    Scroll "Crawlspace" 40 264
    Press "Set Up SSH to truenas.home.arpa"
    [void](Find "Open SSH to truenas.home.arpa")
    Press "OK"
    Press "Open photos"
    Press "Open Backup"
    [void](Find "The dataset has 640 GB, and only 615 GB are free there.")
    Press "Cancel"                # back to the dataset
    Press "Back"
    Scroll "Crawlspace" 40 264
    Press "Open audio"
    Press "Open Backup"
    Choose "Every Night At" "{DOWN}{ENTER}"
    Shot "6-backup-start"
    Press "Start the Backup"
    [void](Find "audio is being copied to truenas-2.home.arpa now, and each night at 03:00 from now on. The first time takes a while.")
    Press "OK"
    Scroll "Crawlspace" -40 264
    Shot "6-backup-copies"
    Press "Open truenas-archive"
    Shot "6-backup-copy"
    Scroll "Crawlspace" -40 264
    Press "Stop Backing Up"       # asks once more
    Press "Stop"
    [void](Find "truenas-archive is not renewed any more. It stays as it is.")
    Press "OK"
    Scroll "Crawlspace" -40 264
    Press "Open truenas-archive"
    Press "Use This Copy"
    Press "Use"
    [void](Find "archive is a dataset like the others now. Open it here to share it.")
    Press "OK"
    Scroll "Crawlspace" 40 264
    Press "Add a Dataset on truenas.home.arpa"
    Fill "Name of the Dataset" "music"
    Press "Create the Dataset"
    [void](Find "Open music")
  }
  Part "people" {
    Press "Users and Groups"
    Press "Add a Person"
    Fill "User Name" "kim"
    Press "Add to a Group"
    Press "guests"
    Press "Add to Groups"
    Press "Add the Person"
    [void](Find "Type a password for signing in from Windows.")
    Fill "Password of the Person" "a made-up password"
    Press "Add the Person"
    [void](Find "kim is added.")
    Press "OK"
    [void](Find "Open kim")
    Press "Add a Group"
    Fill "Name of the Group" "readers"
    Press "Add People"
    Press "kim"
    Press "Add People"
    Press "Add the Group"
    [void](Find "The group readers is added.")
    Press "OK"
    Shot "6-people"
    Press "Open sam"              # missing on the second TrueNAS
    Fill "Password of the Person" "another one"
    Shot "6-people-missing"
    Press "Save the Person"
    [void](Find "sam is changed.")
    Press "OK"
    Press "Open readers"
    Shot "6-people-group"
    Reach "Delete the group readers"
    Press "Delete the group readers"   # asks once more
    Press "Delete"
    [void](Find "The group readers is deleted.")
    Press "OK"
    Press "Open Numbers of Deleted Accounts"
    Shot "6-people-numbers"
    Press "Free 5000"
    [void](Find "None Left")
    Press "Back"
  }
  Part "new-machine" {
    Press "Machines"
    Press "Add a Machine on Attic"
    Start-Sleep 1
    Shot "8-new-machine"
    Press "Add the Machine"       # nothing filled in yet: says what is missing
    Shot "8-new-machine-empty"
    Fill "Name" "photos"
    Fill "VM Number" "101"
    [void](Find "The VM number 101 is taken already.")
    Fill "VM Number" "150"
    [void](Find "150 is free.")
    Scroll "Crawlspace" -3 264
    Press "Runs on Processors"
    Scroll "Crawlspace" -2 264
    Press "Processor 4"
    Press "Processor 5"
    Shot "8-new-machine-filled"
    Scroll "Crawlspace" -40 264
    Choose "App" "{DOWN 2}{ENTER}"
    Scroll "Crawlspace" -40 264
    Fill "NAS" "truenas.home.arpa"
    Fill "Path on the NAS" "/mnt/tank/videos"
    Fill "Name on the Server" "videos"
    Press "Add Share"
    [void](Find "Share videos")
    Shot "8-new-machine-share"
    Press "Add the Machine"
    Start-Sleep 1
    Shot "9-making"
    [void](Find "vm-photos-1 Is Ready" 90)
    [void](Find "Open Jellyfin")
    Shot "9-made"
    Press "Close"
    Reach "Open vm-photos-1"      # in the list
    Shot "9-list"
  }
  Part "delete-machine" {
    Press "Machines"
    Scroll "Crawlspace" 40 264
    Press "Delete test-old"
    Press "Delete"
    [void](Find "test-old and its disks are deleted.")
    Press "OK"
    Reach "Open Remote Desktop to desk"
    Press "Open Remote Desktop to desk"      # the demo's Windows does not answer
    [void](Find "Remote Desktop does not answer at desk.home.arpa. Turn it on in that Windows: Settings > System > Remote Desktop. Windows Home does not have it.")
    Shot "9-remote-desktop"
    Press "OK"
    Reach "Open test-bench"
    Press "Open test-bench"
    Scroll "Crawlspace" -40 264
    Press "Delete test-bench"
    Fill "Name to Confirm" "test-bench"
    Shot "9-remove"
    Press "Delete for Good"
    [void](Find "test-bench and its disks are deleted.")
    Shot "9-removed"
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
