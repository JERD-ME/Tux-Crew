# Building and changing Tux Crew

For people who want to build the app or work on it. The [README](../README.md) says what it does.

## Build the AppImages

There is one for Intel and AMD (x86_64) and one for 64-bit ARM (aarch64). Both are made on the same PC. You need Rust 1.97 with four targets, a C compiler, [Zig](https://ziglang.org) and [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild). Zig links the app so that it runs with older versions of glibc.

```sh
rustup target add {x86_64,aarch64}-unknown-linux-{gnu,musl}
cargo install --locked cargo-zigbuild
cargo xtask build
```

That makes `dist/Tux_Crew-x86_64.AppImage`, `dist/Tux_Crew-aarch64.AppImage` and `dist/SHA256SUMS`. For only one of them, write its processor behind the command: `cargo xtask build aarch64`. All libraries are pinned with their checksums in `Cargo.lock`.

The same source with the same versions of Rust, Zig, cargo-zigbuild, gcc and binutils on the same kind of PC gives the same file, byte for byte. The releases are built on x86_64 with gcc 13.3 and binutils 2.42 of Ubuntu 24.04. The C compiler counts because it links the admin helper for the processor of the PC itself. The build date is part of the file, so use the one of the file that you compare with. It is the first line of any log and stands at the end of the page Settings:

```sh
SOURCE_DATE_EPOCH=$(date -u -d "2026-01-31 12:00 UTC" +%s) cargo xtask build
```

To try something out, `cargo run -p tux-crew` opens the window. Without a finished admin helper in it, the steps that need your password don't work: name one with `TUX_CREW_HELPER`, as `crates/xtask/src/image.rs` does.

## The source

| Crate | |
|---|---|
| `crates/base` | What the app and its admin helper share: reading the system, running commands, names and versions |
| `crates/crew` | Everything the app knows and does, without a window: checks, steps, cleanup, schedule, alerts, hardware. One module for each subject |
| `crates/crew-helper` | The admin helper, the only part that runs as root. A program of its own inside the app |
| `crates/tux-crew` | The window, made with [egui](https://github.com/emilk/egui). `src/pages` has one file for each page |
| `crates/paint` | Draws the window without the graphics card, where OpenGL doesn't work |
| `crates/xtask` | `cargo xtask`: builds the AppImage and collects the texts for the translations |
| `crates/system-tests` | Tests that need a real system |

The first lines of each file say what it is for. `cargo doc --workspace --no-deps --document-private-items --open` shows all of them.

Some things to know before you change something:

- **The admin helper** is started by `pkexec`, once per session, and only knows a fixed list of actions, never runs a command that it is given. It checks everything by itself, also the never-touch list. A removal is refused unless its list was shown first, and one approval is good for one removal. The lists of what must never be stopped are in `crates/base`, for both. What must never be removed is only in the helper, which has the last word.
- **Deleting** works on opened folders instead of path names, so a folder that is swapped for a link can't lead it somewhere else.
- **An update** has two halves: the download, which can be cancelled, and the installation, which can't. If the app closes or dies, the helper cancels a download and finishes an installation.
- **Reading the system** goes through `Pc` in `crates/base/src/pc.rs`. In tests, `Pc::pretend` is a made-up PC in a temporary folder, and it never runs a real command.
- **Passwords and PINs** are a `Secret` (`crates/base/src/secret.rs`), which can't be printed. They never stand in the words of a command, because everybody on the PC can see those.
- **The AppImage** is the program itself, with the usual folder of an AppImage behind it. It starts without being mounted.

## What isn't Rust

All code of the project is Rust. Three short scripts for `/bin/sh` have to stay, because the app can't do their work itself:

- `crates/crew/src/admin.rs`: root takes the admin helper from the app, compares its checksum, and starts it. Root often can't read the app's own file, and what the password window starts has to be a program that belongs to root.
- `crates/crew/src/schedule.rs`: the timer of the scheduled run tells you when the app was moved or doesn't start any more.
- `crates/crew-helper/src/schedule.rs`: starts the admin part of the schedule. With SELinux, systemd may not start a program in `/var/lib` directly.

Your own timers run your command with `/bin/sh` as well, like cron does. The C compiler links the admin helper and is for two libraries: [SQLite](https://sqlite.org), which reads the browsers' files, and [AWS-LC](https://github.com/aws/aws-lc), which does the encryption for downloads.

## Languages

The English texts stand in the code, inside `tr!("...")`, `trn!("...", "...", n)` for one and many, and `word!("...")` for texts in tables. `crates/crew/languages` has one `.po` file for each other language, a text file that any translation editor opens. Without a translation the English text is shown.

```sh
cargo xtask words    # after a change in the code: adds new texts to every language and drops the ones that are gone
```

A new language is a new file in that folder with the head of another one, and a line in `crates/crew/src/words.rs`. The app only tells one from many, so it can't do languages with more plural forms yet, such as Polish or Russian. The words in curly brackets, such as `{name}`, and the commands and paths have to stay as they are. A test compares them. Once a person who speaks the language has read all of it, change `X-Reviewed` to `yes` at the top of the file, and the note about the program goes away.

## Tests

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

These are safe anywhere. Nothing outside a temporary folder is changed, and no window opens: the window tests use the app the way a screen reader does, and draw it in memory. Run them as a normal user and as root, because some need the one or the other.

The pictures of the pages, all with made-up data:

```sh
cargo run --example pictures <folder>                                                                    # Check-up, light and dark
TUX_CREW_PICTURES=<folder> cargo test -p tux-crew                                                        # the other pages
TUX_CREW_LANGUAGE=de TUX_CREW_PICTURES=<folder> cargo test -p tux-crew --test network -- --test-threads=1    # in German
```

**Only in a throwaway system**, because they delete files and install and remove packages: the program `system-tests`. It refuses to run where there is neither `/.dockerenv` nor `/.throwaway`, so don't make one of these files on a PC that you use. The first lines of `crates/system-tests/src/main.rs` say how to build it, and each test says at the top what it needs.
