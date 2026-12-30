# Crawlspace

A Windows tray app that looks after the virtual machines on your Proxmox servers and the Ubuntu servers in them. It talks only to your own servers: no cloud, no telemetry.

**Work in progress.** There is no release yet. What works now:

- See the machines of one or more Proxmox servers, and start, shut down, restart or force them to stop
- Open an SSH session in PowerShell with one click
- Create an SSH key for the PC and put it on a server
- Light and dark, and 15 icons with matching colors

Planned next: creating Ubuntu machines, updates and mounted shares, TrueNAS shares, and TrueNAS users and groups.

## Try it

Every build on the [Actions page](https://github.com/bakedleo/Crawlspace/actions) has a file named Crawlspace with the program in it. `crawlspace.exe --demo` shows it with made-up servers and saves nothing.

To use it with your servers, open Connections and press Copy Command. The command makes a Proxmox user and a token with only the rights the app needs. It is written for Proxmox VE 9.

## How it keeps secrets

- The token is encrypted for your Windows account, and never written to the log.
- A server's certificate is remembered at first contact. If it changes, the app stops and says so.
- The app never sees the password of a server. When it puts a key there, you type the password into `ssh` itself.

## Build

Rust on Windows: `cargo build --release`. The core and the Proxmox connection also build and test on Linux: `cargo test --lib`.

`cargo run --release --example pictures -- pictures` draws every window into picture files, without a screen.

## License

[MIT](LICENSE). The windows are drawn with [Slint](https://slint.dev), under its royalty-free license.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg)](https://slint.dev)
