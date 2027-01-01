# Tux Crew

Check-ups, cleanup, updates and hardware controls for Linux desktops. One window, one file, no installation.

![The Check-up page: results on top, steps to tick below](docs/pictures/check-up.png)

It looks at your PC, tells you what it found, and offers steps with a tick box each. Before it deletes, removes or installs anything, it shows what will happen and asks `y` or `n`. Simple switches, such as the ones for apps that start by themselves, work at once and can be switched back. The live output shows the commands it runs and what came back, like a terminal, and you can copy all of it.

**This is version 1.5.0.** [Release notes](RELEASE-NOTES.md)

**Contents:** [Read this first](#read-this-first) · [Start it](#start-it) · [The crew](#the-crew) · [Programs it can use](#programs-it-can-use) · [Your data](#your-data) · [Where it runs](#where-it-runs) · [More](#more) · [License](#license)

## Read this first

**This app deletes files, removes packages and changes system settings.** Make a backup of what you can't lose before you use it.

- **It is new.** It was tested mostly by automatic tests, in copies of the distros listed below and with throwaway data. Only few people have used it on their own PC. The whole source was reviewed, but not by anybody from outside the project. [What was tested and what wasn't](docs/manual.md#what-was-tested)
- **What is deleted is gone.** There is no undo, except for old installers, broken links, duplicates and photos, which go into the Trash. Restore points are for system files. Your own are only in them where `/home` isn't kept apart, and the page says so.
- **Read the list** that you see before each deletion. The app can't know which of your files matter to you.
- **Some steps on the page Drives erase whole drives:** encryption, a new volume of VeraCrypt on a drive, a new RAID or a drive that is added to one, writing a USB stick, and a copy of a failing drive onto another one. The question says what is on the drive, and a second one follows. The drive that the system runs from is never offered. **Recover files** can change the table of partitions of a drive: it puts a lost partition back into it, or the whole table where the drive still has a second copy. It does that only when you ask for it, and after a warning.
- "Permanent loss" on the Privacy page holds things like passwords, bookmarks and settings. Those boxes are never ticked for you, except by a profile that you saved with them, and you are always asked again.
- **The Schedule doesn't ask each time.** What you put on it, deletions included, runs later without showing a list and without a question. You confirm it once, when you save it. Nothing is scheduled until you do that.
- Updates, driver rebuilds and firmware updates can go wrong with any program. This app starts your system's own tools for them and can't repair what those break.
- It comes without any warranty.

## Start it

1. Download the file for your processor and `SHA256SUMS` from [Releases](https://github.com/JERD-ME/Tux-Crew/releases):
   - `Tux_Crew-x86_64.AppImage` for Intel and AMD, which is nearly every desktop PC and laptop
   - `Tux_Crew-aarch64.AppImage` for 64-bit ARM, such as a Raspberry Pi 4 or 5. `uname -m` says `aarch64` there. In the steps below, write this name instead
2. Check the download: `sha256sum -c --ignore-missing SHA256SUMS`
3. Allow it to run: `chmod +x Tux_Crew-x86_64.AppImage`
4. Double-click it, or run `./Tux_Crew-x86_64.AppImage`

Later versions can be put in its place from Settings, with "Check for updates" and "Update now". [How that works](docs/manual.md#updating-the-app)

Start it as yourself, not with `sudo`. Your system's own password window opens when a step needs it, once per session. Settings can add the app to your app menu. It is an AppImage, but it needs no FUSE.

## The crew

Each section of the menu has its own penguin.

| Health | finds out what's wrong, and fixes it |
|---|---|
| **Check-up** | How the PC is doing, one line for each area with a button to the page that knows more: disk space, disk health, failed services, errors, updates, drivers, protection, temperatures, start time, backups, how long your system still gets security updates, and what changed since last time. Then the steps that would help: updates, unused packages, old kernels, caches, old logs, Trash, SSD trim, the power profile and more |
| **Fix something** | **What's wrong?** asks what the trouble is, such as no sound, a slow PC, videos that don't play or a PC that wakes up by itself, looks at what can cause it and leads to the repair, missing video codecs included. **Repairs** restarts the panel, sound or network, rebuilds the boot image or the NVIDIA driver and repairs Flatpak apps. **Help report** writes a text for a forum, and takes private data out as far as it finds it. **Undo an update** brings back the versions from before. **Restore points** on btrfs systems, and the way back to one with the whole system where the disk is set up like Fedora's installer does it. **Secure Boot** shows whether the PC trusts the NVIDIA driver, and helps to sign it and to register the key |
| **Crashes and logs** | Which programs crashed, with facts and guesses kept apart. What the system, its services and the kernel wrote down, by time, importance and words. Both can be deleted |

| Cleanup | makes room, and removes traces |
|---|---|
| **Privacy** | Deletes traces: histories, recent files, browser data, caches, logs, leftover data of removed Flatpak apps. Clears what the clipboard manager remembers. Shows what photos tell about you, such as the place, and takes it out |
| **Files** | The largest files and folders, as a list or as a map of the disk. Files that are there more than once. Old installers in Downloads, and links and menu entries that lead nowhere. What Docker, Podman and Distrobox keep, and what build tools have downloaded and built |
| **Apps & Sources** | All apps from packages, Flatpak and Snap, with the space they take. Removes one and, if you want, what it left in your home folder. Goes back to an older version of a Flatpak or Snap app, holds its updates, and sets what it may do. **Get new apps** finds and installs Flatpak and Snap apps, and says before who made one and how large it is. **Sandboxes** starts a downloaded AppImage or program without access to your files, with Bubblewrap. **Software sources** shows where programs and updates come from, and which of those sources nobody checks, and turns them off or removes them. **Move to a new PC** saves a list of your apps and sources, and installs there what is missing |

| Security | keeps strangers out |
|---|---|
| **Protection** | One [dashboard](docs/manual.md#the-security-dashboard) for everything that protects the PC, and for what nothing looks after. Virus scan with ClamAV, also of files as they are opened, a quarantine, and a check whether a download is what its maker has put online. What SELinux or AppArmor blocked, why, and the smallest change that helps. Known security holes of the programs on this PC, and how well its firmware is protected. Windows for USBGuard (which USB devices may work), AIDE (which system files have changed), the audit log of the kernel, and Lynis (an audit of the settings). What uses the camera and the microphone, what each Flatpak app may reach, and what the extensions of your browsers may do |
| **Firewall** | What may come into this PC and leave it. The page finds out whether firewalld, ufw, nftables or iptables is in charge, and has the controls that fit. **Blocked addresses** is a window for fail2ban and CrowdSec, **Online access** answers the questions of OpenSnitch before a program goes online, and **Network alerts** shows what Suricata has found |
| **Accounts** | Users, groups, administrators, SSH keys and failed sign-ins. Looks up whether a password is in a known leak, without sending it |
| **Never touch** | Folders, apps and browsers that this app never deletes or removes |

| Monitoring | shows what the PC is doing |
|---|---|
| **Task Manager** | Graphs for the processor, memory, graphics card, disks, network, swap space, fans and battery, and everything that runs, services included, with the real names of apps and games. Closes, stops, force stops or restarts what you choose, and counts what each program sends and receives |
| **System info** | Every part of the PC in detail, with live sensors, and the sound with its device, sample rate and delay. Can be saved as text, without serial numbers and addresses. How the PC starts, and which kernels it has. For an NVIDIA card, everything that `nvidia-smi` says. **Kernel settings** (sysctl) can be changed, and what could do harm is on trial for 30 seconds first. **Health over time** draws disk space, wear of the drives, temperatures and start times over weeks and months |
| **Alerts** | Tells you when a disk is nearly full or starts to fail, something stays too hot, or ClamAV finds a virus in a file that is opened. Off until you turn it on |

| System | sets up the machine |
|---|---|
| **Startup** | How long the last start took, a switch for each app that starts by itself, what runs at set times, with systemd or cron, and which app opens links, pictures, videos and documents |
| **Gaming** | The installed games of Steam, Lutris, Heroic and Bottles. For those of Steam, it changes the launch options and the compatibility tool, such as the version of Proton, for one, several or all of them at once, and sets up [gamescope](docs/manual.md#gamescope) for them: size, limit for the frames, scaling with FSR or NIS, HDR and more. Next to each game is its page on ProtonDB, and its rating from there if you turn that on. For the others, it changes the version of Wine or Proton and the options, and for Lutris and Heroic the variables, too. **Controllers** tests buttons and sticks, shows batteries, and lets games use all of a controller. **Performance** records with MangoHud how fast a game runs, and compares two recordings. A menu gets the latest GE-Proton and [13 other tools](docs/manual.md#compatibility-tools) for Steam, Lutris, Heroic and Bottles. **Winetricks & Protontricks** installs the parts of Windows that a game or program needs. **SteamTinkerLaunch** shows and changes all of its settings for each game. **Game saves** copies them to another drive and brings them back. **Leftover game data** shows what removed games have left. **Memory & limits** sets how early memory moves to swap (swappiness), and how many files games and their launchers can watch (inotify) |
| **Power** | Power profile, batteries and where charging stops, TLP, and what keeps the PC awake. **Sleep** shows when the PC slept and what woke it the last time, and which devices may wake it |
| **Drives** | Connects, unlocks and takes away drives, and starts the self-test that they have built in. Encrypts drives, built in or plugged in, and changes their passwords. Rescues what can still be read from a failing one, with ddrescue. **At each start** adds drives to fstab, tried out first. **RAID** makes and looks after arrays with mdadm. **VeraCrypt** opens, makes and closes encrypted volumes that Windows and macOS can read, too. **Server drives** connects those of a server or NAS with iSCSI. **Recover files** finds deleted files with PhotoRec and lost partitions with TestDisk. **Write a USB stick** puts the image of a Linux system on a stick and compares it afterwards |

| Network and time | keeps you connected |
|---|---|
| **Connections** | Wi-Fi, saved connections, VPN, encrypted DNS and a made-up Wi-Fi address. VLANs, and several network cards as one (bonding). **Mobile modem** for the internet and text messages with a SIM. **Network check** finds out where the internet fails: this PC, the router, the provider or the names. **Devices & ports** shows who is in your network and which ports are open there, with nmap, and tries single ports, with ncat. Bluetooth devices. Printers and what is stuck in them |
| **Date & Time** | Time zone, and who sets the clock |

| Automation | takes care of things on time |
|---|---|
| **Schedule** | Runs the steps you choose daily, weekly or monthly, copies of your game saves and backups included. Off until you turn it on. Profiles run a set of steps that you saved under a name |
| **Backups** | Copies folders to another drive, another computer or a cloud storage, with rsync or rclone, and brings them back. **Encrypted backups** with restic keep versions that nobody can read without the password, and the app tries out whether they can be restored |
| **History** | Every past run: what it did, its log, and how much space it freed |

**Settings** has the text size and the language. It also updates the app, looks whether the tools it works with have updates, and saves your settings into a file for another PC.

The app takes over your desktop's colors, light or dark, and its fonts. The penguin at the top is black, white and yellow in every theme.

Every page lists only what this PC has, and fits screens that stand upright. The box above the menu (Ctrl+F) finds any setting, fix or check. The arrow in the middle of the menu's edge (or F9) folds the menu away.

| | |
|---|---|
| ![What's wrong?, a part of the page Fix something](docs/pictures/whats-wrong.png)<br>What's wrong?, in Fix something | ![The disk map, a part of the page Files](docs/pictures/disk-map.png)<br>The disk map, in Files |
| ![A question in the live output](docs/pictures/question.png)<br>Every question is asked in the live output | ![The page Task Manager](docs/pictures/tasks.png)<br>Task Manager |
| ![The page Privacy](docs/pictures/privacy.png)<br>Privacy | ![The page System info](docs/pictures/system-info.png)<br>System info |
| ![The page Connections](docs/pictures/network.png)<br>Connections | ![Software sources, a part of the page Apps & Sources](docs/pictures/software-sources.png)<br>Software sources, in Apps & Sources |
| ![Devices & ports, a part of the page Connections](docs/pictures/devices-ports.png)<br>Devices & ports, in Connections | ![RAID, a part of the page Drives](docs/pictures/raid.png)<br>RAID, in Drives |
| ![The security dashboard, a part of the page Protection](docs/pictures/security.png)<br>The security dashboard, in Protection | ![Encrypted backups, a part of the page Backups](docs/pictures/encrypted-backups.png)<br>Encrypted backups, in Backups |
| ![Online access, a part of the page Firewall](docs/pictures/online-access.png)<br>Online access with OpenSnitch, in Firewall | ![Sandboxes, a part of the page Apps & Sources](docs/pictures/sandboxes.png)<br>Sandboxes, in Apps & Sources |
| ![VeraCrypt, a part of the page Drives](docs/pictures/veracrypt.png)<br>VeraCrypt, in Drives | ![The list of all tools, in Settings](docs/pictures/tools.png)<br>All tools that the app uses, in Settings |
| ![The page Firewall](docs/pictures/firewall.png)<br>Firewall | ![Undo an update, a part of the page Fix something](docs/pictures/undo-update.png)<br>Undo an update, in Fix something |
| ![The page Gaming](docs/pictures/gaming.png)<br>Gaming, with the settings of gamescope | ![The page Startup](docs/pictures/startup.png)<br>Startup |
| ![Get new apps, a part of the page Apps & Sources](docs/pictures/new-apps.png)<br>Get new apps, in Apps & Sources | ![A graphics card on the page System info](docs/pictures/graphics-card.png)<br>A graphics card, in System info |
| ![Winetricks & Protontricks, a part of the page Gaming](docs/pictures/winetricks.png)<br>Winetricks & Protontricks, in Gaming | ![SteamTinkerLaunch, a part of the page Gaming](docs/pictures/steamtinkerlaunch.png)<br>SteamTinkerLaunch, in Gaming |
| ![A controller on the page Gaming](docs/pictures/controller.png)<br>Trying a controller, in Gaming | ![Performance, a part of the page Gaming](docs/pictures/performance.png)<br>Two recordings of a game compared, in Gaming |
| ![The network use of each program in the Task Manager](docs/pictures/network-use.png)<br>Network use, in Task Manager | ![Sleep, a part of the page Power](docs/pictures/sleep.png)<br>Sleep, in Power |
| ![Recover files, a part of the page Drives](docs/pictures/recover-files.png)<br>Recover files, in Drives | ![Secure Boot, a part of the page Fix something](docs/pictures/secure-boot.png)<br>Secure Boot, in Fix something |
| ![Game saves, a part of the page Gaming](docs/pictures/game-saves.png)<br>Game saves, in Gaming | ![Write a USB stick, a part of the page Drives](docs/pictures/usb-stick.png)<br>Write a USB stick, in Drives |
| ![The page Drives, with the start of a copy of a failing drive](docs/pictures/drives.png)<br>Drives | ![Kernel settings, a part of the page System info](docs/pictures/kernel-settings.png)<br>Kernel settings, in System info |
| ![Move to a new PC, a part of the page Apps & Sources](docs/pictures/new-pc.png)<br>Move to a new PC, in Apps & Sources | ![The page Schedule](docs/pictures/schedule.png)<br>Schedule |
| ![The Check-up page on a desktop with a dark theme](docs/pictures/dark-theme.png)<br>On a desktop with a dark theme | ![The welcome screen](docs/pictures/welcome.png)<br>The first start |

All pictures show made-up data.

## Programs it can use

[All tools that Tux Crew uses, each with a link to its makers](docs/tools.md)

Many pages are a window for a program that your system already has, such as `journalctl`, `nmcli`, `bluetoothctl`, `ufw`, `firewall-cmd`, `nft`, `iptables`, `udisksctl`, `lpstat` or `systemctl`. Some parts need one that you may have to install first, and say so. Without it, everything else works.

- **Virus scan** needs ClamAV.
- **The security tools:** each view needs its program, such as `fail2ban`, `suricata`, `opensnitch`, `usbguard`, `aide`, `auditd`, `lynis` or `fwupd`. You needn't have all of them. The dashboard says what each is good for, and installs it where your distribution has it. CrowdSec gets its window once you have it.
- **Backups** needs rsync, or rclone for cloud storages. Encrypted ones need `restic`.
- **Sandboxes** needs Bubblewrap (package `bubblewrap`), which most desktops have already.
- **Drives** needs `cryptsetup` for encryption, `mdadm` for a RAID, `ddrescue` for a failing drive, `iscsiadm` (open-iscsi) for the drives of a server, and smartmontools (`smartctl`) for the self-test.
- **VeraCrypt**, in Drives, needs the command line version of [VeraCrypt](https://veracrypt.io/en/Downloads.html). Few distributions have it in their own sources, but its makers have packages for many of them.
- **Recover files**, in Drives, needs PhotoRec and TestDisk (package `testdisk`, on openSUSE also `photorec`).
- **Secure Boot** needs `mokutil`, and akmods or DKMS to sign the driver.
- **Devices & ports** needs `nmap`, and `ncat` for single ports. On some systems, both are in one package.
- **Mobile modem** needs ModemManager.
- **Gaming** needs `gamescope`, Winetricks (with Wine), Protontricks (for the games of Steam) or SteamTinkerLaunch only for the views with their names. The app can download the last one. **Performance** needs [MangoHud](https://github.com/flightlessmango/MangoHud).
- **"Update everything else with Topgrade"** on the Check-up page is there once you have [Topgrade](https://github.com/topgrade-rs/topgrade), a separate free program (GPL-3.0) that updates developer tools, extensions of editors and more. It isn't part of this app and isn't installed with it: [its page](https://github.com/topgrade-rs/topgrade#installation) has the package for each distro. You see its commands before anything runs. [More about it](docs/manual.md#everything-else-with-topgrade)

If an answer of one of these programs makes no sense to the app, a message above the page says so, instead of showing something wrong.

## Your data

No telemetry, no uploads, no account.

- The app asks GitHub for the newest release when you press "Check for updates" and, only if you turn that on, once a day. It downloads one only after you said yes. At the same time, it asks your package manager and Snap whether the tools it works with have updates.
- "Get new apps" sends the words that you look for to Snap's store if you have Snap, only when you press the button. Flatpak looks for them in a list on this PC, which it downloads from its stores. What you install comes from there.
- The page Gaming asks the project of a compatibility tool, on GitHub, Codeberg or GitLab, for its newest version, only when you press the button, and downloads it after you said yes.
- The ratings of games come from ProtonDB (www.protondb.com), only if you turn them on. It gets the number that Steam has for each installed game. When it knows none of the games that it was just asked about, it is asked about Portal 2 too, to find out whether it still answers.
- Winetricks downloads what you choose in its view, such as Visual C++, from the makers of it or from archives, after you said yes. SteamTinkerLaunch downloads what you turned on in its settings, such as ReShade, when the game starts. With its usual settings, SteamTinkerLaunch also asks www.protondb.com and Steam's store about each game that starts with it, by its number.
- Missing video codecs can come from RPM Fusion on Fedora and from Packman on openSUSE. The app asks before it sets up such a source.
- The network check asks two public DNS servers and a test page of GNOME whether they answer, and looks up the name github.com, only when you start it or choose "No internet, or a bad one" or "Updates don't work" under "What's wrong?".
- "Leaked passwords" asks "Have I Been Pwned" (api.pwnedpasswords.com), only when you press the button. It gets the first 5 of the 40 characters of a checksum of the password, never the password or the whole checksum.
- Of the security tools, CrowdSec sends the addresses of attackers to its makers all the time, if you have it. Lynis asks for its newest version, and Suricata gets new rules when you press the button.
- Apart from the numbers of games and what CrowdSec sends, none of that says anything about your PC.
- It starts tools of your system that go online, such as your package manager for updates, ClamAV for its list of viruses, and rclone for a backup that you set up. [The whole list](docs/manual.md#network-use)
- [What it writes to your disk](docs/manual.md#files-it-writes), and [how to remove all of it](docs/manual.md#remove-it).

## Where it runs

On 64-bit PCs with an Intel, AMD or ARM processor, and glibc 2.28 or newer. **The file for ARM ran only in an emulator, never on a real ARM computer.**

| | |
|---|---|
| Tested in copies of the system, without its desktop | Fedora 45, AlmaLinux 10, Rocky Linux 9, Ubuntu 22.04, 24.04, 26.04 and 26.10, Debian 12 and 13, Arch, Manjaro, CachyOS, openSUSE Leap 16 and Tumbleweed |
| Should work, not tried | RHEL 8 to 10, Debian 11, Ubuntu 20.04, Linux Mint 21 and 22, EndeavourOS and other relatives of these |
| Works in part | Systems that update as one image (Silverblue, Bazzite, SteamOS), distros with another package manager (Gentoo, Void), and those without systemd |
| Should work on ARM, tried in an emulator | Fedora 45, AlmaLinux 10, Ubuntu 22.04 and 26.04, Debian 12 and 13, openSUSE Leap 16. Raspberry Pi OS (64-bit), Fedora Asahi Remix and Arch Linux ARM were not tried |
| Doesn't run | Alpine and other systems with musl, 32-bit systems |

It needs a polkit agent, the program that opens the password window. Most desktops start one. On Sway, Hyprland, i3 and similar, install one, such as `lxqt-policykit`.

It speaks English, German, Spanish, French and Brazilian Portuguese. A program made the translations, and no person has checked them yet.

[What was tested and what wasn't](docs/manual.md#what-was-tested) · [Known limits](docs/manual.md#limits)

## More

- [The details](docs/manual.md): every page explained, scheduled runs, restore points, limits
- [Tools that Tux Crew uses](docs/tools.md): all of them, with links to their makers
- [Building and changing it](docs/building.md): build the AppImage, the source, languages, tests

## License

Copyright (C) 2026 JERD-ME.

Tux Crew is free software under the GNU General Public License, version 3 or, if you prefer, any later version (GPL-3.0-or-later). The text of version 3 is in [LICENSE](LICENSE). It comes without any warranty.

The app contains libraries of the Rust ecosystem, SQLite, musl, small parts of Zig and LLVM, and the DejaVu fonts, each under its own license. "Licenses and bundled components" on the Settings page lists all of them with their versions, sources and full texts. The penguins were drawn for this app.
