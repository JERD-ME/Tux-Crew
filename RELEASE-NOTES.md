# Tux Crew 1.0

The first release. Check-ups, cleanup, updates and hardware controls for Linux desktops, in one window and one file, without an installation. It shows what will happen and asks before it deletes, removes or installs anything.

**Which file?** `Tux_Crew-x86_64.AppImage` for Intel and AMD, which is nearly every PC. `Tux_Crew-aarch64.AppImage` for 64-bit ARM, such as a Raspberry Pi 4 or 5. Allow it to run (`chmod +x`), then double-click it.

**Finding and fixing trouble**
- **Check-up:** how the PC is doing, one line for each area, and the steps that would help: updates, unused packages, old kernels, caches, logs, SSD trim and more. With [Topgrade](https://github.com/topgrade-rs/topgrade) installed, one box updates developer tools and extensions of editors too.
- **What's wrong?** You choose the trouble, such as "The PC is slow" or "No sound". The app runs the checks that can explain it and offers the repair.
- **Repairs** for the panel, sound, network, boot image, NVIDIA driver and Flatpak apps.
- **Undo an update**, all of it or one package. **Restore points** on btrfs, and the way back with the whole system on disks that are set up like Fedora's installer does it.
- **Crashes and logs**, with facts and guesses kept apart, and a **help report** for a forum without names, addresses and serial numbers.

**Cleanup**
- **Privacy:** histories, browser data, caches, logs, the clipboard, and what photos tell about you. What can't be brought back is kept apart, and nothing is ticked for you.
- **Files:** the largest files as a list or as a map, duplicates, old installers, broken links, containers (Docker, Podman, Distrobox) and what build tools leave behind.
- **Apps:** removes packages, Flatpak and Snap apps with their leftovers, goes back to older versions, holds updates and sets permissions.

**Security**
- **Security check**, **virus scan** with ClamAV, and what SELinux or AppArmor **blocked**, with the smallest cure that helps.
- **Firewall:** the page finds out whether firewalld, ufw, nftables or iptables is in charge and has the controls that fit. A change to nftables or iptables goes back by itself after 30 seconds unless you confirm it.
- **Accounts**, administrators, SSH keys and sign-ins. **Leaked passwords:** only 5 characters of a checksum leave the PC.
- **Software sources**, **browser extensions**, app permissions, and what uses the camera and the microphone.
- **Never-touch list:** folders, apps and browsers that no step ever deletes.

**Watching the PC**
- **Task Manager:** graphs for each part of the PC, all programs and services with their real names, up to four readings a second, close, force stop and restart.
- **System info:** every part in detail with live sensors, everything that `nvidia-smi` says, how the PC starts, and **health over time**.
- **Alerts** for a full disk, a failing drive and heat. Off until you turn them on.

**Setting up**
- **Gaming:** the installed games of Steam. Changes the launch options and the Proton version of one, several or all of them at once, and gets the latest GE-Proton from GitHub. "Undo the last change…" brings the old ones back.
- **Startup**, timers and default apps. **Power** profiles, batteries and TLP. **Drives** and their self-tests.
- **Connections:** Wi-Fi, VPN, encrypted DNS, a network check, Bluetooth and printers. **Date and time.**

**On time**
- **Schedule:** the steps you choose, daily, weekly or monthly. Off until you turn it on. **Profiles** run a set of steps under one name.
- **Backups** with rsync or rclone, to another drive, another computer or a cloud storage. **History** of every run.

**The app itself**
- **The live output reads like a terminal:** every command that the app runs, the way you would type it, and below it what came back. Everything there can be selected and copied.
- A retro look in eight screen colors. With it turned off, the app takes the colors and fonts of the theme that you have set.
- It updates itself from Settings after you said yes. No telemetry, no account.
- English, German, Spanish, French and Brazilian Portuguese. A program made the translations.
- It needs no FUSE. Written in Rust, free software under the GPL, version 3 or later.

**Good to know**
- Make a backup of what you can't lose before you use it. What is deleted is gone.
- It was tested almost only by automatic tests and in copies of 14 distros, not on many real PCs. The file for ARM ran only in an emulator, and the page Gaming only with made-up files of Steam. [What was tested and what wasn't](docs/manual.md#what-was-tested)
- It runs on 64-bit systems with glibc 2.28 or newer. [Where it runs](README.md#where-it-runs)
