# Crawlspace

A Windows tray app that looks after the virtual machines on your Proxmox servers, the Ubuntu servers in them, and the shares of your TrueNAS. It talks only to your own servers and, for updates, to GitHub: no cloud, no telemetry.

**Work in progress.** There is no release yet. What works now:

**Overview**

- The first page lists problems, and leads to where each is solved: disks with errors, full disks, apps that failed, failed backups, lost shares. Dismiss one, and it stays visible on the page of its server only
- What runs now, how busy each Proxmox host is and how full each pool. Activity lists what Crawlspace did, and can be cleared
- Search (Ctrl+F) finds machines, apps, datasets, users and settings from every page

**Machines**

- One list of all machines with their state and updates, and one page for each: power, SSH, apps, updates, shares, network, snapshots and backups. Pick several to update, start, restart or shut down together
- See the machines of one or more Proxmox servers or clusters, and start, shut down, restart or force them to stop, also from the notification area
- Create a machine: pick its disk, memory, processors and the ones it runs on. Ubuntu gets your user, your key and the same standard setup every time; other systems start from an installer on the server, and Windows gets the Secure Boot and TPM that version 11 asks for
- Install an app with a new Ubuntu machine, in Docker: Jellyfin, Sonarr, Radarr, Prowlarr, Lidarr, SABnzbd, Uptime Kuma, or Docker alone
- Change the processors, memory and disks of a machine, its number, and the host that it runs on
- Take snapshots and go back to them, and back up a machine now or each night to a storage for backups
- See all backups on one page, of machines and of datasets: when the last one was, what runs now and how far it is. Stop one that runs
- One time and one number of days for all snapshots and backups: snapshots at that time, backups of datasets 15 minutes later, those of machines 30 minutes later
- Renew old Secure Boot certificates
- Install the updates of a Proxmox host
- Set the IP address and DNS name of a machine in UniFi, and delete a machine with its entry there
- Open SSH in PowerShell, or Remote Desktop for Windows machines, with one click

**Lists**

- All lists are tables that work alike: a click opens the row, a column heading sorts, the chips above show only some, and check boxes pick several to change together. Each list keeps how you sort and group it. Rows stay where they are while you work with them, also when their state changes

**Ubuntu servers**, on the same pages

- See what each server lacks of your standard setup, its updates and its mounts, and put that right
- Start, stop and restart the programs you installed on a server and its Docker containers. The services that come with Ubuntu are left out
- See the apps and Docker containers of all your Ubuntu servers on one page, and start, stop or restart one or several of them there
- See the log of an app, open its web page, and update its image, with the old one coming back if the new one does not start
- Update all servers each week by themselves, one after another. Crawlspace has to run at that time
- Follow updates while they run, and see afterwards what they changed
- Upgrade to the next LTS release, after a snapshot. Package sources such as Docker's, which Ubuntu turns off for it, are turned on again for the new release, and programs that the upgrade removed are installed again
- Mount, change and remove NFS shares
- Create or import an SSH key and put it on a server, where your user can then also use sudo without a password

**TrueNAS** (25.04 or later)

- Share datasets by SMB and NFS, pick which servers may read or change each one, and mount it on them in the same step. NFS shares that are there already can be taken over
- Keep people and groups the same on all your TrueNAS servers, and pick what each may do in a dataset
- See on each page only who or what has access, and add others. Change, back up or reset several datasets at once
- See the health of pools and drives, and the alerts of the TrueNAS
- Take a snapshot of a dataset each night, also without a backup. Open snapshots in File Explorer, and delete them. Snapshots that Crawlspace takes before it changes permissions go after 30 days
- Make and delete datasets
- Reset permissions that are a mess, after a snapshot
- Back up a dataset each night to another TrueNAS, with its snapshots. Pause a backup, resume it, or end it: the copy stays, and can resume later or become a normal dataset
- See the last scrub of each pool, start one, and plan one for all pools each month

**Warnings**

- The space of each pool in the notification area, and a message when a pool, a disk or a storage gets full, a server loses a share, a backup fails, a disk has errors, an app fails or a Proxmox host goes off. Each leads to the page where it is solved

**Settings**

- Save them to a file and load them on another PC. Tokens, passwords and keys are left out

## Try it

