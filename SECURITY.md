# Security Policy

## Supported Versions

| Version | Supported |
| ------- | --------- |
| [The newest release](https://github.com/JERD-ME/Tux-Crew/releases/latest) | :white_check_mark: |
| Older releases | :x: |

Fixes come as a new version, not for older ones. In the app: Settings, "Check for updates".

## Reporting a Vulnerability

Please don't describe it in a public issue. Use the private form on GitHub instead: **[Report a vulnerability](https://github.com/JERD-ME/Tux-Crew/security/advisories/new)**. Only the maintainers of this project can read what you write there, and they answer in the same place. You need a GitHub account.

These help most:

- the version of the app, which `./Tux_Crew-x86_64.AppImage --version` says, your distribution and its version
- what you did, step by step, and what happened
- what somebody could do with it

Take names, addresses and passwords out of logs before you send them. This is a small project, so there is no promised time for an answer. Please wait for the fix before you publish the details.

### What counts

Tux Crew changes a system as the administrator: packages, services, the firewall, accounts, kernel settings, drives, encryption, RAID, `fstab` and the network. So these matter most:

- A program or another user gets administrator rights through the app, its admin helper or the scheduled part.
- A step deletes, erases or changes something other than what it showed before, for example because a file was swapped for a link.
- A password, a PIN or other private data ends up in the live output, a log, the history or the help report. The help report can miss something, and says so. Tell us anyway.
- The update inside the app puts a file in place that isn't the one of the release.
- The app sends something that [Network use](https://github.com/JERD-ME/Tux-Crew/blob/main/docs/manual.md#network-use) doesn't name.

For crashes, wrong texts and steps that don't work, a normal [issue](https://github.com/JERD-ME/Tux-Crew/issues) is the right place.

## How the app uses administrator rights

- The window runs with your own rights. Don't start it with `sudo`.
- Steps that need more go through the admin helper, a small program inside the app. Your system's password window (`pkexec`) starts it, and the app never sees that password.
- The helper only knows a fixed list of actions, never runs a command that it is given, and checks every name, address and value by itself. Before it erases a drive, it looks again whether it is still the same one and whether the system uses it.
- Scheduled admin steps ask for your password each time, unless you choose "Run without asking". Then the administrator keeps a copy of the helper and the plan in places that your account can't change. There is no `sudo` rule and no polkit rule.

What this can't do: a program that already runs under your account can change your files, and the app is one of them. Download it only from the [releases of this project](https://github.com/JERD-ME/Tux-Crew/releases), and compare it with `SHA256SUMS`. The checksum shows a damaged download, but not whether somebody got into the project's account.
