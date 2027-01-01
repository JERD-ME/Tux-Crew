# Tux Crew 1.5.0

Check-ups, cleanup, updates and hardware controls for Linux desktops, in one window and one file, without an installation. It shows what will happen and asks before it deletes, removes or installs anything.

**Which file?** `Tux_Crew-x86_64.AppImage` for Intel and AMD, which is nearly every PC. `Tux_Crew-aarch64.AppImage` for 64-bit ARM, such as a Raspberry Pi 4 or 5. Allow it to run (`chmod +x`), then double-click it.

**Finding and fixing trouble**
- **Check-up:** how the PC is doing, one line for each area, and the steps that would help: updates, unused packages, old kernels, caches, logs, SSD trim and more. With [Topgrade](https://github.com/topgrade-rs/topgrade) installed, one box updates developer tools and extensions of editors too.
- **What's wrong?** You choose the trouble, such as "The PC is slow", "No sound", "Videos don't play" or "It doesn't sleep, or wakes up by itself". The app runs the checks that can explain it and offers the repair. It also installs missing video codecs, from RPM Fusion on Fedora and from Packman on openSUSE.
- **Repairs** for the panel, sound, network, boot image, NVIDIA driver and Flatpak apps.
- **Secure Boot:** shows whether the PC trusts the NVIDIA driver before the screen stays black, signs the driver, and registers the key. You agree to that on a blue screen at the next start.
- **Undo an update**, all of it or one package. **Restore points** on btrfs, and the way back with the whole system on disks that are set up like Fedora's installer does it.
- **Crashes and logs**, with facts and guesses kept apart, and a **help report** for a forum, which takes out names, addresses and serial numbers as far as it finds them. Read it before you share it.

**Cleanup**
- **Privacy:** histories, browser data, caches, logs, the clipboard, and what photos tell about you. What can't be brought back is kept apart, and nothing is ticked for you.
- **Files:** the largest files as a list or as a map, duplicates, old installers, broken links, containers (Docker, Podman, Distrobox) and what build tools leave behind.
- **Apps & Sources:** removes packages, Flatpak and Snap apps with their leftovers, goes back to older versions, holds updates and sets permissions. Finds and installs new Flatpak and Snap apps, and says before who made one, how large it is and, for Flatpak, what it can reach. Shows where software comes from, and turns single sources off or removes them.
- **Sandboxes:** starts a downloaded AppImage or program without access to your files, with Bubblewrap. You choose for each one what it may reach.
- **Move to a new PC:** saves a list of your apps and sources, and installs there what is missing.

**Security**
- **Security dashboard:** all that protects the PC in one place, from viruses to firmware, and what nothing looks after. It never says that a PC is safe, because no program can know that.
- **Virus scan** with ClamAV, also of files at the moment they are opened, a check of downloads against their checksum or signature, and what SELinux or AppArmor **blocked**, with the smallest cure that helps.
- **Windows for the security tools that you have:** fail2ban and CrowdSec (blocked addresses), OpenSnitch (which program may go online), Suricata (attacks in the network), USBGuard (which USB devices may work), AIDE (which system files have changed), the audit log of the kernel and Lynis (an audit of the settings).
- **Known security holes** of the programs on this PC, and how well its **firmware** is protected, with fwupd.
- **Firewall:** the page finds out whether firewalld, ufw, nftables or iptables is in charge and has the controls that fit. A change to nftables or iptables goes back by itself after 30 seconds unless you confirm it.
- **Accounts**, administrators, SSH keys and sign-ins. **Leaked passwords:** only 5 characters of a checksum leave the PC.
- **Browser extensions**, app permissions, and what uses the camera and the microphone.
- **Never-touch list:** folders, apps and browsers that no step ever deletes.

**Watching the PC**
- **Task Manager:** graphs for each part of the PC, swap space included, all programs and services with their real names, up to four readings a second, close, force stop and restart. **Network use** counts what each program sends and receives.
- **System info:** every part in detail with live sensors, everything that `nvidia-smi` says, how the PC starts, and **health over time**.
- **Alerts** for a full disk, a failing drive, heat, and a virus in a file that is opened. Off until you turn them on.

**Setting up**
- **Gaming:** the installed games of Steam. Changes the launch options and the compatibility tool of one, several or all of them at once. "Undo the last change…" brings the old ones back. Next to each game is its page on ProtonDB, and its rating from there if you turn that on.
- **Lutris, Heroic and Bottles:** their games too, with the version of Wine or Proton, options, MangoHud and GameMode of the ticked ones, and variables in Lutris and Heroic.
- **Controllers:** a test of buttons and sticks, a check for drift, batteries, and the rights that Steam Input and some games need.
- **Performance:** records with MangoHud how long each frame of a game takes, and compares two recordings, such as with two versions of Proton.
- **gamescope** for one, several or all games: size, limit for the frames, scaling with FSR or NIS, HDR, variable refresh rate and every other option. The app compares their names with what the version on your PC knows, because gamescope doesn't start a game with an option that it doesn't know.
- **Compatibility tools** in one menu, for Steam, Lutris, Heroic and Bottles: GE-Proton, SteamTinkerLaunch, Proton-Tkg, Luxtorpeda, Boxtron, Roberta, NorthstarProton, Steam-Play-None, Wine-GE, Lutris-Wine, Kron4ek's Vanilla Wine-Builds, DXVK, DXVK async and VKD3D. Some of them aren't developed any more, and the page says which.
- **Winetricks & Protontricks:** installs parts of Windows that a game or program needs, such as Visual C++, .NET or DirectX, into the data of a Steam game or of Wine. Also sets which DLL a mod uses, and opens Wine's settings, its registry and programs for Windows.
- **SteamTinkerLaunch:** all of its settings for each game in one list with a search: the version of Proton, GameMode, MangoHud, ReShade, Special K, and mods with Vortex or Mod Organizer 2.
- **Game saves:** copies them to another drive, one file for each game, and brings them back. **Leftover game data** shows what removed games have left, and never ticks what can hold your saves.
- **Memory & limits** for games: how early memory moves to swap (swappiness), and how many files can be watched (inotify). **Kernel settings:** what sysctl shows, and a way back for nearly every change. The question says where there is none.
- **Startup**, timers and default apps. **Power** profiles, batteries and TLP. **Sleep:** when the PC slept, what woke it the last time, and which devices may do that.
- **Drives:** mounting, self-tests, encryption (LUKS 2) and its passwords, and rescuing the data of a failing drive with ddrescue. **At each start** adds drives to fstab, and tries each line out before it stays. **RAID** with mdadm. **Server drives** with iSCSI. **VeraCrypt** opens, makes and closes encrypted volumes in files and on drives, hidden ones too, with the command line version of VeraCrypt.
- **Recover files:** deleted files with PhotoRec, and lost partitions with TestDisk. What is found never goes onto the drive it comes from, and a partition is only put back when you ask for it.
- **Write a USB stick** with the image of a Linux system, and compare it afterwards. Built-in drives are never offered.
- **Connections:** Wi-Fi, VPN, encrypted DNS, VLANs, bonding, a network check, Bluetooth and printers. **Devices & ports:** who is in the network and which ports are open, with nmap, and single ports, with ncat. **Mobile modem:** the internet, text messages and the PIN of the SIM. **Date & Time.**

**On time**
- **Schedule:** the steps you choose, daily, weekly or monthly, with one menu at the top for all of them. Off until you turn it on. **Profiles** run a set of steps under one name.
- **Backups** with rsync or rclone, to another drive, another computer or a cloud storage. **Encrypted backups** with restic keep versions, and the app tries out whether files really come back from them. **History** of every run.

**The app itself**
- **The live output reads like a terminal:** the commands that the app runs, the way you would type them, and below them what came back. What repeats all the time or is private is left out. Everything there can be selected and copied.
- It takes the colors, light or dark, and the fonts of the theme that you have set on your desktop.
- It updates itself from Settings after you said yes. No telemetry, no account.
- English, German, Spanish, French and Brazilian Portuguese. A program made the translations.
- Settings has a list of [all tools that it uses](https://github.com/JERD-ME/Tux-Crew/blob/main/docs/tools.md), each with a link to its makers.
- It needs no FUSE. Written in Rust, free software under the GPL, version 3 or later.

**Good to know**
- Make a backup of what you can't lose before you use it. What is deleted is gone.
- Encryption, a new volume of VeraCrypt on a drive, a new RAID, a drive that is added to one, a USB stick and a rescued copy onto another drive erase whole drives. You are asked twice. This app can't encrypt the drive that the system runs from. That is best chosen when Linux is installed.
- It was tested mostly by automatic tests and in copies of 14 distros, not on many real PCs. The file for ARM ran only in an emulator, the page Gaming only with made-up files of Steam, Lutris, Heroic and Bottles and not with a real game, no real USB stick was written yet, and RAID, encryption, VeraCrypt, rescue, recovering files, sleep, iSCSI, VLANs and bonds ran in emulated PCs. The security tools, encrypted backups and sandboxes ran with the real programs, but in copies of systems and emulated PCs, and with made-up attacks. Mobile modems and signing a driver for Secure Boot were only tried with made-up ones. [What was tested and what wasn't](https://github.com/JERD-ME/Tux-Crew/blob/main/docs/manual.md#what-was-tested)
- It runs on 64-bit systems with glibc 2.28 or newer. [Where it runs](https://github.com/JERD-ME/Tux-Crew/blob/main/README.md#where-it-runs)