Every build on the [Actions page](https://github.com/bakedleo/Crawlspace/actions) has an installer in it. It is not signed; those of the releases will be. It installs for your Windows account, without administrator rights, and keeps the settings of a copy you used before. `Crawlspace.exe --demo` shows the app with made-up servers and saves nothing.

To use it with your servers, open Settings > Connections and press Copy Command. The command makes a Proxmox user and a token with only the rights the app needs. It is written for Proxmox VE 9. Press Add Host for one Proxmox host on its own, or Add Cluster for hosts that are joined in a cluster. A cluster needs the command and the connection only once: the app shows the machines of all its hosts. Put the hosts in order of preference there. The app uses the first one that answers, and goes back to one higher up when that is on again. After an update of the app, run it again if the app says that a right is missing.

Creating Ubuntu machines also needs a storage that may hold system images: on the Proxmox web page, Datacenter > Storage, edit `local` and add Import to its content.

## How it keeps secrets

- The token is encrypted for your Windows account, and never written to the log.
- Processor affinity, a nightly backup and the updates of the host are things that Proxmox lets only root change. The command therefore also adds an SSH key of the app to the server, which can start one small script and nothing else. The script sets affinity, plans the nightly backup of a machine, stops a backup, unlocks a machine that a stopped backup has left locked, and lists and installs the updates of the host. The key's file is in `%AppData%\Crawlspace`.
- Crawlspace connects by DNS name and never by IP address. It makes the DNS name from the machine's name in Proxmox, by the pattern under Settings > New Machines, and checks that the name leads to the machine. You can type another name for each machine, on its tab Manage, under DNS and Address.
- UniFi is optional. With a local admin of the gateway, Crawlspace reserves the address of a new machine and adds its DNS name. This uses the API of UniFi's own web page, which Ubiquiti does not support for others. The app adds entries, and never changes one that somebody filled in. It deletes one only together with its machine, found by the MAC address, or when you pick it in the list of entries that are left over. Under DNS and Address, on the tab Manage of a machine, you change the entry of a machine that exists. A name that another device has is only moved after you say yes. The password is encrypted for your Windows account.
- You can import a private key of your own. It is kept in your `.ssh` folder under a new name, readable only by your Windows account, and nothing that is there is overwritten. With a passphrase it is kept without it, because Crawlspace signs in by itself.
- Copy Private Key keeps the key out of the clipboard history and the cloud clipboard, and takes it out of the clipboard after a minute.
- A server's certificate is remembered at first contact. If it changes, the app stops and says so.
- Your TrueNAS password is used once, to make an API key on the TrueNAS. Crawlspace keeps only the key, encrypted for your Windows account, and deletes it on the TrueNAS when you remove the connection.
- Only the servers that you pick can connect to an NFS share, by their DNS names. TrueNAS looks up these names when a share changes. A dataset gets two shares when some servers may change files and others only read. You can open one to a whole network instead.
- For a backup, the TrueNAS with the copy signs in to the other one by SSH, with a key that is made there and stays there. It signs in as the user that Crawlspace uses, who may then run `zfs`, and nothing else, with sudo and no password. The backups go on without this PC. TrueNAS can’t stop a copy that runs, so for a stop Crawlspace makes a cron job that is turned off, starts it once to end the SSH connection of that copy until TrueNAS stops trying again, and deletes it again. A paused backup keeps its tasks, turned off. A dataset has one snapshot task each night, and its backup replicates those snapshots.
- Remote Desktop is Windows' own program. It asks for the password and can remember it; Crawlspace never sees it.
- The app never sees the password of a server. When it puts a key there, you type the password into `ssh` and `sudo` themselves.

## Build

Rust on Windows: `cargo build --release`. The core and the connections to the servers also build and test on Linux: `cargo test --lib`.

`cargo run --release --example pictures -- pictures` draws every page into picture files, without a screen, and clicks through the actions of `examples/pictures/pages.txt`.

`tools/release.ps1` makes the installer and the files for updates (Inno Setup 6.6 or later), signs them and puts them on GitHub. With `-Unsigned` it only packs what is built.

## License

[MIT](LICENSE). The windows are drawn with [Slint](https://slint.dev), under its royalty-free license.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg)](https://slint.dev)
