# Tux Crew: the details

The [README](../README.md) is the short version. This page has the rest.

## Questions in the live output

Before anything is deleted, removed, installed, repaired or changed for the whole PC, the list of what will happen appears in the live output at the bottom, with a question below it, like in a terminal. Type `y` and press Enter to go on. `n`, Enter alone and Esc mean no. The buttons next to it do the same. Yes only works once the question has been on the screen for half a second, so that a key you were pressing anyway can't answer it.

Some things work without a question, because you can switch them back at once: apps that start by themselves, permissions of Flatpak apps, starting a service or letting it start with the PC, alerts and settings. Scheduled runs ask nothing while they run, see [Scheduled runs](#scheduled-runs).

Everything else also stays in the one window, such as choosing a file. Only the password window, which belongs to your system, and links and programs that you open from the app have a window of their own.

## Commands in the live output

The live output shows what the app runs, as if you had typed it in a terminal: each command behind a `$`, with `sudo` in front if it ran as the administrator, and below it what came back. You can copy a command and run it yourself. The last 20,000 lines are kept, or fewer when they are very long.

- **Copy:** drag over the text, or click twice for a word or path and three times for a line. Then press Ctrl+C, Ctrl+Shift+C or **Copy**. If nothing is selected, the button copies everything. The question below the live output can be selected too.
- The pages show there what they look up when you open them. **Settings**, "Also show the commands with which pages look something up", turns that off.
- An answer that the app only reads is cut after 100 lines, and says how many are left. What a step prints is never cut.
- Passwords and access keys in addresses are left out, also in what steps print. So are answers that can hold something private, such as the clipboard, jobs of crontab, messages of the system log (they say who signed in, and from where), who is signed in at the moment, and settings of software sources. It says so in their place.
- What the app does itself, such as deleting files, has no command. Then it says that.
- The log of a run has the commands too, and what the steps printed, but not the answers that the app only read.
- What repeats all the time, such as the graphs, isn't shown.
- `sudo` stands there for the admin helper, which asks with the password window of your system. The app doesn't use sudo.

## Where things are

Pages that belong to the same task are one entry in the menu, with a button for each part at the top. The search box (Ctrl+F) finds every part, by other words for it too.

| In the menu | Its parts |
|---|---|
| Fix something | What's wrong?, Repairs, Help report, Restore points, Undo an update, Secure Boot |
| Crashes and logs | Crashes, Logs |
| Privacy | Clean up, Clipboard, Photos |
| Files | Big files, Duplicates, Loose ends, Containers, Developer files |
| Apps & Sources | Installed apps, Get new apps, Sandboxes, Software sources, Move to a new PC |
| Protection | Security dashboard, Virus scan, Blocked programs, Known security holes, Firmware security, USB devices, Changed files, Audit log, System audit, Camera and mic, App permissions, Browser extensions |
| Firewall | Firewall, Blocked addresses, Online access, Network alerts |
| Accounts | Accounts, Leaked passwords |
| Startup | Startup, Timers, Default apps |
| Gaming | Games, Controllers, Performance, Winetricks & Protontricks, SteamTinkerLaunch, Game saves, Leftover game data, Memory & limits |
| Power | Power, Sleep |
| Drives | Drives, At each start (fstab), RAID, Server drives (iSCSI), VeraCrypt, Recover files, Write a USB stick |
| Connections | Network, Network check, Devices & ports, Mobile modem, Bluetooth, Printers |
| System info | System info, Kernel settings |
| Schedule | Schedule, Profiles |
| Backups | Backups, Encrypted backups |

A part is only listed where it is of use: Containers where Docker, Podman or Distrobox is installed, for example, Get new apps where Flatpak or Snap is, and Developer files where there are some. Where only the program for a part is missing, such as for RAID, server drives, VeraCrypt, recover files, mobile modems and devices & ports, the page says which one. Blocked addresses, online access, network alerts, USB devices, changed files, the audit log and the system audit appear once their tool is installed, and the security dashboard can install it.

**Rescan** at the top of a page reads everything again and changes nothing. The arrow in the middle of the menu's edge, or F9, folds the menu away and brings it back.

## When a program's answer makes no sense

Many pages show what a program of your system says, such as `nmcli` or `firewall-cmd`. A new version of such a program can say it in another way. When the app can't read an answer, a message above the page says so, because something can be missing or wrong there. The help report has that answer in it, so that it can be fixed. Of programs that say private things, only the form of the answer is noted, not the words.

## What's wrong?

You choose what the trouble is, such as "The PC is slow" or "No sound". The app then runs the checks that can say something about it, puts the likely cause at the top, and has a button that leads to the repair or to the page that knows more. The checks only read. Only troubles that this PC can have are listed.

What it says are causes that are often behind such a trouble, not a proof. If nothing is found, the help report is the next step.

**Videos don't play:** Fedora and openSUSE leave out the parts for some of the usual kinds of video, such as H.264 and H.265, because of patents. The app says which packages are missing and offers to install them. On Fedora they come from RPM Fusion, on openSUSE from Packman, both kept up by volunteers. If that source isn't set up yet, the app asks about it first, and checks its key before it uses it: RPM Fusion's comes from a package of Fedora, and Packman's has to have the fingerprint that the app knows. On Debian, Ubuntu, Arch and their relatives, everything comes from the distribution. On AlmaLinux, Rocky Linux and RHEL, RPM Fusion has to be set up by hand, and the page has the address of the instructions. For Flatpak apps, it looks for the add-on with codecs that they ask for.

## Help report

"Write the report" puts into one text what others need to know to help: your description, the system, the main parts of the PC and their drivers, what a quick check finds (free space, services, drivers and blocked programs), programs that crashed, errors of the system since the start, and what changed lately.

- Your name, the names of the accounts and the PC, addresses, serial numbers, the names of your files, of your networks and of your VPN services, and the commands that programs were started with are taken out. No program finds everything, so read the text before you share it. You can change it on the page.
- The app sends it nowhere. "Copy" and "Save as a file" are the only ways out.

## Secure Boot

With Secure Boot, the kernels of most distributions only load drivers that are signed with a key that the PC trusts. Drivers that come with the kernel are. One that is built on your PC, such as NVIDIA's, needs a key of your own, and that key has to be registered once. Without it, the screen stays black or has a low resolution, often right after an update of the kernel.

The part "Secure Boot" of the page "Fix something" is listed on PCs that start with UEFI and have the driver of NVIDIA, akmods or DKMS. It shows whether Secure Boot is on, and for each such driver, in the running and in the newest kernel, who signed it and whether this PC trusts that. The Check-up says it before a restart, when the driver for the newest kernel isn't trusted.

- **Sign the NVIDIA driver…** builds it again for the running and the newest kernel, with akmods or DKMS, whichever your system uses. They sign it with the key of this PC, and make one if there is none.
- **Register its key…** asks the PC to trust that key. You choose a password for one time. At the next start, a blue screen asks for it, and the page says what to press there. Nobody else can agree for you, and neither can the app. If you miss it, the PC starts as before, and you do it here once more.
- **Take back the request…** ends that before the next start.
- **What it means:** everything that is signed with this key can run as part of the kernel. If the key was made on this PC, its private half stays here, where only the administrator can read it. Whoever is administrator there can sign with it. If it is from the package that the driver came with, whoever has the private half, such as the makers of that package, can do that. The question says which of the two it is.
- **It stays:** once you have agreed on the blue screen, the PC trusts the key until it is taken out again, also when the driver or this Linux is gone. [Remove it](#remove-it) says how.
- The app never proposes to turn Secure Boot off.
- It needs `mokutil`, and a PC that starts with shim, as Fedora, openSUSE, Ubuntu and Debian do. With another way to start, such as systemd-boot with keys of your own, the key has to go into the firmware. The page says so when `mokutil` is installed and it finds such a key.

## The power profile

The page Power, and "Switch the power profile" on the Check-up page, have a list of the profiles that this PC has, and say which one is in use. The step is never ticked by itself. The profiles are those of the program that your system has for this:

- **TuneD** (Fedora and its relatives, and wherever you installed it): all profiles that `tuned-adm list` names, also your own ones. `latency-performance` answers fastest and uses the most power, `balanced` is the usual one. Profiles for servers and special hardware come last, with a warning, because they can change more than the speed. Switching needs your password.
- **power-profiles-daemon** (most other desktops): `power-saver`, `balanced` and, where the hardware has it, `performance`. No password needed.

If neither is there or answers, neither is listed. To go back, choose the old profile. This step can't be scheduled or put into a profile of this app.

## Everything else, with Topgrade

The update steps of the Check-up page cover the packages of the system, Flatpak apps and firmware. [Topgrade](https://github.com/topgrade-rs/topgrade) is a separate free program that knows the updaters of many other things, such as pipx, npm, Rust, pyenv, conda, Homebrew, Distrobox, and extensions of VS Code and GNOME. If it is installed, the page has one more box: "Update everything else with Topgrade". It is never ticked by itself. None of Topgrade is in this app, and the app doesn't install it.

- **Its list comes first.** The app asks Topgrade for a dry run and shows the commands that it would run. Nothing starts before you say yes. Some tools, such as uv and mise, look for their updates only in the real run, so they can do more than the list says. A part that couldn't be looked at has a line that says so.
- **Left out** is what the app does itself or leaves to the system (packages, Flatpak, Snap, firmware), other computers from Topgrade's settings, Topgrade itself, and parts that usually need admin rights. If a version of Topgrade doesn't know these names any more, it isn't run.
- **With your own rights.** Topgrade gets no admin rights and no password from this app. As long as it runs, it finds a stand-in that always fails instead of `sudo` and programs like it, also on a PC where `sudo` asks for no password. A command that names it with its whole path, such as `/usr/bin/sudo`, isn't stopped by that. If the list has such commands, a warning says so. Distrobox and Toolbox containers have a `sudo` of their own, for what is inside them.
- **Its own settings count** (`~/.config/topgrade.toml`, which Topgrade makes at its first run). What you turned off there stays off. Commands that you added there run too, and stand in the list. With `pre_sudo = true` it can't run here, and neither if the file has a mistake in it: Topgrade would go on without your settings then.
- **There is no way back.** The app can't return to the older versions, and projects of yours that need them may stop working.
- "Stop Topgrade" ends it at once. The tool that was being updated at that moment may have to be updated again.
- The step can be in a profile, but not in the schedule, because somebody should read the list.

## The look

The app takes over what your desktop tells to an app like this one, and follows when that changes: at once where the desktop says so, and otherwise when you come back to the window. The penguins at the top are black and white with a yellow beak and yellow feet in every theme. Settings has only the size of the text.

| Desktop | What the app gets |
|---|---|
| KDE Plasma | The colors of your color scheme with light or dark, the accent color and the fonts |
| GNOME, Cinnamon, MATE, Xfce, Budgie, Pantheon | The colors of your GTK theme, light or dark, the accent color where there is one, and the fonts. Colors that you set yourself in `~/.config/gtk-3.0/gtk.css` count too, and in GNOME those in `~/.config/gtk-4.0/gtk.css` |
| LXQt | The colors and fonts that you chose there |
| Others | Light or dark if the desktop says it, else a neutral light look |

The shapes of buttons and boxes are the app's own on every desktop. The styles of the desktops themselves, such as Breeze, are parts of Qt and GTK, and this app is built with neither.

## Tools and licenses

"Tools that Tux Crew uses" in Settings lists the programs of others that the app works with, each with the page where it uses it and a link to its makers. [The same list is here](tools.md). "Licenses and bundled components" has what is inside the app itself.

## Logs

The page reads what the system, its services and the kernel wrote down (`journalctl`): since the PC started, from an earlier start or the last days, only errors or everything. "Only this program" shows the messages of one program. It never asks for command lines, because those can hold passwords. If your account may not see the messages of the system, the page says so. "Save as a file" writes what the list shows. Look at it before you share it: names of files and networks can be in there.

**Delete logs…** removes old messages or all of them, after a question. The system can only delete its log from the oldest message on, not single messages, and in whole files: with a choice by age, newer messages that are in one file with old ones go, too, and the file that is written to now stays. On Crashes, the reports of the programs that you tick can be deleted, or all.

## Clipboard, Files and Photos

- **Clipboard** is only listed where a clipboard manager runs that lets others ask: Klipper (KDE), GPaste, CopyQ, cliphist, clipman, Xfce's Clipman and GNOME's Clipboard Indicator. What was copied is shown when you ask for it, and gets into no log.
- **Big files** has a list and a map. On the map, the larger the area, the more space a folder or a file takes. Press a folder to look into it. Both only look.
- **Duplicates** finds files of 1 MB or more whose content is the same to the last byte, in your home folder or in a folder that you choose. Nothing is ticked. At least one of each always stays, and what you tick goes into the Trash. Before a file goes, the app looks again whether it and the one that stays are unchanged. Hidden files, games of Steam, Lutris and Heroic, Windows programs in Wine, the copies of your backups and the never-touch list are left out, because copies there have a reason. If a list of these games can't be read, the app doesn't know which files are theirs, and then it looks for nothing and says why. On btrfs and XFS, copies can share their space, and then less becomes free.
- **Loose ends** lists installers in Downloads (AppImage, packages, images of discs, installers for Windows), and links and menu entries that lead nowhere. What you choose goes into the Trash. An AppImage that a menu entry starts is marked as in use. A link can also lead to a drive that isn't plugged in, and the page says where it leads. What a sandbox starts is marked as in use, too, and can't be thrown away as long as it does.
- **Containers** shows what Docker, Podman and Distrobox keep: images, containers, volumes and what was left from builds. What runs or is in use can't be deleted. Images that can be downloaded again are apart from what exists only here, such as volumes with the data of a database, containers with changes inside, and images that were built on this PC. Nothing is ticked.
- **Developer files** lists packages that build tools have downloaded (npm, pip, Cargo, Gradle, Maven, Go and others), and what they have built in the folders of your projects. Only what the tool itself can make again is offered, and in a project only where the files beside it show that a tool made it. A build folder of CMake or Meson with something in it that no build makes, such as results or a repository, isn't offered, and the page says how many there are. Source code is never listed. A project in which a tool works right now is left alone. Nothing is ticked.
- **Photos** reads only the pictures that you add: JPEG, PNG, WebP, HEIC and AVIF. It says what each one tells, such as the place, the time and the phone. Cleaning makes a copy without that, which takes the place of the picture. The old one goes into the Trash and still tells everything until you empty it. The picture itself isn't packed again, so it loses nothing. Only a short film or extra brightness (HDR) that some phones add is lost.

## Browsers on the Privacy page

- **Everything built on Chromium or Firefox** is found by the files that all of them make: Chrome, Chromium, Brave, Edge, Vivaldi, Opera, Firefox, LibreWolf, Zen and so on, also one that this app has never heard of.
- **Others**, known one by one because each keeps its data its own way: GNOME Web, Falkon, Konqueror, qutebrowser, Angelfish, Midori, Min, luakit, Nyxt, Vimb, surf, Dillo, NetSurf and Ladybird.
- Normal packages, Flatpak and Snap versions, and all profiles of each.

Where these keep their data was tried with the real browser, a throwaway profile and visited pages: Brave, Chrome for Testing, Edge (stable, beta, dev), Helium, ungoogled-chromium, Chromium, Firefox, Firefox ESR, Zen, Floorp, LibreWolf, Tor Browser, Mullvad Browser, SeaMonkey, GNOME Web, Falkon, Konqueror, qutebrowser, Angelfish, luakit, Nyxt, surf, Dillo, NetSurf, Ladybird and Min. The part that deletes was tested with made-up profiles.

Not tried with the real browser, only written from source code or documentation: Vivaldi, Opera, Opera GX, Yandex, Whale, Thorium, Waterfox, Pale Moon, Basilisk, FireDragon, IceCat, Midori, Vimb, normal Chrome, and the beta and developer versions of Chrome and Brave.

## The security dashboard

The first part of the page Protection shows all that protects this PC in one place, sorted by what it is for: viruses, firewall and network, apps, accounts and private files, device and firmware, updates, and changes to the system.

- A line is either in order, worth a look, or **not covered**: nothing on this PC looks after that. What isn't installed isn't called fine. A tool that is missing can be installed from there, where your distribution has a package for it, and you needn't have all of them. A firewall, updates, a backup and care with what you open matter most.
- It never says that the PC is safe, because no program can know that. "Nothing found" means that these checks found nothing.
- It reads what it can as your user. Some tools only talk to the administrator: "Show the rest, with your password…" asks them, too, and until then the line says so. The searches that take a minute or go online only start when you press "Check everything".
- The tools do the work, and this app is a window for them. What somebody has set up in their own files stays, and what the app has written can be taken back on the same page.
- The check-up runs the quick ones of these checks, and the page Schedule also those that go online. What needs your password is only on this page.

## Virus scan

- The page runs ClamAV. Where it isn't installed, the page shows the command that installs it.
- A scan only looks. What it finds is listed, and you decide: leave it, or move it into quarantine. That is a folder that only you can open, and the files in it lose the right to run. From there you can put a file back or delete it for good.
- ClamAV can be wrong in both directions. Search the web for the name that it gives a file before you delete something that you know.
- It needs its list of known viruses. "Renew the list" loads it, some hundred megabytes at the first time.

### Files as they are opened

"Look at files as they are opened…" lets ClamAV look at each file in the folders that you name at the moment when a program opens it. It takes ClamAV's service (`clamd`) and its program `clamonacc`, which some distributions have in a package of its own. The dashboard says which one is missing, and how to get it.

- It is set up for Downloads, Desktop and Documents, unless you write in others. System folders and all of `/home` at once aren't possible, because that would slow down everything. Files larger than 50 MB, or than the limit that ClamAV's settings have, are let through without a look.
- You choose whether a file with a virus can't be opened, or is only reported. Blocking is safer, but ClamAV can be wrong.
- The list of viruses stays in memory for that: about 1.3 GB. If the service stops, files open as always, and nothing is looked at. The dashboard says so then.
- "Stop looking at opened files…" takes back all that was set up for it. Only the log of what it found stays (`/var/log/tux-crew`).

### Check a download

The button "Check a download…" on the same page finds out whether a file is what its maker has put online. It needs no ClamAV.

- **Checksums:** paste the one from the website, or the whole list, or save the file with it, such as `SHA256SUMS`, into the folder of the download. MD5, SHA-1, SHA-224 to SHA-512 and BLAKE2b are known. MD5 and SHA-1 only show that nothing got lost on the way, and the page says so.
- **Signatures** of GnuPG, for the file itself or for the list with the checksums, are checked when they lie next to the download. That needs the program `gpg`. The key is looked for in your own GnuPG, among those that your system trusts for its packages, and next to the download. The page never fetches one from the internet.
- A signature is worth as much as the key. With one that was only next to the download, compare the long number that the page shows with the one on the maker's website: anybody can make a key with any name.
- "The checksum is right" means that the file is the one that the website speaks of. If somebody has taken over the website, they can have changed both. A signature with a key that you already had tells you more.
- If it doesn't match, don't open the file. The page changes and deletes nothing.
- Signatures of minisign and Sigstore can't be checked here.

## Blocked programs

SELinux (Fedora, openSUSE and their relatives) and AppArmor (Ubuntu, Debian and others) keep programs to what they are there for. When they block something, the program often only says "permission denied", or nothing at all. The part "Blocked programs" on the page Protection lists what was blocked in the last week, and says in plain words which program wanted what.

- Where there is a cure, the button "Fix this…" shows it first. The app prefers the smallest one: the right label for a file, then a switch of the rules that is made for the purpose, then an exception for this one program.
- Everything that takes away protection says so and asks. There is no button that turns SELinux or AppArmor off. If SELinux is off or only writes down what it would block, the page helps to turn it on again.
- "Only log this program…" lets the rules for one program only write down what they would block. It is meant for looking for a fault. "Take it back…" ends it.
- Exceptions made here for AppArmor are files in `/etc/apparmor.d` whose names begin with `tux-crew.`
- What was blocked can be in the part of the system log that needs your password.

## Known security holes

The part "Known security holes" compares the packages on this PC with the list that the distribution keeps. It only looks.

- **Fedora, Red Hat's relatives and openSUSE** list the holes for which an update is ready.
- **Debian** (with `debsecan`) and **Arch** (with `arch-audit`) also list holes without an update. Hundreds of them are normal: most are minor or hard to use, and your distribution decides what gets an update.
- **Ubuntu** and its relatives: what the security updates close, as far as the system knows them. The page says how old that list is.
- **Gentoo:** its own list, through `glsa-check`.
- Apps from Flathub and the Snap Store, AppImages and programs that you built yourself are in none of these lists.

## Firmware security

fwupd compares the settings of the processor, the mainboard and the kernel with what keeps an attacker out below the system, and gives a level from 0 to 5. The page shows each point, what it means, and where it can be changed: mostly in the setup of the PC that you reach with a key at its start. Many PCs for home use reach level 1 or 2, and some points can't be changed by anybody but the maker. The app changes nothing there. The texts come from fwupd, in English.

## USB devices

USBGuard only lets USB devices work that you have allowed. That helps against sticks that pretend to be a keyboard.

- "Turn on…" allows all that is connected at that moment, for good. Plug in what you use every day first. Then it is on trial: without your "y" within half a minute, it is turned off again, in case the keyboard stopped working.
- A new device is blocked until you allow it on the page, once or for good. For good means at the same hub or port: plugged in elsewhere, USBGuard asks again. Where a rule of yours blocks a device, or the settings of USBGuard remove new devices at once, allowing it here isn't enough, and the page says so. Something that is storage and keyboard at once is marked.
- Blocking a keyboard, a mouse or a hub is on trial in the same way. The rule of a device that is connected can't be deleted, because it would be blocked at the next start.
- Turning it off lets every device work again and keeps the rules.
- If you have only one keyboard and it breaks, a new one is blocked, too. Keep a second one that is allowed, or a way to sign in from another computer.

## Changed files

AIDE remembers what the programs and settings of the system look like, and says later which ones are different.

- "Remember the files…" takes several minutes and counts all that is there as right. So do it when you trust the PC, best right after installing it.
- A check names what is different, and the page asks the package manager which of it came with an update. What nobody can explain is worth a look. What is different after an update is normal.
- "All of it is right…" accepts exactly the files as the check saw them, not what changed afterwards.
- The report can only be read by the administrator, and the app keeps it in `/var/lib/tux-crew`.
- Somebody who already is the administrator of your PC can also change what AIDE knows. It is a smoke detector, and no lock.

## Audit log

The kernel can write down who changes important files, and the system who signs in. The page shows the last seven days: sign-ins and wrong passwords, changes to accounts, admin rights, sign-in, what starts by itself, and to files and folders that you choose.

- Each of these groups has a button "Watch it…", and "Watch a file…" and "Watch a folder…" add your own. They go into one file, `/etc/audit/rules.d/tux-crew.rules`. Rules from somebody else are only shown. Where somebody has written `/etc/audit/audit.rules` by hand, the app changes nothing, because that file would be written anew.
- Files whose path has a space can't be watched. Neither can places where something changes all the time.
- On Fedora, a rule of the system switches the audit off for all programs (`-a task,never`). The app takes it out of force when you let something be watched, and says so in the live output. Programs that run already are only watched after the next start.
- The log stays on this PC. Only the administrator can read it, so the page asks for your password.

## System audit

Lynis goes through the settings of the system, which takes about a minute, and gives hints and a number of points. It changes nothing. A desktop PC never gets all points, because many hints are for servers. "Leave it out…" is for hints that don't fit: it only takes the test out of the next audits (`/etc/lynis/custom.prf`). An audit that is stopped leaves no results behind, so the page then says that there are none. Lynis asks online whether there is a newer version of itself.

## Firewall

The page finds out which firewall is in charge, `firewalld`, `ufw`, `nftables` or `iptables`, and has the controls that this one offers. Only one is shown: with firewalld at work, which is how Fedora and openSUSE come, it is firewalld, even if iptables is installed as well. The page doesn't turn one on while another one is at work, and neither does the list of services under Task Manager. When the firewall is off and rules of nftables keep things out all the same, it names them as soon as it may read them with your password, and nothing is turned on on top of them before you have seen that. Rules of iptables from a script are only shown if nftables has rules in the same tables, because iptables can't show those.

- **All of them:** let something in or block it, by port, program or address, coming in or going out. Remove a rule, turn the firewall on or off, and see which programs wait for others. Whether another computer gets through to one of them is up to the rules. Ports that Docker or Podman opens for a container as the administrator are an exception: they don't go past the rules for what comes in, so a rule here doesn't close them. Give the container a port of only this PC (`-p 127.0.0.1:8080:80`) if nobody else should reach it.
- **firewalld:** zones too, with the network cards, networks and services in them, ports that are passed on, and what counts only until the next start. A limit, such as 6 times in a minute, takes the place of the rules in the same zone that let it in without one, whether they name the service or its ports. If such a rule lets in more than that, or more addresses, the page asks you to remove it first. What a rule with a priority of its own lets in before all others can't be blocked here, and the page names that rule.
- **ufw:** what happens to all that no rule is about, and the log. The first rule that fits is the one that counts. So what you block goes in front of all other rules, and what you let in goes in front of a rule that would already decide about it. The rules can only be read with your password.
- **nftables:** rules in the table that its start file makes (`/etc/nftables.conf`, on Fedora `/etc/sysconfig/nftables.conf`). Tables of firewalld, ufw, Docker, virtual machines and other programs are only shown, because their owner would write them again. The new rules are checked and shown before the question. Then they are on trial: unless you confirm them within 30 seconds, the old ones come back by themselves. Copies of the earlier rules are kept in `/var/lib/tux-crew/nftables`, and you can go back to them. A table of yours that iptables or another program uses, too, is left as it is at work, and the page says so. The file is loaded before the network is there: the page warns you when a rule names a network card in a way that only works while the card is there (`iif`, `oif`), and doesn't write a rule into the file that only has the number of a card. Where several chains of yours look at the same packets, each of them has a say: what one lets in can still be blocked by another. The page names the others when you block all that no rule is about.
- **iptables:** your own rules for IPv4 and IPv6 in one list, in every table. A change is shown first and is on trial for 30 seconds, as with nftables. It works with both kinds of iptables, the one on top of nftables and the old one.
  - Rules and chains that Docker, libvirt, fail2ban, Tailscale and others have made there are only shown. A change leaves them as they are, and they are never written into a file, because these programs make them anew by themselves. The chain `DOCKER-USER` is an exception: Docker makes it for your own rules, so they can be changed and are kept.
  - Rules of iptables are gone after the next start unless something loads them. The page uses the files that your system loads: `/etc/iptables/iptables.rules` and `ip6tables.rules` on Arch and its relatives, `/etc/sysconfig/iptables` and `ip6tables` on Fedora and its relatives (package `iptables-services`), `/etc/iptables/rules.v4` and `rules.v6` on Debian, Ubuntu and their relatives (package `iptables-persistent`). Without such a service, as on openSUSE, the page says so, and rules count until the next start.
  - The files as they were before are kept in `/var/lib/tux-crew/iptables`, and you can go back to them.
  - A rule that looks into a set of addresses (`--match-set`) needs that set at every start of the PC. iptables doesn't save sets, and without it none of the rules in the file are loaded. The page warns you before it writes such a rule into the file.
  - Rules that Shorewall makes are only shown.

With nftables and iptables, three things are done for you, and the list before the question shows them. If you block all that no rule is about, the rules without which hardly anything works come with it: for answers to this PC, for programs on this PC that talk to each other, and for what IPv6 needs. If other rules are at work than the ones in the file, the file gets those, too. And when you turn the firewall off, a copy of the rules at work is kept if they aren't in the file.

If you are signed in from another computer, a wrong rule can lock you out. With firewalld and ufw, a change counts at once and has no trial. With nftables and iptables there is one, but the connection you have goes on even if the new rules don't let another one in. So open a second one before you say yes. The page tells you when somebody is signed in from another computer.

### Blocked addresses

fail2ban and CrowdSec read the logs of the PC and block addresses that try to get in, mostly with wrong passwords. They only help where something on this PC can be reached from outside, such as SSH. The part "Blocked addresses" shows whichever of the two is there, or both.

- See who is blocked and why, let an address in again, block one yourself, or never block one. This PC, its router, its DNS servers and the address from which somebody is signed in can't be blocked by hand.
- For fail2ban, choose what it watches, and after how many tries and for how long it blocks. That goes into one file of this app, `/etc/fail2ban/jail.d/zz-tux-crew.local`, and "Back to the usual settings…" removes what was chosen there, for one rule at a time.
- CrowdSec only decides. What carries it out is another program, a bouncer such as `crowdsec-firewall-bouncer`, and the page says so when there is none. CrowdSec also sends what it sees to its makers and gets their list of attackers. That is how it works, and this app neither turns that on nor off.
- For a web server there are other bouncers. They only block what comes to that server, and the page says so.
- Both write their own rules next to those of your firewall. The page Firewall leaves them alone.
- **fail2ban with firewalld:** there, fail2ban can write its blocks into the rules of firewalld. Those only count for now, so the page marks them and never makes them permanent. When firewalld loads its rules again, they would be gone, so the app lets fail2ban write them again. On some distributions, fail2ban stops together with firewalld: the question says so, and it is started again with it. If the blocks go into a zone that no network card uses, they keep nobody out, and the page and the dashboard say that.

### Online access

OpenSnitch asks before a program goes online for the first time, and keeps your answers as rules.

- With "Who answers its questions…", a question appears in the live output, with a notification: which program, which address, which port. In the same place you choose whether an answer counts once, until the next start or for good. After two minutes without an answer, OpenSnitch does what its own settings say. The same counts while Tux Crew is closed.
- OpenSnitch asks one question at a time. What else wants to go online meanwhile gets what its settings say, and asks again at the next try.
- When the PC is too busy for OpenSnitch to look at a packet in time, OpenSnitch lets that packet through. That is its own rule, and the app can't change it.
- Only one window can answer. If OpenSnitch's own is open, close it first.
- Rules can be looked at, turned off, deleted and added on the page. One that forbids always wins against one that allows, so "Allow it…" turns the opposite rule off. What happens without a window can be changed there, too: "not allowed" is stricter, but can also stop updates and the clock.
- OpenSnitch goes by the path of a program. A script belongs to the program that runs it, such as `/usr/bin/python3`, and the page says so.

### Network alerts

Suricata compares the traffic of a network card with the patterns of known attacks. The app only sets it up to report. Where somebody has put it between the network and the PC, so that it can block, the page says that.

- It needs rules. "Renew the rules" fetches the free ones of Emerging Threats with `suricata-update`, or those that somebody has set up. With all of them, Suricata takes about 500 MB of memory.
- Most alerts on a PC at home are harmless. Look at who talks to whom. "Don't report it any more…" leaves out one kind of alert, for all or for one address (`threshold.config`), and can be taken back.
- What is encrypted, and that is most of it, can't be looked into. Suricata then only sees who talks to whom.

## Accounts

- People, groups, who may do things as the administrator, SSH keys that let somebody in, and sign-ins of the last 30 days. The rules of `sudo`, the keys of other accounts and failed sign-ins need your password.
- You can make, lock and delete accounts and groups, change passwords and give or take admin rights. The system's own commands do it. The last administrator can't be locked, deleted or lose the admin rights.
- The files of an account that you delete stay.
- The rules of `sudo` are only shown: a mistake in them can lock everybody out.
- A password that you type is turned into the form in which the system keeps it before it leaves the field. It is in no command, log or history.

## Leaked passwords

You type a password, and the page looks it up in the leaks that [Have I Been Pwned](https://haveibeenpwned.com/Passwords) has collected. Nothing goes online before you press the button.

- The app makes a checksum of the password (SHA-1, 40 characters) and sends the first 5 of them to `api.pwnedpasswords.com`. The answer has the rest of about a thousand checksums that begin like that, and the app looks for yours on this PC. Neither the password nor the whole checksum leaves the PC.
- The password isn't saved or shown, and gets into no log, history or report.
- "Not found" doesn't make a password a good one. It only means that it isn't in a leak that they know.

## Browser extensions

The extensions of all browsers built on Chromium or Firefox, in every profile: whether they are on, where they came from and what they may do, in plain words, such as "Can read and change everything on every website". The page only looks. Extensions are removed in the browser itself.

## Task Manager

- Programs are listed the way the system groups them: an app or service with all its processes. Open a line to see the single ones. Apps and games have their real names, those of Steam too, which the app reads from Steam's own files on this PC. Their icons stand in front.
- **Close** asks a program to close. **Force stop** ends it at once, and unsaved work in it is lost. For a service, Stop ends it the way it was made to end, and Force stop ends all its processes at once. **Restart** does a real restart for services. A program is closed and started again with the same command, so windows, tabs and unsaved work may not come back. An AppImage, a Flatpak and a Snap app are started without the options or files that they were started with. A program in a terminal, and another account's program that is no service, can't be restarted from here.
- What isn't yours needs your password. Programs that hold the system or your session together can't be stopped from here, such as systemd, D-Bus and the login screen. For the desktop, the network, and whatever installs packages or firmware there is a warning first, because something can be cut off half way.
- The list and the graphs are read twice a second, only while the page is visible. The box below the graphs, at the end of the line with the search, changes that, from four times a second to every 2 seconds.
- The memory graph shows what is in use and, fainter, what programs have reserved (allocated).
- The swap graph shows how much swap space is in use and, fainter, how much there is (allocated): files, parts of drives, and memory that is used compressed (zram). Its own page has each of them. Without swap space, it says so.
- Press a graph to see everything about that part. **Each thread** splits the processor's graph. **All graphs** goes back.
- Each kind of graph has its color: blue for the processor, orange for memory, red for the graphics card, green for drives, purple for the network and yellow for swap space.
- Graphics cards: NVIDIA with the maker's driver (asked directly, `nvidia-smi` isn't needed), AMD and Intel. A value that a driver doesn't give is left out, never guessed. A card that is turned off to save power isn't asked, because that would wake it up. One that could turn itself off and has nothing to do is asked only every 30 seconds.
- **GPU** in the list is what the driver says about each program. For AMD and Intel cards the system shows this for your own programs only. The graph then says so where it depends on it. **Disk** is shown for your own programs only, because the system hides it for others. The processor's power needs your password once, on the page System info.

**Network use…** also shows what each program sends and receives. Linux itself only counts that for a whole network card, so the part that runs as the administrator counts the packets, and it needs your password for that.

- It looks at how long a packet is and at its two ends, not at what is in it. Who the other end is never leaves the admin helper: the page only gets numbers. Nothing is stored.
- "Of no program here" is what can't be put down to one: containers, virtual machines, a VPN such as WireGuard, and programs that were gone again within a quarter of a second.
- What programs on this PC send to each other isn't counted. With a VPN, the same data can count twice: for the program, and for the VPN that carries them.
- The numbers are read as long as the list of programs is visible and no step runs. When nobody reads them for half a minute, because of a long step, the view Services or another page, the counting ends, and the sums begin again.

## System info

**Sound** shows what plays and records now: the device, how loud it is, the sample rate, the format and the delay, from PipeWire or PulseAudio and from the sound card itself.

**Start and kernels** shows whether the PC starts with UEFI and Secure Boot, and which kernels are installed. It only looks. How long the last start took is on the page Startup.

**Graphics** has a page for each card. For an NVIDIA card with the maker's driver it shows everything that `nvidia-smi -q` says, as a list: versions, power, clocks, temperatures and their limits, memory, fans, the PCIe link, why the card slows down, the clocks it supports, and the programs that use it. Lines that the driver leaves empty are left out. It is a look at one moment: Rescan looks again, and **Live sensors** shows the main values every 2 seconds. It needs the program `nvidia-smi`, which some distros keep in a package of its own; without it the page shows a short list. The programs are never part of the text that you save.

**Health over time** draws one value a day for the free space, the wear of the drives, the temperatures and the time that the PC takes to start. A value is written down with each check-up and when you open that part. With "Also write them down while the app is closed", which is off until you tick it, the small part of the app that shows the alerts does that too. The values stay on this PC, for up to 800 days, and "Delete these values…" removes them. A drive's wear needs udisks 2.10 or newer.

These pages only read, also the one about the security chip (TPM). "Save as text" and "copy" leave out serial numbers, addresses, and the names of the PC and the account, unless you tick the box for them. Look at the text before you share it.

### Kernel settings

Everything that `sysctl` can show: what the kernel does with memory, files, the network and protection. The page says what a setting has now, which file sets it, and what it was before it was changed here.

- **Change…** tries the new value out first, except for the four settings under [Memory & limits](#memory--limits). Unless you confirm it within 30 seconds, the old one comes back by itself. "At each start" also writes it into `/etc/sysctl.d/99-tux-crew.conf`, a file that has only the settings from here. No other file is changed. Settings of a part of the kernel that is only loaded later, such as those of the firewall and of bridges, may not be there yet at that moment, and the question says so.
- **Put back…** takes the setting out of that file and gives the kernel the value from before.
- A value that protects the PC less than now gets a warning. So does one that the kernel doesn't take back before the next start.
- Some settings can't be changed here: those that the kernel only shows, those that aren't a value but do something at once, such as emptying a cache or deleting the counters, and those that decide which program the kernel starts by itself. The question that comes with a change can't know what each of the more than thousand settings does. Only change what you know, or what a guide that you trust asks for.

## Timers

Timers of systemd and lines of cron, those of the system and your own. You can start one now, and turn them off and on. "New job" makes one of your own, which runs with your rights: a timer of systemd in `~/.config/systemd/user`, or a line of cron. Such a timer only runs while you are signed in, and does what it missed at the next login. Only jobs of your own can be removed. The timer of this app's schedule is changed on the page Schedule.

## Default apps

Which app opens web links, email links, pictures, music, videos, PDF files, documents, folders and more for your account, and who decided that: you, the desktop or nobody. "Change…" lists the apps that say they can open such files. Choices that name an app that is gone can be repaired one by one or all together. The choices are kept where all desktops look for them, in `~/.config/mimeapps.list`.

## Gaming

The installed games of Steam, with their launch options and what they run with: the version for Linux, a compatibility tool that you chose, such as a version of Proton, or what Steam decides. Games that you added to Steam by hand are in the list too. It works with Steam from your distribution, as a Flatpak and as a Snap. With several of these, or with several accounts, a choice at the top says which one the page is about, and it begins with the one that was used last. Launch options belong to an account, the compatibility tool counts for all of them. The games of [Lutris, Heroic and Bottles](#games-of-lutris-heroic-and-bottles) are on the same page.

- Tick the games that you want to change, or "Tick all". While something is in the search field, "Tick all" only takes the games that fit it.
- **Launch options…** replaces what the ticked games have, adds to it, or removes it. What you type goes into Steam as it is, with one exception: where only settings and helpers are given that belong before the game, such as `gamemoderun`, the `%command%` that stands for the game is added. "Add" keeps what a game has: a setting that is there already gets the new value, and an option that is there already isn't doubled. Where an option is there several times, such as `+exec`, the new one is added. A game with a command line of its own, such as one with `;` or `&&`, is left out, and the page says so.
- **Compatibility tool…** chooses what the ticked games run with, or lets Steam decide again. The question warns you when a game has a version for Linux, which would be given up, and when its data was used with a newer Proton already.
- **[Gamescope…](#gamescope)** starts the ticked games with gamescope, changes its settings, or takes it away again.
- **Protontricks…** and **SteamTinkerLaunch…** open the views [Winetricks & Protontricks](#winetricks--protontricks) and [SteamTinkerLaunch](#steamtinkerlaunch) for the one game that is ticked.
- **ProtonDB**, the button at the right end of a game, opens the page about it on [ProtonDB](https://www.protondb.com), where players write how well the version for Windows runs on Linux. With "Show ratings from ProtonDB", the rating from there stands beside it: Platinum, Gold, Silver, Bronze or Borked, or that there are too few reports or none. Rest the mouse on it for what that means and for the number of reports. This is off until you tick it, because the website gets the number that Steam has for each of your games. An answer is kept for a week, and "Rescan" asks again for those that are older than an hour. Turning it off deletes the answers. Games that you added by hand have neither, because the website doesn't know them.

Before anything is saved, the question names the account and the Steam that it is about, where there are several, and shows for each game what it has now and what it will have. Steam keeps these settings in memory and writes them when it closes, so an open Steam has to be closed for that. The app does it in the way that Steam has for it, and opens it again afterwards. While a game runs, nothing is changed.

Only the few lines that need it are changed in Steam's files, and a file that has something unknown in it is left alone. The file as it was before stays beside it, with the ending `.before-tux-crew`. "Undo the last change…" gives the games back what they had, up to 20 changes back. Changes to a Steam or an account that is gone are passed over. What you changed in Steam since then stays.

### Games of Lutris, Heroic and Bottles

Where one of these programs is installed as well, or instead of Steam, "Games of" at the top of the page chooses whose games it shows. The list says what each game starts with: the version of Wine or Proton, its own options, its variables, and what stands in front of it. Options and variables that the program gives to all games are marked as such.

- **Settings of the games…** changes one of these for the ticked games: the version of Wine or Proton that they run with, the options, the variables, the program in front of them, or whether MangoHud and GameMode are on. The question shows for each game what it has now and what it will have. What the program doesn't let you choose for a game is named, and left out.
- In Bottles, the version belongs to a bottle, so it counts for all programs in it. So do MangoHud and GameMode, unless a program has a setting of its own for them. There is no field for variables: write them into the options, before `%command%`. Programs have to be added to a bottle in Bottles first.
- Another version of Wine or Proton can change the Windows data of a game. Most games go on with it, but a step back to an older version can fail. If the saved games matter to you, make a copy first.
- The program has to be closed for a change, because it could write its own settings over it. The app says so and closes nothing.
- Only the lines that need it are changed, and the file as it was before stays beside it, with the ending `.before-tux-crew`. "Undo the last change…" brings the old values back.
- Ratings, gamescope, game saves and leftover data are there for the games of Steam only.

### Controllers

The game controllers that Linux knows, over a cable, a receiver or Bluetooth: the level of their batteries, and what your account may do with them.

- **Try it…** shows each button and stick while you use it. Press each button once: one that answered keeps a colored edge, so what has none didn't answer. The four directions of the cross only light up while you press them. Move the sticks around their edge: the drawing shows how far they get in each direction. Nothing is stored. A running game and Steam react to it, too, so close them first.
- **Check the sticks for drift** looks for three seconds at how far the sticks and triggers are from their resting place while nobody touches them, and says what helps. **Let it shake** tries the motors.
- **Allow full access…** is for controllers that work, but whose light, motion sensors or touchpad Steam and games can't use. It holds for the models that are connected now, and the question names them. **Allow it…** beside "Virtual controllers" is for Steam Input, which shows games a controller that only exists as a program. That right lets every program that you start press keys and move the mouse as if you did it, so the question warns you. Both are rules in `/etc/udev/rules.d/70-tux-crew-controllers.rules`, both need your password, and both can be taken back there. Many distributions have a package with such rules for most controllers, and the page names it.
- A controller of the Xbox kind at USB that no driver works with is listed, too, with what is known about it, and so is the wireless adapter for Xbox controllers. Others without a driver can't be seen here.
- The page changes nothing about the assignment of buttons. Steam does that, or the game.

### Performance

[MangoHud](https://github.com/flightlessmango/MangoHud) shows numbers over a game, and can write down how long each frame took. Here you set that up, see the recordings, and compare two of them: before and after a change, or with two versions of Proton.

1. **Set up recordings…** says how a recording starts and ends: with a combination of keys, or by itself so many seconds after the game, and how long it takes. This goes into MangoHud's own settings, `MangoHud.conf`. The question names the lines that come, and those that are replaced or taken out. All others stay. Programs from Flathub have settings and folders of their own, or use those of the system if they may see them. So there is a choice for which ones it counts, and the question says when one changes over.
2. Turn MangoHud on for the game: with `mangohud %command%` in the launch options of Steam, or with "Settings of the games…" for the others.
3. Play, and press the keys where the recording should begin: the left Shift key and F2, if MangoHud's settings name no others. If you chose that it starts by itself, you don't have to. The recording is in the list afterwards. Tick one to see it, or two to compare them.

- Besides the frames per second on average, the page shows the slowest 1 % and 0.1 % of the frames, the hitches in each minute, how busy the processor and the graphics card were, and their temperatures. A game with a higher average can still feel worse when its slowest frames are slower, and the page says so then.
- For a fair comparison, record the same place in the game for the same time. The version of Proton is written down with a recording where that is certain, and **Write a note…** adds what you want to remember. Notes stay on this PC.
- If `log_interval` in MangoHud's settings is more than 0, it only writes down one frame now and then. Then the page doesn't say how slow the slowest ones were. Setting up recordings here sets it to 0, which means all frames.
- The newest 200 recordings are listed. Older ones stay in the folder until you delete them there.
- A file for a single game in MangoHud's folder, and `MANGOHUD_CONFIG` in the launch options, come before these settings.
- Deleted recordings are gone for good. The summary that MangoHud writes beside one goes with it.

### gamescope

[gamescope](https://github.com/ValveSoftware/gamescope) is a program of Valve that gives a game a screen of its own, in a window or as large as the display. The game can run in a smaller size there and be scaled up, with a limit for its frames. It stands before the game in its launch options, and "Gamescope…" writes that line for you. When all ticked games have the same settings, the fields show them. Everything else in the launch options stays, and the question shows the whole line before anything is saved.

| Field | What it does | Option |
|---|---|---|
| Size on the display | How large gamescope is. It begins with the size of your largest display. Empty means 1280x720 | `-W`, `-H` |
| Size of the game | How large the game is in there. A smaller size is faster and gets scaled up | `-w`, `-h` |
| Frames per second at most | A limit for the game | `-r` |
| At most in the background | The same while another window is in front. Only in a session with X11, or with `--backend sdl` under Other options | `-o` |
| Window | Fills the display, or a window without or with a frame | `-f`, `-b` |
| Scaling | How the picture gets to its size: by itself, in whole steps, with black bars, with the edges cut off, or stretched | `-S` |
| Filter, Sharpness | How it is scaled up. FSR, NIS and SGSR also sharpen, from 0 (sharp) to 20 (soft). They work with the graphics cards of every maker | `-F`, `--sharpness` |
| HDR, Variable refresh rate | Only in a session with Wayland. Both also have to be on in the display settings of the desktop | `--hdr-enabled`, `--adaptive-sync` |
| Numbers of MangoHud | Shows them with the program `mangoapp`. `mangohud` is then taken out of the launch options, because the two get in each other's way | `--mangoapp` |
| Keep the mouse in the game | For games where the pointer leaves the window or the camera stops turning | `--force-grab-cursor` |
| The game gets all keys, also Super | The desktop doesn't react to its shortcuts then. Only in a session with X11, or with `--backend sdl` | `-g` |
| Other options | Any other option that `gamescope --help` names, such as `--backend sdl` | |

- gamescope doesn't start a game with an option that it doesn't know, and older versions know fewer. So the app compares the names of all options with what `gamescope --help` says on your PC. It doesn't check what you write behind the name of one under Other options.
- Without gamescope on your PC, the page says how to get it, and only takes it away from games. Fedora, Arch, openSUSE and Ubuntu 26.04 have the package `gamescope`, Debian 13 doesn't.
- Steam from Flathub needs the add-on `org.freedesktop.Platform.VulkanLayer.gamescope` in the version of its runtime, and the page has the command for it. Its makers say that it only works together with compatibility tools from Flathub. Which options it knows can't be compared there. The Snap of Steam has no gamescope.
- A game with a command line of its own, such as one with `;` or `&&`, is left out, and the page says so.

### Compatibility tools

"Get a compatibility tool" is a menu with programs that help games run and that neither Valve nor your distribution makes. Choose one, say which program on this PC should get it, and press "Download…".

| Tool | What it does | For |
|---|---|---|
| [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom) | Proton with more fixes for games. The usual choice | Steam, Heroic, Bottles |
| [SteamTinkerLaunch](https://github.com/sonic2kk/steamtinkerlaunch) | A window before a game starts, with settings for Proton, mods and helpers | Steam |
| [Proton-Tkg](https://github.com/Frogging-Family/wine-tkg-git) | Proton with many patches. Its new builds are only for people who are signed in on GitHub, so what you get is an old one | Steam, Heroic, Bottles |
| [Luxtorpeda](https://codeberg.org/luxtorpeda/luxtorpeda) | Old games with engines made for Linux | Steam |
| [Boxtron](https://github.com/dreamer/boxtron) | DOS games with the DOSBox of your system. Not developed any more | Steam |
| [Roberta](https://github.com/dreamer/roberta) | Classic adventure games with the ScummVM of your system. Not developed any more | Steam |
| [NorthstarProton](https://github.com/R2NorthstarTools/NorthstarProton) | For Titanfall 2 with the mod Northstar, whose people recommend GE-Proton by now | Steam |
| [Steam-Play-None](https://github.com/Scrumplex/Steam-Play-None) | Runs a game's own version for Linux as it is | Steam |
| [Wine-GE](https://github.com/GloriousEggroll/wine-ge-custom) | Wine with fixes for games. It has ended, GE-Proton does that job now | Lutris, Heroic, Bottles |
| [Lutris-Wine](https://github.com/lutris/wine) | The Wine that Lutris came with for years. There are no new versions | Lutris, Heroic, Bottles |
| [Kron4ek's Vanilla Wine-Builds](https://github.com/Kron4ek/Wine-Builds) | Wine without changes, for every distro | Lutris, Heroic, Bottles |
| [DXVK](https://github.com/doitsujin/dxvk), [DXVK async](https://gitlab.com/Ph42oN/dxvk-gplasync) | Direct3D 8 to 11 with Vulkan. D8VK is a part of it by now. The async one is not for online games with a protection against cheats | Lutris, Bottles |
| [VKD3D](https://github.com/HansKristian-Work/vkd3d-proton) | Direct3D 12 with Vulkan | Lutris, Bottles |

- The app asks the page of the project for the newest version. The question then says how large it is, if the project tells that, where it comes from, where it goes and what it needs from your system. A version that its own makers call broken in the title is left out, and the question says so.
- The file is compared with the checksum of the project. Some give none, and the question says that too. Then it is unpacked into the folder where the program looks for such tools. Versions that you have stay, except for the tools that only have one folder: there, a new version replaces the old one. That doesn't happen while a game runs, nor with a folder on your never-touch list.
- After that, you can give a tool for Steam to the ticked games right away, with "Compatibility tool…".
- For a Steam from Flathub, some tools need programs that its sandbox can't reach. Where Flathub has an add-on with everything in it, the app offers that one instead.

### Winetricks & Protontricks

Some games and programs for Windows need parts of it that Proton and Wine don't have, such as Visual C++, .NET, a DLL of DirectX or the fonts of Microsoft. [Winetricks](https://github.com/Winetricks/winetricks) gets them. For games of Steam, [Protontricks](https://github.com/Matoking/protontricks) runs Winetricks with the version of Proton that the game has. This view is a window for both, and it is there with Steam or with Wine.

- **Windows data of** chooses where: a game of Steam that has started with Proton at least once, the usual folder of Wine, or a folder that Winetricks has made. "Another folder…" takes any other, such as that of a game in Lutris, Heroic or Bottles. If it belongs to a game of Steam, Protontricks does the work. If it belongs to a game of one of the others, Winetricks works with the version of Wine that this game has. Where that is a version of Proton, or a Wine that isn't here any more, nothing is done, because any other Wine could damage the data. Lutris and Heroic can start Winetricks themselves for such a game, and Bottles has the page "Dependencies" for it. "New…" makes a folder with a Windows of its own for a program that isn't from Steam.
- The list has what your version of Winetricks knows, in groups: what games need most often, components, fonts, settings such as the version of Windows, and its programs and benchmarks. What Winetricks has installed there already is marked.
- **Install…** installs what is ticked. The installers normally ask nothing, so your "y" accepts the terms of their makers. With "Show the windows of the installers", you go through them yourself. Afterwards the page looks at what is really there, and says so if something is missing.
- Winetricks compares a file with a checksum, if it knows one. If that doesn't fit, it only says so in the output and goes on, so the app stops it at that line. The installer can have started by then. For some components it knows no checksum, and says that in the output too. A few it can't download at all: then it opens the website and the folder where the file has to go, and ends with an error.
- **DLL of a mod…** says which file a program takes for a DLL: the one beside the game, as many mods need it, the one of Wine, or none.
- **Wine's settings**, **Registry**, **Uninstall programs** and **Run a program…** open the windows of Wine for these data, and any program for Windows. Such a program can reach all files that you can reach.
- Winetricks can't take back what it has installed. Make a copy of the [game saves](#game-saves) first. While a game of Steam runs, nothing is done with its data. For data of Wine nobody can tell, so close the programs that use them first.
- For a game that starts with SteamTinkerLaunch or another tool that isn't a version of Proton, Protontricks can't do anything, and the page says so.
- What is missing is named, with a button that installs it where your distribution has it: `winetricks` for Wine, `protontricks` for Steam. Arch itself has no Protontricks. Protontricks from Flathub works too, and brings a Winetricks of its own.

### SteamTinkerLaunch

[SteamTinkerLaunch](https://github.com/sonic2kk/steamtinkerlaunch) runs between Steam and a game. It has more than 180 settings for each game: the version of Proton, options for the game, GameMode, MangoHud, ReShade, Special K, effects of vkBasalt, programs that run before and after the game, and mods with Vortex or Mod Organizer 2. This view shows and changes them all.

- The app can download it, see [Compatibility tools](#compatibility-tools), or it comes from your distribution. Before its first run it has no settings, and "Let it make them…" does that run without a game.
- It needs yad 7.2 or newer. Debian 12, Ubuntu 22.04 and 24.04 have an older one, and with that no game starts with SteamTinkerLaunch. The page says so, and "Let it download one…" has it get a newer one for itself, on PCs with a processor of Intel or AMD.
- **Settings for** chooses a game, or SteamTinkerLaunch itself: its own settings, which count for all games.
- A game only uses these settings when it starts with SteamTinkerLaunch. The page says whether it does. **Start it with it…** makes it the compatibility tool of a game for Windows, and puts it into the launch options of one with a version for Linux. **Start it without…** takes it away again. The question shows what changes in Steam. Protontricks can't work with a game that starts with it.
- **Show** has what is changed most often, what isn't as usual, or all of them. The names in capitals are those that SteamTinkerLaunch uses in its files and its help. The texts of the less common ones are its own, in English.
- **Save…** has SteamTinkerLaunch write what you changed, one command for each setting, and looks afterwards whether it did. **The same for the … other games that have settings** gives the changed settings to every game that has some already.
- **Its own menu**, **Vortex…** and **Mod Organizer 2…** open its windows. It downloads and installs the two first if they aren't here, from their makers.
- It can't store quotation marks, so the app doesn't take them. The key for SteamGridDB isn't shown, because every program on the PC could read it in the command that saves it. Enter that one in its own menu.
- With the Snap of Steam it doesn't work. For a Steam from Flathub, there is an add-on.

### Game saves

What the games of Steam keep for you: saves and settings, with their size, the day of the last change and the last copy. For a game made for Windows, they are in the folder that Proton has made for it, and that folder goes when somebody deletes the game's Proton files. Steam Cloud covers only some games. The page says for which ones it has taken files from this PC.

- **Choose the folder for copies…** first, best on another drive. The app makes the folder "Tux Crew game saves" there.
- **Back up now…** and **Back up all…** make one file for each game, a normal `.tar.gz`. A game that hasn't changed since the last copy gets no new one. The newest 5 stay, and of the older ones the last of each month, for 12 months.
- **Bring saves back…** puts the files in place as they were on the day that you choose. Before the question you see which files are replaced and which are made anew. What is there now is copied first, and files that aren't in the copy stay. Games that share one folder of Windows data are named before the question, because their saves go back as well. A file only goes where this game keeps its saves: anything else in the copy is left out, and the page says so. On another PC, install the game and start it once before.
- No list says which file is a save. So the copy has everything from the folders for the user's files, without caches and logs. A game with more than 1 GB there is only copied when you choose it yourself, because that is often mods. One with more than 50,000 files can't be copied here. Where the folder of the user in the Windows data is a link to another place, what is there isn't copied, and the page says so. Wine makes folders such as Documents links to your own ones. There, only a folder with the name of the game is copied.
- The page Schedule can make the copies by itself, once the folder is chosen.

### Leftover game data

What removed games have left in Steam's folders: their shader caches, which Steam makes again, and the folders of Proton, which can hold the only copy of your saves. Nothing is ticked. The folders of Proton are in a group of their own, and what can hold saves without a copy is asked about twice. Under each of them stands which saves were found and whether they have a copy. If it isn't certain which games are installed, because a list can't be read or a drive isn't connected, nothing is listed at all. The schedule doesn't offer this.

Connect every drive and memory card with games before you look. Steam can take a card off its list when you take it out, and then its games look uninstalled. The app remembers the libraries that it has seen when it was started, when you opened the page Gaming, and when the schedule ran, and asks about one that is missing. It can't know of one that was never there at such a time.

### Memory & limits

Four settings of the kernel that games and their launchers can profit from. They count for the whole PC, and work the same way as under [Kernel settings](#kernel-settings), with "At each start" and "Put back…". Nothing can stop working by the values that this page takes, so they count at once, without a trial.

- **How early memory moves to swap** (`vm.swappiness`, 0 to 200). With a low number, games stay in memory for as long as possible. Whether low or high is better depends on where the swap is, on a drive or in compressed memory (zram), and the page says which one this PC has.
- **Files that can be watched, watchers for each user, and changes that can wait** (`fs.inotify.max_user_watches`, `max_user_instances`, `max_queued_events`). Game launchers, mod managers and Windows games in Proton can need more than the system allows, and then say "no space left on device" or "too many open files".

## Power

- The power profile, see above.
- **Batteries**, with the level at which charging stops, where the hardware can do that. Root writes a rule that sets it again at each start (`/etc/tmpfiles.d/tux-crew-battery.conf`). Setting it to 100 % removes the rule.
- **TLP**: the settings for mains power, for the battery, or whichever fits.
- **What keeps the PC awake**, and which program says why.
- **powertop**, if it is installed, measures for ten seconds what uses power. The settings that it proposes are only shown.

### Sleep

The last 12 times that the PC slept in the last 30 days, for how long, what woke it, and why it couldn't sleep or didn't come back, as far as the log of the system says so. If your account may not read that log, the page says it.

- **What woke it** is known for the last time since the start of the PC only, and not each device leaves a note. Where it isn't certain, the page says what is likely, or that it isn't known.
- **What can wake the PC** lists the devices at USB and PCI that may do that, such as a keyboard or mouse with a cable or receiver, the network card and the controllers of USB. The lid, the built-in keyboard and the charger of a laptop aren't in it, and can't be changed here. **Keep it from waking the PC…** and **Let it wake the PC…** change that with a rule in `/etc/udev/rules.d/70-tux-crew-wake.rules`, which holds after each start, and can be taken back there. For something at USB, it holds for all devices of that model. What is connected to a device that you keep from it, such as a keyboard at a USB controller, can't wake the PC any more either. The power button always can. **Take it back…** removes the rules for devices that aren't connected any more.
- **Wakes the PC at a set time** shows the timers of the system that may do that. If there are none, it says whether a program has set the clock of the mainboard.
- **How this PC sleeps:** deeply (S3) or lightly (s2idle), and what that means. This is only shown.
- **NVIDIA:** depending on how it is set up, the driver of NVIDIA needs three services of its own to sleep and wake up in order. Where it counts on them and they are off, the page offers to turn them on. Everywhere else, they don't matter.
- The page never sends the PC to sleep.

## Drives

Mounting, unmounting, unlocking and safe removal go through `udisks2`, the service that your file manager uses too. What the system itself needs can't be taken away, erased or encrypted. LVM is only shown.

**Self-test:** drives can test themselves. The short test takes about two minutes and looks at a small part, the long one reads the whole drive, which can take hours. It runs inside the drive, so you can go on using the PC and close the app. It deletes nothing. The page says how the last ones went, and what to do when one found a fault. It needs smartmontools and your password. Many USB adapters don't pass the test on.

Several of the steps below erase a drive. Then the question says what is on it, a second question follows, and the part that runs as the administrator looks once more by itself: at whether it is still the same drive, and whether the system uses it.

### Encryption

- **Encrypt…** sets up a drive or a part of one, built in or plugged in, with a password (LUKS 2) and an empty file system. **Everything on it is erased.** The drive that the system runs from can't be encrypted here, or in any other way while it runs: that is chosen when Linux is installed.
- After that, the drive opens with "Unlock…", or with a click in the file manager. Other Linux PCs can open it too, Windows can't.
- **Passwords…** changes one, adds another one, or removes one. It is only removed when another one opens the drive, so that you can't lock yourself out. A drive that this PC opens without a password, such as with its TPM, hides whether the other one is right, so none is removed there.
- Without the password, nobody can bring back the files. The app doesn't keep it. It reaches `cryptsetup` over a pipe, and is in no command, log or history.
- The page makes no copy of the start of the drive (the LUKS header). If that part of the drive breaks, the password alone doesn't help, so have a backup of the files.

### Rescue its data

For a drive that fails: `ddrescue` copies what can still be read into a file on another drive, or onto another drive, which is erased. It takes the good parts first and then tries the bad ones again. The failing drive is only read.

- It can take days. You can stop it at any time: start the same copy again, and it goes on there. A map in `/var/lib/tux-crew/rescue` remembers where it was. Only a copy of a drive without a serial number, or onto one, has to begin again, and the question says so.
- A copy into a file is an image of the whole drive. It needs as much space as the drive has, and goes to a drive that isn't formatted with FAT.
- After a copy onto another drive, both have the same ids. Take the failing one out before the next start of the PC. Don't open the copy before it is complete.
- If files on it are worth a lot of money to you, don't try at home: each hour that a broken drive runs can make it worse, and there are firms for that.

### At each start (fstab)

What is mounted when the PC starts, from the files `fstab` and `crypttab`.

- **Add a drive…** mounts one in a folder of its own at each start, below `/mnt`, `/media` or `/srv`. "Mount at each start…" on the page Drives leads there with the drive filled in.
- The lines of the system are only shown: a mistake in one of them can keep the PC from starting. Lines for other drives, also your own ones, can be changed, turned off and taken out. A line with a password in it can be turned off and taken out here, and is only changed by hand.
- Each new line has the option `nofail`, so that the PC also starts when the drive isn't there.
- A line for a place below a folder that isn't root's alone can be turned off and taken out here, but only be turned on again by hand.
- The file is checked before it is saved, and the line is tried out right away. If it doesn't work, the file is again as it was. The earlier versions are kept in `/var/lib/tux-crew/fstab`.
- `crypttab` is only shown, if your account may read it. On many systems only the administrator can, and then the page says that its lines are missing.

### RAID

Several drives that work as one, with `mdadm`.

- **New RAID…** makes one of free drives, which are **all erased**: RAID 1, 5, 6 or 10, where files stay when a drive breaks, or RAID 0, where they are gone then. The question says how much space there will be.
- **Add a drive…** and **Take the drive out…** replace a broken one. The drive that you add is **erased**. A drive whose loss would cost files can't be taken out.
- **Check it…** has all drives read and compared. **Start it…** is for one that didn't start by itself because a drive is missing, and **Stop it…** closes one without losing anything. **Delete it…** erases it.
- The page writes nothing into `mdadm.conf`: the system finds the drives by what is on them. To mount a RAID at each start, add it under "At each start".
- RAIDs that the mainboard has set up are only shown.
- A RAID isn't a backup. What you delete is gone on all drives at once.

### Server drives (iSCSI)

Drives that a server or a NAS lends to this PC over the network. For the PC, they are like drives that are built in.

- **Look on a server…** asks an address for its drives, and **Connect…** connects one, with a name and a password if the server wants them. "At each start" connects it again when the PC starts.
- Never use one from two PCs at the same time, unless its file system is made for that: that destroys the files.
- To mount one at each start, add it under "At each start". Its line gets the option `_netdev`, so that the PC waits for the network first.
- It needs `iscsiadm` (package `open-iscsi`, on Fedora `iscsi-initiator-utils`).

### VeraCrypt

A window for the command line version of VeraCrypt. A volume is a file, or a whole drive, that is encrypted and opens like a drive once you type its password. VeraCrypt on Windows and macOS opens the same volumes, if they have the file system FAT or exFAT.

Nearly only Arch and its relatives have VeraCrypt in their own sources, because of its license. Its makers have packages for many other systems on [their website](https://veracrypt.io/en/Downloads.html). The one with "console" in its name is enough here. The app neither contains nor downloads it.

- **Open a volume…** asks for the password, and for the PIM and the keyfiles if it has some. Its files are then in a folder that the list names, such as `/media/veracrypt1`. This step needs the administrator, and so does everything with a volume on a drive.
- **New volume…** makes one in a new file, which never replaces another one, or on a drive. **Everything on that drive is erased.** You are asked twice, and the drive that the system runs from is never offered.
- **A hidden volume** lies in the free space of another one and has its own password: the one you type decides which of the two opens, and nobody can tell from the outside that there are two. What you write into the outer one later can destroy the hidden one, unless you open it with "Protect the hidden volume in it".
- **Change a password…** also changes the PIM, the keyfiles and the hash. **Header…** saves the small part at the beginning that the password opens, or brings it back after damage. An old copy opens with the old password, so delete it when you change that.
- **New keyfile…** makes a file with random content that a volume can ask for, beside its password. If it is lost or changes, whatever it opens stays shut for good.
- **Close…** works once no program uses the files any more. An open volume stays open when the app is closed.
- Passwords, PIMs and the names of keyfiles reach VeraCrypt over a pipe. They are in no command, log or history, and the app doesn't keep them. Nor does it note which volumes you have.
- A drive with a volume looks like an empty one: VeraCrypt leaves no sign on it. The list of drives to open therefore has those without anything known on them.
- Volumes from the time of TrueCrypt don't open with VeraCrypt 1.26 and newer, and whole systems that are encrypted with it can't be opened here.

### Recover files

[PhotoRec](https://www.cgsecurity.org/wiki/PhotoRec) finds files that were deleted, and [TestDisk](https://www.cgsecurity.org/wiki/TestDisk) finds partitions that are gone. This view is a window for both.

**Stop using the drive first.** Everything new on it can go over what was deleted. And look into the Trash, your backups and restore points before: there, files still have their names.

- **Recover deleted files…** reads a drive, a partition or an image, and looks for what files of the chosen kinds begin with. Such files have no names and no folders any more. Files that were in several pieces on the drive come back damaged or not at all.
- What is found goes into a new folder, in a place that you choose. **It can't be on the drive that is searched**, also not through a link or an encrypted part of it, and the admin helper looks at that once more by itself. The search ends before that place is full.
- The page says how good the chances are. On an SSD they are small: the system tells it what was deleted, and it soon empties these places. What btrfs has compressed can't be found this way, and an encrypted drive has to be unlocked first.
- **Recover from an image…** does the same with a file that has all of a drive in it, such as the one that [Rescue its data](#rescue-its-data) makes. For a drive that is failing, that is the better way.
- **Look for lost partitions…** changes nothing. The quick search looks at the usual places, the deep one reads all of the drive. What is found and isn't in the table of the drive is listed.
- **Put it back…** writes a line for that partition into the table again, after a warning and a question. Nothing in the partition is changed. The table from before is saved first in `/var/lib/tux-crew/tables`: as a text, or as an image of the start and the end of the drive where the table can't be read any more. If the second copy of the table at the end of the drive still has the partition, all partitions of that copy come back.
- Partitions within an extended one, and those at a place that belongs to another partition now, are only named. TestDisk can put them back by hand, in a terminal. The drive that the system runs from isn't changed.
- Both programs get only the right to read the drive, and run with your rights and not as the administrator.
- A search for files can be stopped, and what was found until then stays. A search for partitions has to run to its end: when it is stopped, there is no result.
- What a search for partitions found stands on the page until you close the app.

## Write a USB stick

Writes the image of a system, a file that ends with `.iso` or `.img`, to a USB stick or a memory card, so that a PC can start from it.

1. **Choose the image…** "Check the image…" leads to the [check of downloads](#virus-scan), which compares it with what its maker has put online. After a right result there, a button leads back here.
2. Tick the stick, and press **Erase and write…** The question says what kind of drive it is, how large it is and what is on it.
3. After your yes and a second one, the image is written. Then the whole of it is read back and compared.

**Everything on the stick is gone after that.** So only drives are listed that come in from outside, through USB or a card reader. The drive that the system runs from, built-in ones, and one that the system uses are never offered, and the admin helper looks at all of that once more by itself. If another stick is in the place of the one that you chose, nothing is written. Something that is open on the stick, such as an unlocked encrypted part, has to be closed first.

The app writes the image as it is. That is right for nearly every Linux system. An image that is only made for DVDs, such as the one of Windows, is refused, because no PC would start from the stick. Windows has the Media Creation Tool for that.

## Network

- It needs NetworkManager, which most desktops use.
- **Encrypted DNS** hides the names that this PC looks up from your provider and the network. The service that looks them up sees them instead. You choose one from the list or your own. It needs `systemd-resolved`. If no name can be looked up over this connection after the change, the old setting comes back by itself. A connection that isn't in use can't be tried, and the page says so.
- **A made-up Wi-Fi address** keeps places from recognising this PC. Networks that only let known devices in then shut it out.
- **VPN** files of WireGuard and OpenVPN can be added. They are only used when you connect them.
- Networks that want a name or a certificate, as in companies and universities, have to be connected once in the settings of your desktop.
- Forgetting a connection deletes its password and settings.
- **New VLAN…** and **New bond…** set one up. A VLAN is a network of its own in the same cable, with a number that the switch or the router has to know. A bond makes several network cards work as one: one takes over when another fails, or all share the work. Some of these ways also have to be set up in the switch, and the form says which.
  - They connect right away. If that doesn't work, because no address comes or the way out doesn't answer, everything is put back: the earlier settings, and the cards with their own connections.
  - The network can be gone for some minutes meanwhile. If you are signed in from another computer, that can cut you off.
  - On Ubuntu, a bond can't have a card that is used first: the program that keeps the connections there can't store it.

## Mobile modem

The internet and text messages over a modem with a SIM, built in or as a USB stick. It needs ModemManager, and NetworkManager for the internet.

- **Mobile internet…** connects with the access point (APN) that your provider names. Without one, it is looked up. The connection that is there stays until the new one works.
- **2G to 5G…** chooses which kinds of networks the modem uses.
- **PIN of the SIM…** unlocks the SIM, changes its PIN, or turns the question for it off and on. The page says how many tries are left. A wrong PIN is tried once only. The PIN goes straight to ModemManager and is in no command, log or history.
- **New message…** sends a text message. What it says isn't in the live output, a log or the history, and neither is what arrives. Messages and connections can cost money, above all abroad.
- Calls, codes such as `*100#`, GPS and the modem's firmware aren't part of it.

## Network check

It follows the way out step by step and says at which one it ends: this PC and its cable or Wi-Fi, the router, the internet behind it, the names (DNS), and web pages. It changes nothing. It asks your router, the public DNS servers 1.1.1.1 (Cloudflare) and 9.9.9.9 (Quad9), Cloudflare also at its IPv6 address where the PC has one, looks at the first steps of the way there (`tracepath`), looks up `github.com`, and opens a small test page of GNOME (`nmcheck.gnome.org`) to notice networks that want you to sign in. Those see your network address, like any website.

A router that doesn't answer to a ping isn't broken. The page says so and goes on. Where your session goes online through a proxy, the page says that it can't look through it.

## Devices & ports

Who is in your network, and which ports are open there. `nmap` finds that out, and `ncat` tries single ports. The commands and all that they say are in the live output.

- **Find devices** calls at every address of your network. It starts right away if there is only one network and it isn't very large, and otherwise asks which one. Some devices don't answer it, such as phones that sleep. If the network knows that they are there, they are listed all the same, as quiet ones. Once there is a list, **Rescan** does the same. Names come from your router, and the maker from the number of the network card. Phones and laptops often make that number up, and then nobody knows the maker.
- **Scan ports…** looks at the ports of a device, a range or a network: the 1,000 or 100 that are used most, all, or those that you name. It can also find out which programs answer. Two things need your password, because only the administrator may do them: UDP, and guessing the system. For each port, the list says what it is mostly there for, and a web page behind one can be opened.
- **Try a port…** connects to one port with `ncat`, to see whether something answers. It can also send text, encrypted or not, and shows what comes back. With TLS, the certificate isn't checked. It ends when the other side closes the connection, or when nothing more came for 10 seconds. What you send stands in the live output, so leave out passwords. Some devices cut an encrypted connection instead of closing it. `ncat` 7.98 and newer then only says "Input/output error", and their answer is lost.
- **Wait for a connection…** takes connections to a port of this PC and shows what others send, until you stop it. That is a good test of whether a firewall or a router lets something through. While it runs, everybody who reaches this PC can connect, unless you name an address. Over UDP, it stays with the first one who sends something. The app doesn't open the port in the firewall.
- An open port isn't a fault by itself: a printer or a NAS needs some. One that you can't explain is worth a look at the settings of that device.
- **Only scan what is yours, or whose owner agreed.** For addresses that aren't in a private network, the app asks first. Others can take a scan as an attack, and in many countries it isn't allowed.
- At most 65,536 addresses can be searched in one go, and the ports of 1,024. Ports of all devices in a network can take many minutes, and UDP much longer. **Stop** ends a scan at any time.
- What is found is only kept until the window is closed. It is in no file, log or history.
- Scripts of `nmap`, sending files and running programs with `ncat` aren't part of it.

The programs are in the packages `nmap` and `nmap-ncat` on Fedora and its relatives, `nmap` and `ncat` on Debian, Ubuntu and openSUSE, and both in `nmap` on Arch and its relatives. On openSUSE Leap 16, their source `repo-non-oss` is off by default, and the page has the command that turns it on.

## Printers

Which printers there are, what they print, and why nothing comes out, such as no paper or a printer that was stopped after an error. You can start a printer again, clear what waits, take one document out, choose the default printer for your account, and restart the print service. Printers are added and set up in the settings of your desktop. It needs CUPS, which most desktops use.

## Bluetooth, Date & Time

- **Bluetooth** is listed where the PC has it. Finding devices takes some seconds. Only pair what is yours: some devices can type and move the mouse after that.
- **Date & Time** sets the time zone and the clock, over the network or by hand. It needs systemd. With the clock of the mainboard on local time, as Windows does it, the page says what that means.

## Installed apps

- The page lists the apps in your app menu that came as a package, and all Flatpak and Snap apps. Apps that somebody put there by hand and AppImages aren't listed, because nothing on the PC knows which files are theirs.
- **Uninstall…** shows the whole list first: every package that would go, other apps that would go with it, and what was found in your home folder.
- Packages that only this app needed go too. Packages that nothing needed before stay, because they have nothing to do with it.
- It refuses when the list has something that the system needs, such as the desktop, the network or the package manager.
- Files in the home folder are found by their names. You are asked about the cache and dead menu entries together, and about each folder with settings and data on its own. They only go once the app itself is gone.
- Settings that a package keeps in `/etc` stay.

Flatpak and Snap apps have more:

- **Older version…** goes back to one that still exists: for Flatpak, what the source of the app keeps, and for Snap the one that is still on this PC. Hold its updates then, or the next one brings the newer version back.
- **Hold updates…** keeps an app as it is until you allow updates again. It gets no security updates in that time.
- **Permissions** leads to what a Flatpak app may reach, or shows what a Snap app may do, and turns that off and on.
- **Channel…** and **Snap update times…** are for Snap: finished or newer test versions, and when Snap looks for updates.

## Get new apps

Finds Flatpak and Snap apps that you don't have yet, and installs them. Write a name, or what the app should do, best in English.

- **Before it is installed**, you see who made it and whether the store has checked that, the version, the licence, how much has to be downloaded and, for Flatpak, what the app can reach without asking. Snap only says that after the installation. An app that nobody looks after any more, one without a sandbox and one from a source that isn't checked get a warning. If the store has another app there by the time you say yes, nothing is installed.
- **Stop the installation** ends it while it is still on its way.
- **For whom:** a Flatpak app can be for everybody on this PC, which needs your password, or only for you, if its source is there for both. Snap apps are always for everybody.
- **Flathub** is the largest source for Flatpak apps. If it isn't one of yours, the page offers to add it, after a question.
- Packages of your distribution aren't in the list. The app store of your desktop has those.

## Sandboxes

What you download and start yourself can read and delete all that you can: your pictures, the passwords in your browser, your keys. In a sandbox it can't. The part "Sandboxes" starts an AppImage, a program or a script with Bubblewrap (package `bubblewrap`).

- The program sees the programs of the system, which it can't change, and a home folder of its own, which is empty at first. It doesn't see your files, other programs that run, or what is on the drives. It can find out the name of your account, where the folders are that you share with it, and which drives the PC has.
- You choose for each one what it may reach: windows, the network, sound, the graphics card, the other files in its folder (not for an AppImage, which has all it needs in itself), and folders that it may read or change. These lie at `/shared` inside. If such a folder becomes a link to another place later, the program doesn't start until you have allowed that place.
- "Keep what it saves": its home folder stays for the next time. Otherwise it forgets everything when it ends.
- The sandbox can go into the app menu, and then starts from there. "Start and listen" shows what the program prints, which helps when it doesn't open.
- An AppImage is unpacked for that, in a sandbox as well, and then takes up two to three times its size as well.

What you should know:

- It makes it much harder for a bad program to do harm, but it is no guarantee. A hole in the kernel can be a way out. Don't start something on purpose that you know is a virus.
- **Windows:** with Wayland, programs can't see what you type in others. On Sway, Hyprland and similar desktops, they can still take pictures of the screen and read the clipboard. With X11, each program can see what you type in all others and take pictures of the screen, also out of the sandbox. So choose X11 only if a program doesn't open without it.
- **Online** means everything on the network: the internet, other devices at home, and what listens on this PC itself. The screen of X11 and some programs of the desktop listen there, too. From Linux 6.12 on, the app keeps those from the program. With an older kernel it can't, and then the page says so.
- **Sound** includes the microphone, and what other programs play, such as the other side of a call. The sound service takes many commands, so only allow it for a program that you trust a little. **The graphics card** also shows the program what is built into your PC.
- It can't use cameras, controllers, notifications, the trash or the file picker of the desktop. Some programs don't work without them, and programs with a sandbox of their own, such as browsers, often don't start in another one.
- Apps from Flathub and the Snap Store have a sandbox already, see "App permissions". On systems without all that Snap needs for it, such as Fedora, Arch and openSUSE, a Snap app still reaches some of what you take from it. The page says so there.
- On Ubuntu 24.04 and newer, the system itself stops Bubblewrap unless a rule of AppArmor allows it. The page then shows the commands for that.

## Software sources

Where the package manager and Flatpak get programs and updates from, who runs each source, whether its packages are checked and whether the way to it is encrypted. You can turn most sources off and on, but not on Arch and its relatives, and not those of the distribution itself. What you installed from one stays, but gets no more updates while it is off.

**Remove…** takes a source out for good. A copy of the old file is kept in `/var/lib/tux-crew/removed-sources`, readable only by the administrator, because there can be a password in it. A source of your distribution can be removed too, after a warning: without it there may be no more updates, not even against security holes. Some can't be removed here, and the page says why: one of Flatpak that something is still installed from, one that another program would set up again, and one that shares a file with sources of the distribution.

## Move to a new PC

For another PC, or after a fresh installation: a file with the names of your apps, and what of it is still missing where you open it.

- **Save a list of your apps…** writes down the packages that you asked for, without those that only came along with others, the Flatpak and Snap apps, and the sources that you added. Keep the file on another drive or in your cloud. Your files, settings and passwords aren't in it. For those, there are [Backups](#backups) and [Settings in a file](#settings-in-a-file).
- **Open a saved list…** on the other PC compares it with what is there. Nothing is ticked for you. Sources come first, because apps can come from there, then Flatpak, Snap, apps from packages, and other packages such as tools for the terminal.
- **On the same distribution**, nearly everything can be found again. What came from a downloaded file (.rpm, .deb), what was built on the PC, and AppImages, you have to get yourself. AppImages aren't in the list.
- **On another distribution**, Flatpak and Snap apps fit. Packages fit as far as they have the same name there: what doesn't exist is left out, and you see the full list before anything is installed. The sources of the old one don't fit, and the page names them.
- A source of packages is only set up when its address is a safe one (https), its packages are signed, and its key is there: in the file, or at the address that the source names. What needs a password or an access key, what is made for another version of the system, what may only give certain packages or comes before others, what the distribution has but doesn't turn on by itself, such as CRB or backports, and everything else that the app can't do, is listed under "By hand". So are the names of files with sources that only the administrator could read on the old PC: what is in them isn't in the list.
- The address of a source can have a key in its path, which nobody can tell from any other folder. If you pay for one, or it is from your work, look through the file before you give it to somebody.
- Open only lists that you made yourself. Whoever runs a source can bring anything onto the PC with an update.

## The never-touch list

- **A folder**: nothing in it is deleted. A cache or something in the Trash that has such a folder inside stays as a whole.
- **A browser**: it disappears from the page Privacy, and nothing else deletes its files.
- **An app**: its settings and data in your home folder stay. No step removes its package. If the app is there twice, such as from a package and from Flathub, both are protected. If a cleanup of packages would take one along, that step does nothing and says so.
- It holds for every step of this app, scheduled runs included, and the part that runs as root checks it by itself. Admin steps that run without asking use the list as it was when you saved the schedule: after a change, save the schedule again. The page reminds you.
- If the list can't be read, the app deletes nothing at all until you start a new one.
- System updates still bring new versions of listed apps, and can replace a package with its successor. Other programs don't know about the list.
- Not every program has a package that can be found, such as one that you unpacked yourself. The page says so for each entry.

## Undo an update

"Fix something", "Undo an update" lists what the last updates changed, from the history of the package manager. You can put a whole update back, or only one package.

- You see first which versions can still be had, and what the package manager would change. If the system needs something of it, the step refuses.
- The older versions come from the servers of your distribution or from what is still on this PC. Many servers keep only the newest one. For Fedora, the page offers its own archive, which has all of them. On Arch and its relatives, only versions that are still in pacman's cache can be put back.
- Packages that the update added stay, and those that it removed stay away. New kernels don't replace the older ones, so there is nothing to undo: choose an older one in the menu at the start.
- The next system update brings the newer versions again.
- Your own files and settings don't change. A program can refuse settings that a newer version has written.

## Restore points

On a system that is installed on btrfs, the app takes a snapshot of the system files before it updates, installs or removes packages, undoes an update, or rebuilds the driver or the boot image. Scheduled runs do the same. "Fix something", "Restore points" lists them. There you can look inside, see which files are different now, and save a copy of an old one. You can turn this off there.

- **It is no backup.** It is on the same disk. `/home` isn't in it when it is kept apart, as most distros with btrfs do. The page says whether your own files are in it, and which system parts it found to be left out, often `/boot`.
- What is deleted later, also by this app, stays in the restore points made before that. This matters if you delete something private: with `/home` in the same part as the system, or with things like system logs, delete the restore points too.
- It keeps the newest 5 automatic ones, and up to 5 that you make by hand. When it makes an automatic one, it deletes automatic ones older than 30 days. It only ever deletes its own.
- A snapshot holds on to the space of what is replaced or deleted later. None is made when less than a tenth of the disk is free (between 3 and 20 GB). Then the automatic ones are deleted, except for the newest, to make room.
- If none can be made, you are asked whether to go on without. A scheduled run goes on and tells you.
- With a swap file in the system part of the disk, btrfs makes no snapshot, so there are no restore points. A swap file in a subvolume of its own is fine.
- If snapper or Timeshift already takes snapshots of the system by itself, the app makes none.

### The whole system back

Choose a restore point and press "Go back to it…", and it becomes the system that starts next time. This is only offered where the disk is set up like Fedora's installer does it: btrfs, with the system in a part of its own, `/home` in another one, and `/boot` apart from both. Everywhere else the page says why not.

- Everything outside `/home` is as it was then: programs, updates, settings in `/etc`, and what lies in `/var`, `/opt`, `/srv` and `/root`, such as databases, virtual machines and Flatpak apps for all users.
- Your files in `/home` stay as they are. So does everything that is kept apart from the system, and the page names it.
- The question says what will be different: the kernel that starts, newer kernels that leave the menu, accounts that didn't exist yet, accounts that you have deleted, locked or changed since and that are as they were, accounts that get admin rights back which they don't have any more, whether that goes for the administrator `root` or its SSH keys, whether your own account had no admin rights then, and whether your password was another one at that time. You need that old one to sign in then.
- The schedule of this app stays as it is now, in both systems, and so do the lists of drives that are mounted at the start. A change to one of them in one system also holds in the other one. In the system that was kept, while it is only started for one time, the list of drives can only be changed as long as both systems have the same one. The system that was kept doesn't run the schedule while it is only started for one time. If it installs updates, take them off first when one of them is the reason for going back.
- Nothing changes until you restart the PC, and until then you can call it off.
- The system of today isn't lost. It becomes a restore point, and it also stays as a whole until you delete it. If the PC doesn't start well afterwards, choose "System kept by Tux Crew" in the menu at the start. It needs its kernel in `/boot`: this app's own updates leave the older kernels there as long as that system is kept, but other update programs can take them away after a few new kernels.
- The restore points are there in both systems, also those that one of them has made in the meantime. If a folder on your never-touch list has a version of its own in the other system, that system can't be deleted before you take the folder off the list.
- Programs in `/home` that were made for the newer system, and settings that newer versions have written, can cause trouble.
- **It was tried with real restarts in a virtual machine with Fedora, not on a real PC**, and not with an encrypted disk, the NVIDIA driver or a desktop. Have a backup before you use it.

## Backups

- A backup is a folder that is copied somewhere else as normal files, under its own name: to another drive (rsync), to another computer through SSH (rsync), or to a cloud storage that rclone knows. Nothing is packed, so you get at your files without this app. The copy isn't encrypted: for that, see [Encrypted backups](#encrypted-backups).
- **What you change or delete** can be kept: then the old files go into a folder beside the copy, one for each run ("Documents, older versions"). Or deleted files stay in the copy, or the copy is made exactly like the folder.
- Before the first run and whenever you like, "What would change?" compares both without changing anything.
- When a run would take away more than half of a backup, the question says so. The same if files with the same names are there already that this app didn't put there. A scheduled run leaves that backup alone and waits for you. For an exact copy, no more files are deleted there than the question said: if more are gone by then, some stay until the next run.
- If the drive isn't connected, nothing is written. The app leaves a small file `.tux-crew-backup` in the place when you add the backup, to notice that. If a drive that belongs into the folder itself was there at the last run and isn't now, its files count as deleted: a scheduled run then waits for you, and "Back up now…" says it in the question. A backup that wasn't made for 30 days is mentioned after each scheduled run.
- What can't be read isn't saved. The app says so each time, and names it. The list then says that the last run was "without some files".
- Some cloud storages keep neither times nor checksums. There a changed file that is as big as before isn't noticed, and the page says that. exFAT and NTFS drives can't hold links or two names that differ only in capital letters.
- **Bringing files back** goes into a new folder, or into the old place: only what is missing, or also what is different. What is replaced goes into a folder of its own.
- Another computer has to let you in with an SSH key. Cloud storages are set up with `rclone config` in a terminal. This app never sees their passwords.
- The page Schedule can make all backups by itself. A scheduled run stops a backup after 12 hours, and the next run goes on from there, so start a first big one by hand.

### Encrypted backups

The part "Encrypted backups" on the same page lets restic do the work. Nobody can read such a backup without its password: neither who finds the drive, nor who runs the cloud storage.

- **Without the password, nobody can open the backup again. Not you, and not this app.** Write it down and keep it somewhere else than on this PC.
- A backup can go to a folder on another drive, to another computer through SSH, or to a cloud storage that rclone knows. Several folders can go into one. The places of normal backups can't be used, and the other way round.
- Each run keeps a version. Only what is new takes up space. You choose which versions stay: one for each day of a week, each week of a month and each month of a year, or all of the last 30 days, or the last five, or all of them. Once a week, a run frees the space of the others. As long as a folder, a drive that is mounted in one, or a single file can't be read, all old versions stay: they can be the last ones that have it. The same when the backup is on your never-touch list.
- **"Can it be restored?…"** tries it out. It looks through the lists of the backup, brings some of your files back into a temporary folder and compares them with those on the PC. "Read every byte of it" also finds parts that are damaged on the drive. That takes as long as the first backup did, and a cloud storage sends all of it. Files that have changed since then are counted, and not taken for a fault. The list shows when the last trial was, and how it ended. If the drive goes away in the middle, nothing is noted.
- **Bringing files back:** choose a version, and all of it or one file or folder. It goes into a new folder, so nothing is overwritten. "Find a file…" looks through all versions. It finds names, parts of names and whole paths, and doesn't write them into the history or a log. Both also work when the drive is full or write-protected.
- The password is asked for when you need it, and is known to the app until you close it. One that is remembered stays remembered even if it is refused once, because restic says the same when another drive is connected at that place. For the schedule, it has to be kept on this PC: in `~/.config/tux-crew/backup-passwords.json`, readable only by you. Who can read your files can then also read the password, but those are your files anyway. This file is in none of your backups, so write the passwords down.
- A backup can't protect itself from a program that deletes it. Take the drive off the PC after a run, or keep a second backup somewhere else.
- It is a normal backup of restic, which also opens without this app. restic wants to have the place in its own way, and the page shows that for a computer and a cloud when you choose the line:

```bash
restic -r "/run/media/me/USB/Encrypted backup" snapshots        # a drive. The quotes matter: there is a space in the name
restic -r sftp:me@nas:encrypted-backup snapshots                # another computer
restic -r rclone:mycloud:encrypted-backup snapshots             # a cloud storage
restic -r "…" restore 1a2b3c4d --target ~/back                  # one of the versions that "snapshots" has listed, by its number
```

With `latest` instead of a number, you get the newest version at that place. If several backups go there, that is only one of them: look at the folders in the list.

## Profiles

- "Save as a profile" on the pages Check-up and Privacy keeps what is ticked. Under Schedule, Profiles you can also make one from the whole list of steps.
- Run starts all of its steps. It goes the same way as ticking them by hand: you see the lists first and confirm them, and the never-touch list counts.
- A step that this PC doesn't have at the moment is named and left out. It stays in the profile.
- Steps that are only offered when the check-up finds a reason, such as turning on SSD trim, and leftover Flatpak data can't be in a profile.

## Alerts

Each of the four has its own box. While one is ticked, a small part of the app without a window runs from signing in to signing out. It runs as you, only reads, and never goes online.

- **Nearly full:** less than 5 % free, or less than 10 % if that is under 50 GB. A second alert comes when almost nothing is left. Drives on the network and those that you plug in are left out.
- **Starts to fail:** what the drives say about themselves (through `udisks2`), errors that ext4 and btrfs count, and a RAID that lost a disk. A disk can also die without any warning, so this doesn't replace a backup.
- **Too hot:** a processor, graphics card or SSD that stays at its limit for two minutes. You choose the limits. Graphics cards that are switched off to save power aren't woken, and hard disks aren't asked.

- **A virus:** when ClamAV finds one in a file that is opened. Only where [that](#files-as-they-are-opened) is set up.

An alert comes once, and again only when it gets worse or comes back. Desktops that don't start programs by themselves, such as Sway and i3, need a line in their settings, which the page shows.

## Camera and microphone

Linux keeps no record of when an app used the camera or the microphone. The page shows what can be known:

- what uses them right now, asked of PipeWire or PulseAudio, and programs of your account that open the devices themselves
- which apps recorded sound at some time. The sound system remembers their volume, without a date
- what you answered when the desktop asked whether an app may use the camera or the microphone

If you tick "Keep a history from now on", the same small part of the app that shows the alerts looks every 10 seconds and writes down which app used what, from when to when. A shorter use can be missed, and a program that wants to hide from it can. Entries go after 90 days, and of more than 500 only the newest stay. A button deletes all of them.

## Scheduled runs

The drop-down "How often does it run?" at the top of the page says daily, weekly or monthly, with the time and the day. It counts for everything that you tick. Beside a group or a single step, you can choose something else for it.

A systemd timer runs the AppImage as you: checks, Flatpak, Trash, backups, copies of game saves, privacy options in your home folder. For the admin steps you choose one of two ways:

- **Ask for my password** (the default). When a run starts, your system's password window opens. The admin steps wait until you enter the password; everything else runs meanwhile, and nothing is locked. If you close the window, a notification and the Schedule page bring it back, or skip the admin steps this time. Signing out or a restart doesn't lose them: you are asked again after signing in. A step that has already started is finished first, so an update isn't cut off. If the next run comes first, it takes them over. The app never sees your password.
- **Run without asking.** You enter the password once, when you save. Root then puts a copy of the helper, the plan and a timer in places that only root can write. This part never starts the AppImage or anything else that your account can change. The plan can only hold words from a fixed list. There is no sudo rule and no polkit rule. Changing the plan needs your password. Choosing the other way removes all of it. After an update of the app, the copy is renewed the first time you enter your password in the new version. If that doesn't work, the page Schedule says why.

You get one notification when a run starts and one when it ends, with what was done and what needs attention. Privacy items are only counted there, because others can be looking at the screen. A click on the last one opens the summary, on desktops that support that. Without a notification service, the summary is shown the next time you open the app.

With nobody watching, it is more careful:

- The lists are made right before each step and written to the log, but nobody is asked. What you confirmed when you saved is what counts.
- Removing packages stops, and tells you, when the list is longer than 40, holds the running kernel, would leave fewer than two kernels, or names an important package (desktop, drivers, network, boot loader, package manager and more).
- Firmware is only installed on mains power, and only when fwupd has no warning about it.
- Heavy steps are skipped on battery. Steps that need the package manager wait up to half an hour for another one to finish. Programs that are open keep their files.
- Removals, firmware and what is deleted for good are marked in the question when you save, and the steps under "Permanent loss" need a second one.

## Updating the app

"Check for updates" in Settings asks GitHub for the newest release. If there is one, "Update now" shows its version, its day and its size, and asks. Then the app

1. downloads the file for the kind of processor that this PC has into the folder where the app is, under another name,
2. compares its size and its SHA-256 checksum with those of the release, and stops if one of them is wrong or missing,
3. starts it once with `--version` to see whether it runs on this PC,
4. and only then puts it in the place of the old file, in one step. The old version stays beside it as `<name>.previous`.

If anything goes wrong before that, the new file is deleted and the old one was never touched. Once the new version was open and you closed its window, it deletes the `.previous` file. If the new version doesn't open, delete it and give the `.previous` file its old name back.

**What the checksum can't do:** it comes from the same place as the file, GitHub. It notices a damaged download. It doesn't notice when somebody has got into the project's account and changed both.

It needs the app to be in a folder where you can change files. Otherwise the page says so, and you download the file yourself.

**The tools it works with:** the same button also looks whether the programs that this app uses have updates, such as ClamAV, rclone or your firewall. It asks where they came from: your package manager or Snap. If one has an update, a button at the top of the window leads to it. Updating them means the usual update of all packages, because single ones could break others. Programs that came from somewhere else are named, but nobody here knows whether there is a newer one.

"Look for updates once a day" does both by itself while the window is open. It is off until you turn it on.

## Settings in a file

"Save the settings to a file" writes the choices of the page Settings, the never-touch list, the profiles and the temperatures of the alerts into a file, for another PC or a new system. The schedule isn't in it, because it needs your password, and neither are the history and the choice to look for updates once a day. The file names folders and programs that you use, so only you can read it. When you load one, what the never-touch list protects already stays protected, and nothing starts to run by itself.

## The AppImage

It starts without being mounted, so it needs no FUSE and no installation. `--appimage-extract` unpacks it, for whoever wants to look inside.

There is one file for each kind of processor: `Tux_Crew-x86_64.AppImage` for Intel and AMD, `Tux_Crew-aarch64.AppImage` for 64-bit ARM. `uname -m` says which one a PC has. The wrong one doesn't start: "Exec format error" or "cannot execute binary file". Both have all pages. Settings that you save to a file work with either.

## What it doesn't do

- It never encrypts or erases the drive that the system runs from.
- It never restarts the PC, and never forces a restart after a firmware update.
- It ticks only these steps for you, and only when the check-up finds a reason: updates, old kernels, old "failed" marks, SSD trim and the rebuild of the NVIDIA driver. Everything else starts unticked, such as unused packages, old system logs, the Trash, firmware and the whole Privacy page. A profile has the ticks that you saved.
- It never follows links out of a folder that it empties, never empties a folder in which something is mounted, and leaves files of running programs alone. It also stays away from other disks and shared folders that are mounted somewhere in your home folder. Only `~/.cache` and `~/.var` may be on a disk of their own.
- It doesn't lift write protection (`chattr +i`) from files. It tells you about them.
- It keeps no copy of what it deletes, except for the restore points on btrfs, see above, and the files of software sources that you removed. Its logs and its history hold the lists that you saw before a run: names of folders and files with their sizes, and names of networks or devices that you changed something about. Only you can read them.

## Limits

General

- Needs a polkit agent, the program that opens the password window. KDE, GNOME, Cinnamon, Xfce and most others start one. On Sway, Hyprland, i3 and similar, install one, such as `lxqt-policykit`.
- The frame of the window is the one of your desktop. GNOME on Wayland draws no frames, so there the window has its own, in the colors of the desktop. Tiling desktops, such as Sway, Hyprland and i3, keep theirs.
- Where OpenGL doesn't work, the app draws its window without the graphics card. It finds that out by itself. If the picture is broken, start it with `--no-opengl`.
- The password window belongs to your system and keeps its look.
- It starts in English. Settings and the welcome screen offer German, Spanish, French and Brazilian Portuguese. These were translated by a program and not checked by a person yet: if a text is unclear, switch to English before you delete or remove something. The output of system tools, the lines that the admin steps write, and many values on the page System info stay in English. What is in the history and in old summaries keeps the language it was written in.
- It works on systems in other languages, but desktop screenshots are only recognised by their English names.
- The disk check (btrfs) covers only the file system of `/`. The check of the free space covers all built-in disks, with the same limits as the alerts. Drives on the network and those that you plug in are left out.
- Small ARM boards, such as a Raspberry Pi, say less about themselves than a PC: the graphics unit has no graph, and the slots and modules of the memory aren't known. The boot menu and Secure Boot are only there on ARM computers with UEFI. The temperature alert for the processor starts at 80 °C there, because that is where these boards slow down.
- On Arch and its relatives, the check of installed files finds missing files, but not changed ones.
- While alerts are on, the AppImage is always in use. Replace it with a new file instead of writing over it (`cp` says "Text file busy"). The next start of the window brings the alerts to the new version.

Cleanup

- Emptying the Trash means the one in your home folder, not the ones on other disks. What you put in there after you saw the list stays.
- Browser profiles are found in your home folder and in Flatpak and Snap folders. Profiles somewhere else, started with `--user-data-dir` for example, are not found. A browser folder that is a link is left alone.
- A synced browser can get its data back from the maker's server or from your other devices.
- GNOME Web keeps passwords in the system's keyring, and they stay there.
- KDE Plasma 5: two records of recent files, and old text in the database's `-wal` file, can remain until they are overwritten.
- "All other app caches" leaves the cache of an app alone that used it in the last day. The cache of an app that you use every day is therefore never cleared.
- Most systems write down only once a day that a file was read, and disks mounted with `noatime` never do. A file that was only read can look unused then. Files that are open always stay.
- Folders nested deeper than 300 levels stay, and in what the admin steps delete those deeper than 200.
- Leftover Flatpak data: `FLATPAK_USER_DIR` or `XDG_CACHE_HOME`, when only set in a shell, aren't seen. If two systems share one home folder, data of an app that is only installed on the other one looks left over. Look at the list.

Fixes

- The step for unused packages goes by the lists of your package manager, and refuses when one of them is needed by the running desktop, driver, network or boot loader. A program that you use without the package manager knowing it can still be on the list. Read it.
- Rebuilding the boot image is not offered on systems that update as one image, or that use `sdbootutil` or `limine-mkinitcpio`. With dracut it only rebuilds the image of the running kernel.

Schedule

- Needs systemd. The part that runs as you only runs while you are signed in. A missed run starts later.
- On a completely full system disk the admin part can't start.
- A run that is set for the hour that is skipped when the clocks go forward doesn't happen that night.

## Network use

Tux Crew has no telemetry and uploads nothing. It sends nothing about your PC, apart from the numbers of your games if you turn on their ratings. A game that starts with SteamTinkerLaunch is another case, see below. These connections are its own, and like any website the other side sees your network address:

- It asks GitHub (api.github.com) for the newest release when you press "Check for updates" in Settings and, only if you turn that on there, once a day while the window is open. Pre-releases are only reported to those who use one.
- It downloads a new version from GitHub (github.com and the server where GitHub keeps the files) after you said yes to that.
- [Compatibility tools](#compatibility-tools) for games: when you press "Download…", the page of that tool is asked for its newest version, on api.github.com, codeberg.org or gitlab.com. After you said yes, it is downloaded from there or from the server where that page keeps its files. For a Steam from Flathub, some come from Flathub, through `flatpak`.
- Ratings of [games](#gaming): with "Show ratings from ProtonDB", which is off until you tick it, www.protondb.com is asked about each installed game of Steam, by its number: when you tick it, when you open the page Gaming and the last answer is older than a week, and with "Rescan" when it is older than an hour. When it knows none of the games that it was just asked about, it gets one more question, about Portal 2, to find out whether it still answers in the same way.
- The [network check](#network-check) asks a few servers whether they answer, only when you start it or choose "No internet, or a bad one" or "Updates don't work" under "What's wrong?".
- [Leaked passwords](#leaked-passwords) asks `api.pwnedpasswords.com`, only when you press the button there. It sends the first 5 of the 40 characters of a checksum of the password.

It also starts programs of your system that go online:

- The check-up, the page Protection and "Updates don't work" under "What's wrong?" ask for updates: `dnf` on Fedora and its relatives, and `checkupdates` on Arch and its relatives. On Debian, Ubuntu and openSUSE, and for firmware (`fwupdmgr`), they only read what the system already knows. The check-up at the start can be turned off in Settings.
- "Check for updates" in Settings, and the daily look if you turned it on, ask the same programs and `snap` whether the tools that this app works with have updates.
- Installed apps asks the source of a Flatpak app for its older versions, and Snap's store for the channels of an app, when you press the button for that.
- Get new apps sends the words that you look for to Snap's store (`snap find`) if you have Snap, only when you press the button there or "Look for it on Flathub" for Protontricks. Flatpak looks for them on this PC, in the lists of its sources, and downloads newer lists for that from time to time. Before an installation, the source is asked about that app. "Add Flathub…" loads the address of that source from `dl.flathub.org`.
- "Videos don't play" under "What's wrong?" installs packages through your package manager after you said yes. If you let it set up a source for them, its files come from `mirrors.rpmfusion.org` (Fedora) or `ftp.gwdg.de` (openSUSE). For Flatpak apps it asks their source, and gets the codecs from there.
- "Install…" under [Winetricks & Protontricks](#winetricks--protontricks) lets Winetricks download what you ticked, from the makers of it or from archives such as archive.org, after you said yes.
- [SteamTinkerLaunch](#steamtinkerlaunch) downloads what you turn on in its settings when a game starts, such as ReShade, and Vortex or Mod Organizer 2 when you open them for the first time. With its usual settings, it also asks www.protondb.com and Steam's store about each game that starts with it or whose menu you open, by the number of the game, and gets the picture of the game from Steam.
- "Move to a new PC" installs through your package manager, `flatpak` and `snap`. For a source from the list, the app loads its key from the address that the source names, with your yes.
- "Undo an update" asks the servers of your distribution for older versions, and downloads them once you said yes.
- "What would change?" on the Check-up page asks the same programs, and `flatpak` where there are Flatpak apps.
- The update steps download updates: your package manager, `flatpak` and `fwupdmgr`. "Repair Flatpak apps" downloads again what is damaged.
- Topgrade, if you have it and tick its box. It calls the updaters of your developer tools, and some of them go online for the list already.
- "Renew the list" under Protection, Virus scan runs `freshclam`, which asks ClamAV's servers. When they were asked too often, they make you wait for some hours, and the live output says until when.
- Backups go to the computer or the cloud storage that you chose, through `rsync` with `ssh`, or `rclone`, and encrypted ones through `restic`. The page asks the storage while it compares.
- "Look on a server…" under Drives, Server drives asks the server that you name which drives it has, and a drive that you connect is used over the network.
- Mobile modem connects to the internet through your provider, and sends a text message once you said yes. After a new VLAN or bond, the way out, mostly your router, is asked for an answer (`ping`), to see whether it works.
- Devices & ports calls at the addresses that you choose, with `nmap` or `ncat`, only when you press a button. For the names of the devices, `nmap` asks the DNS server of your network.
- [Known security holes](#known-security-holes) asks the list of your distribution when you open that part, press "Check everything" on the dashboard, or put "Security dashboard" on the Schedule: through `dnf`, `zypper`, `apt`, `debsecan` (security-tracker.debian.org) or `arch-audit` (security.archlinux.org).
- "Renew the rules" under [Network alerts](#network-alerts) runs `suricata-update`, which fetches rules from rules.emergingthreats.net or where somebody has set it up. Nothing renews them by itself unless your distribution does.
- The dashboard installs missing tools through your package manager, after you said yes.
- "Watch it…" for CrowdSec under [Blocked addresses](#blocked-addresses) fetches rules from CrowdSec's servers (cdn-hub.crowdsec.net), after you said yes.
- [CrowdSec](#blocked-addresses) talks to its makers all the time by itself, if you have it: it sends the addresses of attackers and gets their list. That doesn't depend on this app.
- [Lynis](#system-audit) asks for its newest version during an audit.
- A program in a [sandbox](#sandboxes) is only online if you ticked that for it.
- After a change of the encrypted DNS on the page Connections, `example.com` is looked up to see whether it works.

## Files it writes

| Where | What |
|---|---|
| `maintenance-logs` in your Documents folder | A log of each run, readable only by you, with the names of what was deleted. The last 60 of each kind are kept |
| `~/.local/share/tux-crew` | The last 10 snapshots for "What changed?" (package names and versions, services, disk space), the schedule's history, the last 2,000 runs for the History page, the last 50 alerts, the values of health over time, which version an update replaced, the last 20 changes to games of Steam and the last 20 to those of the other launchers, your notes about recordings, the ratings from ProtonDB if you turned them on, your settings from before you opened a file with others, which crash reports you deleted, and the history of the camera and the microphone if you turned it on. Files in quarantine are in there too, and recordings of games, unless you chose another folder for them |
| `~/.config/tux-crew` | Settings, your profiles, your never-touch list, your choice of alerts, your list of backups, the folder for copies of game saves, the folders in which Steam's games were seen, and your part of the schedule |
| `~/.config/systemd/user/tux-crew-schedule.*` | Your timer, only with a schedule |
| `~/.config/autostart/tux-crew-alerts.desktop` | Starts the alerts and the history of the camera and the microphone when you sign in, only while one of them is on |
| `~/.config/autostart/*.desktop` | Others only for an app that you turned off on the Startup page. Turning it on again puts back what was there |
| `~/.local/share/flatpak/overrides/<app>` | Only for a Flatpak app whose permissions you changed. What was in there before is noted in it, and giving the permission back removes the note |
| `~/.local/share/applications/tux-crew.desktop`, `~/.local/share/icons/hicolor/scalable/apps/tux-crew.svg` | The menu entry, if you added it |
| `~/.config/systemd/user/own-<name>.timer` and `.service`, or your crontab | Jobs that you made under Startup, Timers. The first line of the files says so, and lines in your crontab have no mark |
| `~/.local/share/wineprefixes/<name>` | Windows data that you made with "New…" under Winetricks & Protontricks |
| `compatdata/<number>` in Steam's folders, `~/.wine` or the folder that you chose | Only what Winetricks and the programs that you started there changed under Winetricks & Protontricks |
| `~/.cache/winetricks`, with Protontricks from Flathub in its folder in `~/.var/app` | The installers that Winetricks has downloaded. It keeps them |
| `~/.config/steamtinkerlaunch`, for a Steam from Flathub in its folder in `~/.var/app` | The settings of SteamTinkerLaunch and all that it downloads, only if you use that view |
| `MangoHud.conf` in `~/.config/MangoHud`, for an app from Flathub in its folder in `~/.var/app` | Only the lines about recordings that you set under Performance |
| `~/.local/share/tux-crew/recordings`, for an app from Flathub `recordings` in its data folder | The recordings that MangoHud makes, unless you chose another folder |
| The files of Lutris, Heroic and Bottles for their games | Only the settings of games that you changed under Gaming. Beside each is the file as it was before, with the ending `.before-tux-crew` |
| `Recovered files <day>` in the folder that you chose | What PhotoRec has found |
| `Tux Crew game saves` | The copies of your game saves, in the place that you chose |
| `.tux-crew-backup` and `<name>, older versions` | Beside your backups, in the place that you chose |
| The folder of an encrypted backup, in the place that you chose | Written by restic. Only its password opens it |
| `~/.cache/restic` | The lists of encrypted backups, so that restic is faster. They are encrypted, too |
| `~/.cache/tux-crew/trial` | Only while "Can it be restored?…" runs: the files that came back. If the PC goes off meanwhile, they stay until the next trial |
| `~/.config/tux-crew/backup-passwords.json` | Only the passwords of encrypted backups that you let the app remember, readable only by you |
| `~/.config/tux-crew/sandboxes.json`, `~/.local/share/tux-crew/sandboxes/<number>` | Your sandboxes: what each may reach, its home folder, and the files of an unpacked AppImage |
| `~/.local/share/applications/tux-crew-sandbox-<number>.desktop` | Only for a sandbox that you added to the app menu |
| `/.tux-crew` | Restore points, only on btrfs. Only root can open them. The folder goes with the last one |
| `/var/lib/tux-crew/<user id>`, `/etc/systemd/system/tux-crew-<user id>.*` | The admin part, only with admin steps that run without asking |
| `/etc/yum.repos.d`, `/etc/zypp/repos.d` or `/etc/apt/sources.list.d`, and `/etc/pki/rpm-gpg` or `/etc/apt/keyrings` | Only the sources that you set up, turned off, turned on or removed here, and the keys of those that you set up |
| `/etc/dnf/repos.override.d`, `/etc/pacman.conf` | Only sources that you turned off or removed here |
| `/var/lib/tux-crew/removed-sources` | The files of software sources as they were before you removed one |
| `/var/lib/tux-crew/new-source` | Only used while a source is set up, and empty afterwards |
| `/var/lib/tux-crew/nftables` | The rules of nftables as they were before your changes |
| `/etc/nftables.conf` or the file that your system uses for it | Only if you changed rules of nftables here |
| `/var/lib/tux-crew/iptables` | The files with rules of iptables as they were before your changes |
| `/etc/iptables/…` or `/etc/sysconfig/iptables` and `ip6tables` | Only if you changed rules of iptables here |
| The rules of firewalld (`/etc/firewalld`) and ufw (`/etc/ufw`) | Only those that you made or changed here, written by their own programs |
| `/var/lib/tux-crew/turned-off` | The names of system services that you turned off on the page Task Manager, so that you find them again |
| `/etc/systemd/system/tux-crew-realtime.service`, `/etc/tux-crew/realtime.conf`, `/etc/logrotate.d/tux-crew-realtime`, `/var/log/tux-crew` | Only while ClamAV looks at files as they are opened. The log with the names of files with a virus stays afterwards |
| `/var/lib/tux-crew/realtime` | What belongs to that, so that it can be taken back |
| `/etc/fail2ban/jail.d/zz-tux-crew.local` | Only what you chose for fail2ban under Blocked addresses |
| The lists of CrowdSec, its allowlist `tux-crew` too, and the collections in `/etc/crowdsec` | Only addresses that you blocked, let in or never want to be blocked, and the rules that you chose with "Watch it…", written by its own program |
| `/etc/audit/rules.d/tux-crew.rules` | Only what the audit log watches because you chose it |
| `/etc/lynis/custom.prf` | Only the tests that you left out of the system audit |
| `/var/lib/tux-crew/aide-report`, `aide-result`, and the files with what AIDE knows | What the last check of AIDE found. Only root can read it. AIDE's own files are where your distribution keeps them, mostly `/var/lib/aide` |
| `threshold.config` and the network card in the settings of Suricata, in `/etc/suricata` or `/etc/sysconfig/suricata` | Only the alerts that you don't want to see, and the card that you chose |
| `/etc/usbguard/rules.conf` | Only the devices that you allowed or blocked |
| `/etc/opensnitchd` | Only the rules that you made or changed, and what happens without a window |
| `/etc/tmpfiles.d/tux-crew-battery.conf` | Only if you chose where charging stops |
| `/etc/apparmor.d/tux-crew.*`, links in `/etc/apparmor.d/force-complain` | Only exceptions and "only log" that you chose under Blocked programs. For SELinux, its own tools keep the switches, `/etc/selinux/config` says that it stays on, and `/.autorelabel` is there until the next start if you let all labels be made anew |
| `~/.config/mimeapps.list` | Only the choices that you made under Default apps |
| `localconfig.vdf`, `shortcuts.vdf` and `config.vdf` in Steam's folder | Only the launch options and compatibility tools that you changed under Gaming. Beside each is the file as it was before, with the ending `.before-tux-crew` |
| `compatibilitytools.d` in Steam's folder, and the folders of Lutris, Heroic and Bottles for such tools | Only the compatibility tools that you downloaded under Gaming |
| `/etc/sysctl.d/99-tux-crew.conf` | Only the settings of the kernel that you changed here for each start, and what they were before |
| `/run/tux-crew-kernel` | What settings of the kernel were before a change that ends with the next start. The file ends then, too |
| `/etc/udev/rules.d/70-tux-crew-controllers.rules` | Only if you allowed more for controllers under Gaming, Controllers |
| `/etc/udev/rules.d/70-tux-crew-wake.rules` | Only the devices that you keep from waking the PC, or let do it, under Power, Sleep |
| The key for drivers in `/etc/pki/akmods`, `/var/lib/dkms` or, on Ubuntu, `/var/lib/shim-signed/mok` | Made by akmods or DKMS when you let the NVIDIA driver be signed, if there is none yet. The request to trust it is kept by the firmware until the next start, and the key itself for good once you have agreed |
| A volume, a copy of its header or a keyfile, in the place that you chose | Only what you made under Drives, VeraCrypt. Only you can read the files |
| `/etc/fstab` | Only if you changed something under Drives, At each start |
| `/var/lib/tux-crew/fstab` | The file fstab as it was before your changes |
| `/var/lib/tux-crew/rescue` | How far each copy of a failing drive with ddrescue got |
| `/var/lib/tux-crew/tables` | The tables of partitions as they were before you put a partition back |
| Settings of `open-iscsi` in `/etc/iscsi` or `/var/lib/iscsi` | Only the drives of servers that you looked for or connected, written by its own program. A password is in there, too |
| The connections of NetworkManager | Only those that you added or changed under Connections, written by NetworkManager |
| `/.tux-crew/before`, and an entry in the menu at the start | Only after the whole system was set back, until you delete the other system |
| `<name of the app>.previous` | Beside the app after an update, until the new version was open once |

## Remove it

First take back in the app what you don't want to keep. Leave out what you never used:

- **Startup:** turn on again what you turned off, and remove the jobs that you made under Timers.
- **App permissions** that you took away, if you want them back.
- **Fix something:** delete the restore points, because they hold on to disk space. If you have set the whole system back, delete the other system there first.
- **Schedule:** press "Turn off".
- **Alerts:** untick everything, and the history under "Camera and mic".
- **Virus scan:** take files that you want back out of quarantine, and press "Stop looking at opened files…".
- **Encrypted backups:** write the passwords down that the app remembers. The backups themselves stay, and restic opens them.
- **Sandboxes:** take them out of the app menu, and copy what you want to keep out of their home folders. The commands below delete them.
- **The security tools:** fail2ban, CrowdSec, USBGuard, OpenSnitch, Suricata, AIDE, Lynis and the audit go on without this app. Turn off on their pages what you don't want any more, and take back what you chose there. Turn USBGuard off before you remove it.
- **Blocked programs:** take back the exceptions.
- **Kernel settings** and **Memory & limits:** put back what you changed.
- **Firewall:** remove the rules that you don't want to keep.
- **Drives:** take out under "At each start" what shouldn't be mounted any more, and close open volumes of VeraCrypt. The volumes stay, and VeraCrypt opens them without this app.
- **Gaming:** take back the changes to games, let them start without SteamTinkerLaunch, take back the rights for controllers, and copy recordings that you want to keep to another folder. The settings of MangoHud keep the lines about recordings until you delete them there.
- **Power:** set the level at which charging stops to 100 %, and let the devices wake the PC again that you kept from it.
- **Secure Boot:** a registered key stays in the firmware. The command for it is below. Only take it out when no driver needs it any more.

Then delete the AppImage and the app's own files, with the commands below. They also work when the app is already gone. The other files in the table above belong to your system, to Steam and to other programs, or are your own: leave them where they are.

```bash
systemctl --user disable --now tux-crew-schedule.timer
rm -f ~/.config/systemd/user/tux-crew-schedule.{service,timer} ~/.local/share/systemd/timers/stamp-tux-crew-schedule.timer
rm -f ~/.config/autostart/tux-crew-alerts.desktop      # what still runs ends within a minute
rm -f ~/.local/share/applications/tux-crew.desktop ~/.local/share/icons/hicolor/scalable/apps/tux-crew.svg
rm -f ~/.local/share/applications/tux-crew-sandbox-*.desktop
rm -rf ~/.cache/tux-crew
rm -r ~/.config/tux-crew ~/.local/share/tux-crew      # also what is in quarantine, recordings of games, the home folders of sandboxes, and passwords of encrypted backups
rm -r "$(xdg-user-dir DOCUMENTS)/maintenance-logs"      # the logs, which name what was deleted. Without such a folder they are in ~/Documents

# only if admin steps ran without asking, or if there is a folder /var/lib/tux-crew
sudo systemctl disable --now tux-crew-$(id -u).timer
sudo rm -f /etc/systemd/system/tux-crew-$(id -u).{service,timer} /var/lib/systemd/timers/stamp-tux-crew-$(id -u).timer
sudo rm -r /var/lib/tux-crew/$(id -u)
sudo rm -f /var/lib/tux-crew/{turned-off,aide-report,aide-result} /etc/tmpfiles.d/tux-crew-battery.conf
sudo rm -rf /var/lib/tux-crew/{removed-sources,new-source,nftables,iptables,fstab,rescue,tables}       # old files of software sources, rules of the firewall, the file fstab and tables of partitions from before your changes
sudo rm -f /etc/udev/rules.d/70-tux-crew-{controllers,wake}.rules       # rights for controllers, and what may wake the PC
sudo rm -f /etc/sysctl.d/99-tux-crew.conf       # settings of the kernel. They count until the next start
sudo rmdir /var/lib/tux-crew       # says no when another user has a schedule as well, or while ClamAV looks at opened files: then do the next block first
sudo systemctl daemon-reload

# only if ClamAV looked at opened files, or if the security tools have settings from this app
sudo systemctl disable --now tux-crew-realtime.service
sudo rm -f /etc/systemd/system/tux-crew-realtime.service /etc/logrotate.d/tux-crew-realtime
sudo rm -rf /etc/tux-crew /var/log/tux-crew /var/lib/tux-crew/realtime       # the log has the names of files with a virus
sudo rm -f /etc/fail2ban/jail.d/zz-tux-crew.local /etc/audit/rules.d/tux-crew.rules       # what fail2ban and the audit log watch. Counts from the next start on
sudo systemctl daemon-reload

# only if you registered a key for drivers that nothing needs any more. Here the one of akmods, for others see the table above.
# It asks for a password that you make up, and the blue screen at the next start asks for it again
sudo mokutil --delete /etc/pki/akmods/certs/public_key.der

# only if the app made restore points (btrfs)
sudo find /.tux-crew/.snapshots -mindepth 2 -maxdepth 2 -name snapshot -exec btrfs subvolume delete {} \;
sudo find /.tux-crew -depth -type d -empty -delete
```

## What was tested

A 64-bit PC with an Intel, AMD or ARM processor, and glibc 2.28 or newer. All tests ran on x86_64, unless ARM is named.

| | |
|---|---|
| Tested in copies of the system, without its desktop | Fedora 45, AlmaLinux 10, Rocky Linux 9, Ubuntu 22.04, 24.04, 26.04 and 26.10, Debian 12 and 13, Arch, Manjaro, CachyOS, openSUSE Leap 16 and Tumbleweed. On Gentoo only the parts that look |
| Should work, not tried | RHEL 8 to 10, Debian 11, Ubuntu 20.04, Linux Mint 21 and 22, EndeavourOS, other relatives of the ones above |
| Works in part | Systems that update as one image (Silverblue, Bazzite, SteamOS, MicroOS; only simulated) and distros with another package manager (Gentoo, Void): the package steps are hidden. Without systemd: no service, log and crash checks, no schedule |
| Should work on ARM, tried in an emulator | On an emulated machine with a real ARM kernel: Fedora 45, AlmaLinux 10, Ubuntu 22.04 and 26.04, Debian 12 and 13, openSUSE Leap 16. The admin steps ran with the real package managers, and the window opened in four of them |
| Doesn't run | Alpine and other systems with musl, 32-bit systems |

The whole source was reviewed, and what was found was corrected. Nobody from outside the project has looked at it yet.

Not tested at all, or only with stand-ins:

- Any real ARM computer. The file for ARM ran in an emulator, which has the kernel and the hardware of the PC below it. What the app shows of a Raspberry Pi's processor, heat and board was tried with made-up files. Raspberry Pi OS, Fedora Asahi Remix and Arch Linux ARM were not tried.
- A real report of `nvidia-smi`. The page ran against one that was written from NVIDIA's documentation.
- Real firmware updates, and the NVIDIA rebuild.
- Secure Boot: signing the NVIDIA driver and registering a key. akmods, DKMS and mokutil were stand-ins, and the blue screen is described from the source of shim.
- Sleep on a real PC. Emulated PCs with Ubuntu 24.04 and Fedora 45 slept and were woken by their clock, and a keyboard at USB was kept from waking them. The services of NVIDIA were not there.
- Installing, removing and changing Snap apps. Looking for them ran against Snap's real store on Ubuntu 26.04. A Flatpak app was installed from the real Flathub on Ubuntu 26.04 and Fedora 45.
- The way back with the whole system on a real PC. It ran with real restarts in a virtual machine with Fedora 45, without an encrypted disk, without NVIDIA and without a desktop.
- The firewall on a real network. firewalld, ufw and nftables ran for real in a copy of Ubuntu 24.04, and Fedora's own version of ufw only as a stand-in. iptables ran for real in copies of Ubuntu 24.04 (both kinds), Arch Linux, Manjaro and Fedora 45, and with IPv6 only on an emulated ARM PC with Debian 13. The rules of Docker, fail2ban and others there were made by hand, the way these programs make them.
- Real printers, the self-test of a real drive, real browser profiles with extensions, and Docker. They ran against stand-ins and made-up files.
- The page Gaming with a real Steam, Lutris, Heroic or Bottles. Their files were made by hand, the way these programs write them. The compatibility tools came from made-up copies of the projects' pages, and the ratings from a made-up ProtonDB.
- Changing the games of a real Lutris, Heroic or Bottles, and Winetricks with their versions of Wine. Their settings files were made by hand as well.
- A recording of MangoHud from a real game. The recordings and the settings were made by hand, the way MangoHud writes them.
- Real game controllers. The page ran with controllers that only exist as a program, in emulated PCs with Ubuntu 24.04 and Fedora 45.
- A game in gamescope. The command lines that the app makes were read by the real gamescope of Fedora 45, Arch, openSUSE Tumbleweed and Ubuntu 26.04, but no game was started with it, and the add-on for the Flatpak of Steam was not tried.
- Winetricks and Protontricks with a real game. The real programs ran on Manjaro, with a made-up game and a stand-in for Proton, and installed nothing larger than settings and a small component. Protontricks from Flathub was not tried.
- SteamTinkerLaunch with a real game. The app changed settings with the real SteamTinkerLaunch 14.0 on Manjaro, and got it onto Steam's list of tools. Its windows, Vortex, Mod Organizer 2 and its add-on for the Flatpak of Steam were not tried.
- Encryption, RAID, ddrescue, fstab, iSCSI, VLANs and bonds on a real PC. They ran with the real programs and a real kernel in emulated PCs with Ubuntu 24.04 and Fedora 45, on drives and network cards that only exist there. One of the drives had places that can't be read, and the iSCSI server was in the same PC. The ways of bonding that need a switch that is set up for them had none.
- VeraCrypt on a real PC. The real VeraCrypt 1.26 made, opened, changed and closed volumes in files and on drives, hidden ones too, in a copy of Arch in an emulated PC.
- Recovering files from a real drive. The real PhotoRec and TestDisk 7.2 found deleted files and lost partitions in emulated PCs with Ubuntu 24.04 and Fedora 45, on drives that only exist there, and the partitions were put back and opened.
- The network use of programs in a real network. It was compared with known amounts of data in a copy of Arch.
- A real mobile modem. The real ModemManager tool ran against a made-up modem, and NetworkManager only as far as it goes without one.
- Devices & ports in a real network. The real nmap and ncat ran in copies of Fedora 45, Debian 12 and 13, Ubuntu 24.04 and 26.04, Rocky Linux 9, Arch and both kinds of openSUSE, in a network with two more devices that only exists there.
- A real USB stick. Writing one ran on emulated PCs with Debian 13, Fedora 45 and Ubuntu 26.04, with a stick that only exists there.
- Playing a video. The packages with the codecs came from the real sources in copies of Fedora 45, Debian 13, Arch and both kinds of openSUSE.
- Moving to a real new PC. A list went from one copy of a system to another, with real sources, on Fedora 45, Debian 13, Arch and openSUSE Tumbleweed.
- The schedule's real timers on anything but Ubuntu 24.04 and 26.04. For Fedora, SELinux's rules were read but not tried.
- Real drives that are mounted, unlocked or taken away, real Wi-Fi, a real Bluetooth radio, OpenVPN files with the real plugin, battery limits, a real TPM.
- SELinux and AppArmor on a running system: the page ran against recorded messages and made-up tools. Real tools and rules were not there.
- The network check in a real broken network, the sound part with real devices, and the wear of a real drive.
- An update from inside the app from the real GitHub page. It ran against a made-up one.
- Topgrade with real developer tools. The real Topgrade 17.6.2 ran in copies of Fedora 45, Ubuntu 26.04 and Arch, and the tools that it updated there were made up.
- The security tools on a real PC and with real attacks. fail2ban, CrowdSec, auditd, Suricata, Lynis and AIDE ran for real in copies of Debian 13 and Fedora 45, USBGuard, OpenSnitch, the audit of the kernel and ClamAV's look at opened files in emulated PCs with them. The attacks, the USB devices and the virus (the test file that all scanners know) were made for that, and ClamAV's list only had that one in it. CrowdSec was never connected to its makers.
- The list of known security holes on Gentoo. On Fedora 45, Debian 13, Ubuntu 26.04, Arch, openSUSE Leap 16, Rocky Linux 9 and AlmaLinux 10, it was compared with what the real tools of the system say.
- The firmware report of a real PC: fwupd's answers were recorded ones, because emulated PCs have no such firmware.
- Encrypted backups with a real cloud storage or another computer. The real restic (0.12 to 0.20) ran in copies of Fedora 45, Ubuntu 22.04, Arch and openSUSE Leap 16, with a folder, an SSH server on the same PC, and rclone with a folder as its storage.
- Sandboxes with a program that tries to break out, and windows, sound and the graphics card in one on a real desktop. A script that looked for all it could get, and a real AppImage that only said its version, ran with the real Bubblewrap in copies of several systems.
- Real clipboard managers, real HEIC pictures of phones, real cloud storages and a second computer for backups. Backups ran with the real rsync and rclone between folders.
- The graphs of graphics cards, fans and batteries on real hardware. They ran against made-up drivers, written from the documentation of the kernel and of NVIDIA's library.
- Desktops on a real screen. The app ran in real sessions of GNOME (51 on Fedora 45, 50 on Ubuntu 26.04), Cinnamon 6.6 (from Linux Mint 22.3), Xfce 4.20 and MATE 1.26 (Ubuntu 26.04), each with a light and a dark theme, but on screens that only exist in memory. Budgie, Pantheon and LXQt were only tried with their settings files.
- Deleting in the browsers of the list above: only with made-up profiles.
