# Crawlspace

A Windows tray app that looks after the virtual machines on your Proxmox servers and the Ubuntu servers in them. It talks only to your own servers and, for updates, to GitHub: no cloud, no telemetry.

**Work in progress.** There is no release yet. What works now:

- See the machines of one or more Proxmox servers, and start, shut down, restart or force them to stop
- Open an SSH session in PowerShell with one click
- Share the datasets of a TrueNAS (25.04 or later) by SMB and NFS, and mount them on the Ubuntu servers you pick
- Look after the users and groups of the TrueNAS, and what each person and group may do in a dataset
- Set up SSH on the TrueNAS and open it with one click
- Open Remote Desktop to a Windows machine with one click
- Create an SSH key for the PC and put it on a server, where your user can then also use sudo without a password
- Create a machine: pick its disk, memory, processors and the ones it runs on. Ubuntu gets your user, your key and the same standard setup every time; other systems start from an installer on the server
- Light and dark, and 15 icons with matching colors

## Try it

Every build on the [Actions page](https://github.com/bakedleo/Crawlspace/actions) has an installer in it. It is not signed; those of the releases will be. It installs for your Windows account, without administrator rights, and keeps the settings of a copy you used before. `Crawlspace.exe --demo` shows the app with made-up servers and saves nothing.

To use it with your servers, open Connections and press Copy Command. The command makes a Proxmox user and a token with only the rights the app needs. It is written for Proxmox VE 9. A cluster needs the command and the connection only once: the app shows the machines of all its hosts, and goes on through another host when the connected one is off. After an update of the app, run it again if the app says that a right is missing.

Creating Ubuntu machines also needs a storage that may hold system images: on the Proxmox web page, Datacenter > Storage, edit `local` and add Import to its content.

## How it keeps secrets

- The token is encrypted for your Windows account, and never written to the log.
- Processor affinity is the one thing Proxmox lets only root change. The command therefore also adds an SSH key of the app to the server, which can start one small script that sets affinity and nothing else. The key's file is in `%AppData%\Crawlspace`.
- Crawlspace connects by DNS name and never by IP address. It makes the DNS name from the machine's name in Proxmox, by the pattern on the General page, and checks that the name leads to the machine. You can type another name for each machine.
- UniFi is optional. With a local admin of the gateway, Crawlspace reserves the address of a new machine and adds its DNS name. This uses the API of UniFi's own web page, which Ubiquiti does not support for others. The app adds entries, and never changes one that somebody filled in. It deletes one only together with its machine, found by the MAC address, or when you pick it in the list of entries that are left over. With Set IP and DNS Name you change the entry of a machine that exists. A name that another device has is only moved after you say yes. The password is encrypted for your Windows account.
- You can import a private key of your own. It is kept in your `.ssh` folder under a new name, readable only by your Windows account, and nothing that is there is overwritten. With a passphrase it is kept without it, because Crawlspace signs in by itself.
- Copy Private Key keeps the key out of the clipboard history and the cloud clipboard, and takes it out of the clipboard after a minute.
- A server's certificate is remembered at first contact. If it changes, the app stops and says so.
- Your TrueNAS password is used once, to make an API key on the TrueNAS. Crawlspace keeps only the key, encrypted for your Windows account, and deletes it on the TrueNAS when you remove the connection.
- An NFS share gets two entries when some servers may change files and the others only read: one for the network, and one for those servers by their DNS names. TrueNAS looks up these names when a share changes.
- Remote Desktop is Windows' own program. It asks for the password and can remember it; Crawlspace never sees it.
- The app never sees the password of a server. When it puts a key there, you type the password into `ssh` and `sudo` themselves.

## Build

Rust on Windows: `cargo build --release`. The core and the Proxmox connection also build and test on Linux: `cargo test --lib`.

`cargo run --release --example pictures -- pictures` draws every window into picture files, without a screen.

`tools/release.ps1` makes the installer and the files for updates (Inno Setup 6.6 or later), signs them and puts them on GitHub. With `-Unsigned` it only packs what is built.

## License

[MIT](LICENSE). The windows are drawn with [Slint](https://slint.dev), under its royalty-free license.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg)](https://slint.dev)
