// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What writing software leaves behind: packages that build tools have downloaded, and what they have built in the folders of projects. Only what the
//! tool itself can make again, and only where files beside it prove that a tool made it. Never source code.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::cleanup::{self, Choice, Group, Pattern, Programs, Stat, as_fix, entries, measure, mounts, names_of};
use crate::keep::{self, Unreadable};
use crate::pc::Pc;
use crate::step::{Fix, ended};
use crate::tr;

/// Smaller ones aren't worth a line.
const LEAST: u64 = 1 << 20;
/// Folders in folders below the home folder. Projects aren't deeper.
const DEEPEST: usize = 8;
/// So many lines at most, the largest first.
pub const MOST: usize = 200;
/// They only stand in a folder, and don't mind when something in it goes.
const SHELLS: [&str; 7] = ["bash", "zsh", "fish", "sh", "dash", "nu", "tmux: server"];

// ---------- what tools have downloaded ------------------------------------------------

/// The packages of one tool.
struct Store {
    id: &'static str,
    name: &'static str,
    /// Below the home folder. The variable of the environment that names another place for the first part of it.
    folders: &'static [&'static str],
    moved: Option<(&'static str, &'static str)>,
    /// These must be closed first.
    processes: &'static [&'static str],
}

const STORES: &[Store] = &[
    Store {
        id: "cargo",
        name: "Cargo (Rust)",
        folders: &[".cargo/registry/cache", ".cargo/registry/src", ".cargo/git/db", ".cargo/git/checkouts"],
        moved: Some(("CARGO_HOME", ".cargo")),
        processes: &["cargo", "rustc"],
    },
    Store { id: "npm", name: "npm (JavaScript)", folders: &[".npm/_cacache", ".npm/_logs"], moved: None, processes: &["npm"] },
    Store { id: "yarn", name: "Yarn (JavaScript)", folders: &[".cache/yarn", ".yarn/berry/cache"], moved: None, processes: &["yarn"] },
    Store { id: "pnpm", name: "pnpm (JavaScript)", folders: &[".cache/pnpm", ".local/share/pnpm/store"], moved: None, processes: &["pnpm"] },
    Store { id: "bun", name: "Bun (JavaScript)", folders: &[".bun/install/cache"], moved: None, processes: &["bun"] },
    // beside these are the databases of the user's own scripts
    Store {
        id: "deno",
        name: "Deno (JavaScript)",
        folders: &[".cache/deno/npm", ".cache/deno/remote", ".cache/deno/deps", ".cache/deno/gen", ".cache/deno/registries", ".cache/deno/dl"],
        moved: Some(("DENO_DIR", ".cache/deno")),
        processes: &["deno"],
    },
    Store { id: "pip", name: "pip (Python)", folders: &[".cache/pip"], moved: None, processes: &["pip", "pip3"] },
    Store { id: "uv", name: "uv (Python)", folders: &[".cache/uv"], moved: None, processes: &["uv", "uvx"] },
    Store {
        id: "poetry",
        name: "Poetry (Python)",
        folders: &[".cache/pypoetry/cache", ".cache/pypoetry/artifacts"],
        moved: None,
        processes: &["poetry"],
    },
    Store { id: "go", name: "Go", folders: &["go/pkg/mod", ".cache/go-build"], moved: Some(("GOPATH", "go")), processes: &["go", "gopls"] },
    Store {
        id: "gradle",
        name: "Gradle (Java, Android)",
        folders: &[".gradle/caches", ".gradle/wrapper/dists"],
        moved: Some(("GRADLE_USER_HOME", ".gradle")),
        processes: &["gradle"],
    },
    Store { id: "composer", name: "Composer (PHP)", folders: &[".cache/composer", ".composer/cache"], moved: None, processes: &["composer"] },
    Store {
        id: "nuget",
        name: "NuGet (.NET)",
        folders: &[".nuget/packages", ".local/share/NuGet/http-cache", ".local/share/NuGet/v3-cache"],
        moved: None,
        processes: &["dotnet"],
    },
    Store { id: "ccache", name: "ccache (C, C++)", folders: &[".cache/ccache", ".ccache/[0-9a-f]"], moved: None, processes: &["ccache"] },
    Store { id: "sccache", name: "sccache (Rust, C, C++)", folders: &[".cache/sccache"], moved: None, processes: &["sccache"] },
    Store { id: "zig", name: "Zig", folders: &[".cache/zig"], moved: None, processes: &["zig"] },
    Store {
        id: "electron",
        name: "Electron",
        folders: &[".cache/electron", ".cache/electron-builder", ".cache/node-gyp"],
        moved: None,
        processes: &["electron-builder"],
    },
    Store {
        id: "browsers",
        name: "Playwright, Puppeteer, Cypress",
        // by their names, because profiles with sign-ins stand beside them: those of an AI that uses a browser, and of playwright-cli
        folders: &[
            ".cache/ms-playwright/chrom*",
            ".cache/ms-playwright/firefox*",
            ".cache/ms-playwright/webkit*",
            ".cache/ms-playwright/msedge*",
            ".cache/ms-playwright/ffmpeg*",
            ".cache/ms-playwright/winldd*",
            ".cache/puppeteer",
            ".cache/Cypress",
        ],
        moved: None,
        processes: &["Cypress"],
    },
    Store { id: "huggingface", name: "Hugging Face", folders: &[".cache/huggingface/hub"], moved: None, processes: &[] },
];
/// Its packages can also be some that the user has put there.
const MAVEN: Store = Store { id: "maven", name: "Maven (Java)", folders: &[".m2/repository"], moved: None, processes: &["mvn", "mvnd"] };

/// Programs that somebody has who writes software.
const TOOLS: [&str; 15] =
    ["cargo", "npm", "node", "yarn", "pnpm", "bun", "deno", "go", "gradle", "mvn", "cmake", "meson", "dotnet", "composer", "zig"];

impl Store {
    fn patterns(&self, pc: &Pc) -> Vec<Pattern> {
        let moved = self.moved.and_then(|(name, usual)| Some((usual, pc.env_path(name)?)));
        let place = |folder: &&str| match &moved {
            Some((usual, there)) if folder.starts_with(usual) => Pattern::inside(pc, there).join(&folder[usual.len()..]),
            _ => Pattern::from(*folder),
        };
        self.folders.iter().map(place).collect()
    }

    fn choice(&self, pc: &Pc) -> Choice {
        let own = self.id == MAVEN.id;
        let note = match self.id {
            "maven" => tr!(
                "Maven downloads most of it again. What you installed there yourself, with \"mvn install\" or by hand, is only there, and nothing brings it back."
            ),
            "huggingface" => tr!("AI models that were downloaded, often many GB each. Some of them can only be downloaded again after signing in."),
            "browsers" => tr!("Browsers that tests of websites use. The tests need them, and their tool downloads them again when it is told to."),
            "ccache" | "sccache" => tr!("What was compiled before. The next build of each project takes as long as the first one did."),
            "yarn" => tr!(
                "What it has downloaded before. Projects of Yarn 2 and newer can run right out of this folder, and then they don't work until \"yarn install\" was run there again."
            ),
            "pnpm" => tr!(
                "What it has downloaded before. Projects can be set up to run right out of this folder, and then they don't work until \"pnpm install\" was run there again."
            ),
            _ => tr!("What it has downloaded or built before. It gets that again when a project needs it, which takes time and data."),
        };
        Choice {
            id: format!("dev-{}", self.id),
            group: if own { Group::Permanent } else { Group::default() },
            title: tr!("Packages of {name}", name = self.name),
            note,
            patterns: self.patterns(pc),
            program: self.name.into(),
            processes: self.processes.iter().map(|p| p.to_string()).collect(),
            ..Choice::default()
        }
    }
}

/// Is there anything that this could be about?
pub fn any(pc: &Pc) -> bool {
    TOOLS.iter().any(|name| pc.have(name))
        || STORES.iter().chain([&MAVEN]).any(|store| store.patterns(pc).iter().any(|p| !cleanup::find(pc, p).is_empty()))
}

// ---------- what was built in projects ----------------------------------------------------

/// What a tool has made in the folder of a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Made {
    Cargo,
    Node,
    Web,
    Gradle,
    Maven,
    CMake,
    Meson,
    Python,
    Haskell,
    Elixir,
    /// The packages that a project in Elixir has downloaded.
    Mix,
    Zig,
    Dart,
    Godot,
    Unity,
    Unreal,
}

impl Made {
    fn name(self) -> &'static str {
        match self {
            Made::Cargo => "Rust",
            Made::Node | Made::Web => "JavaScript",
            Made::Gradle => "Gradle",
            Made::Maven => "Maven",
            Made::CMake => "CMake",
            Made::Meson => "Meson",
            Made::Python => "Python",
            Made::Haskell => "Haskell",
            Made::Elixir | Made::Mix => "Elixir",
            Made::Zig => "Zig",
            Made::Dart => "Dart, Flutter",
            Made::Godot => "Godot",
            Made::Unity => "Unity",
            Made::Unreal => "Unreal Engine",
        }
    }

    fn note(self) -> String {
        match self {
            Made::Node => {
                tr!("Downloaded packages. The project doesn't run without them until they are installed again, such as with \"npm install\".")
            }
            Made::Mix => tr!("Downloaded packages. The project can't be built without them until they are fetched again, with \"mix deps.get\"."),
            Made::Godot | Made::Unity | Made::Unreal => {
                tr!("Imported files and other work of the editor. It makes them again when the project is opened, which can take long.")
            }
            _ => tr!("What was built from the source code. The next build makes it again."),
        }
    }
}

fn has(folder: &Path, name: &str) -> bool {
    folder.join(name).symlink_metadata().is_ok()
}

/// Is there a file with this ending?
fn has_end(folder: &Path, end: &str) -> bool {
    fs::read_dir(folder).is_ok_and(|all| all.flatten().any(|e| e.file_name().to_string_lossy().ends_with(end)))
}

/// Does it hold the user's folders, such as Documents, or is it right in the home folder? A build that ended up there has company.
fn is_common(pc: &Pc, path: &Path) -> bool {
    let said = fs::read_to_string(pc.home.join(".config/user-dirs.dirs")).unwrap_or_default();
    let named = said.lines().filter_map(|line| line.split_once('=')?.1.trim_matches('"').strip_prefix("$HOME/"));
    path.parent() == Some(&pc.home) || named.map(|name| pc.home.join(name)).any(|folder| folder.starts_with(path))
}

/// Did a tool make this folder? Its name alone proves nothing: what the tool leaves inside, or the plan of the project beside it, has to be there too.
pub fn made(pc: &Pc, path: &Path) -> Option<Made> {
    let (name, beside) = (path.file_name()?.to_str()?, path.parent()?);
    let web = || has(beside, "package.json");
    let locks = ["package-lock.json", "npm-shrinkwrap.json", "yarn.lock", "pnpm-lock.yaml", "bun.lock", "bun.lockb"];
    let gradle = || has(beside, "build.gradle") || has(beside, "build.gradle.kts");
    let found = match name {
        "target" if has(beside, "Cargo.toml") && (has(path, "CACHEDIR.TAG") || has(path, ".rustc_info.json")) => Made::Cargo,
        "target" if has(beside, "pom.xml") && ["classes", "maven-status", "maven-archiver"].iter().any(|n| has(path, n)) => Made::Maven,
        // programs that were unpacked somewhere have such a folder too, and need it
        "node_modules" if web() && locks.iter().any(|lock| has(beside, lock)) && !beside.ends_with("resources/app") => Made::Node,
        ".next" | ".nuxt" | ".svelte-kit" | ".turbo" | ".parcel-cache" | ".angular" if web() => Made::Web,
        // the one in the home folder has the settings and passwords of all projects
        ".gradle" if beside == pc.home => return None,
        ".gradle" if gradle() || has(beside, "settings.gradle") || has(beside, "settings.gradle.kts") => Made::Gradle,
        "build" if gradle() && ["classes", "intermediates", "libs", "tmp", "generated"].iter().any(|n| has(path, n)) => Made::Gradle,
        ".tox" | ".nox" if has(beside, "tox.ini") || has(beside, "pyproject.toml") || has(beside, "noxfile.py") => Made::Python,
        ".mypy_cache" | ".pytest_cache" | ".ruff_cache" if has(path, "CACHEDIR.TAG") => Made::Python,
        ".stack-work" if has(beside, "stack.yaml") => Made::Haskell,
        "dist-newstyle" if has(path, "cache") && (has(beside, "cabal.project") || has_end(beside, ".cabal")) => Made::Haskell,
        "_build" if has(beside, "mix.exs") => Made::Elixir,
        "deps" if has(beside, "mix.exs") => Made::Mix,
        "zig-cache" | ".zig-cache" if has(beside, "build.zig") => Made::Zig,
        ".dart_tool" if has(beside, "pubspec.yaml") => Made::Dart,
        ".godot" if has(beside, "project.godot") => Made::Godot,
        "Library" if has(beside, "Assets") && has(beside, "ProjectSettings") && has(path, "ScriptAssemblies") => Made::Unity,
        "Intermediate" | "DerivedDataCache" if has_end(beside, ".uproject") => Made::Unreal,
        _ if has(path, "CMakeCache.txt") && has(path, "CMakeFiles") && !is_common(pc, path) => {
            // not where the source code is in the same folder
            let text = String::from_utf8_lossy(&fs::read(path.join("CMakeCache.txt")).ok()?).into_owned();
            let source = text.lines().find_map(|line| line.strip_prefix("CMAKE_HOME_DIRECTORY:INTERNAL="))?;
            if has(path, "CMakeLists.txt") || Path::new(source).starts_with(path) || !Path::new(source).join("CMakeLists.txt").exists() {
                return None;
            }
            Made::CMake
        }
        _ if has(path, "meson-private") && has(path, "meson-info") && has(path, "build.ninja") && !has(path, "meson.build") => {
            if is_common(pc, path) {
                return None;
            }
            Made::Meson
        }
        _ => return None,
    };
    Some(found)
}

/// Endings of what a build writes into its folder. All others can be the user's: what they write and collect, and what a program has made that was
/// started there, such as the results of a simulation.
const BUILT: &str = " a cmake dll dwo dylib elf exe exp gch gcda gcno gmo gresource hex ilk includecache ko la lib lo make marks ninja o pc pch \
    qm rsp so stamp symbols typelib ";
/// What these tools write into a build, wherever in it.
const WRITTEN: [&str; 10] = [
    ".ninja_log",
    ".ninja_deps",
    ".ninja_lock",
    "CMakeCache.txt",
    "TargetDirectories.txt",
    "CMakeRuleHashes.txt",
    "CTestCostData.txt",
    "install_manifest.txt",
    "meson-logs.txt",
    "compile_commands.json",
];

/// Translations that a build has made. Source code of another language has the same ending.
const TRANSLATIONS: [&[u8]; 2] = [b"\xde\x12\x04\x95", b"\x95\x04\x12\xde"];

/// Names that people use, too, with what stands at the start of the file when such a tool has written it.
const MARKED: [(&str, &str); 3] = [
    ("Makefile", "# CMAKE generated file:"),
    (".gitignore", "# This file is autogenerated by Meson."),
    (".hgignore", "# This file is autogenerated by Meson."),
];

/// CMake and Meson build in any folder that they are started in, also in one that has the user's own files. Then those are older than the
/// build, or files that no build writes. In doubt nothing is offered: that a build stays does no harm.
fn has_company(pc: &Pc, path: &Path, kind: Made) -> bool {
    let tool = match kind {
        Made::CMake => "CMakeFiles",
        Made::Meson => "meson-private",
        _ => return false,
    };
    let is_own = |file: &Path| {
        let within = file.strip_prefix(path).unwrap_or(file);
        let folder = |part: std::path::Component| {
            let name = part.as_os_str().to_string_lossy();
            // the second one: what editors ask CMake
            ["CMakeFiles", ".cmake", "_deps", "Testing", "meson-private", "meson-info", "meson-logs"].contains(&&name[..])
                || name.ends_with("_autogen")
                || name.ends_with(".p")
        };
        within.parent().is_some_and(|above| above.components().any(folder))
    };
    let first = entries(pc, &path.join(tool), 0.0).filter_map(|(_, st)| st).filter(Stat::is_file).map(|st| st.mtime).fold(f64::INFINITY, f64::min);
    entries(pc, path, 0.0).any(|(file, st)| {
        let Some(st) = st else { return true };
        if st.is_dir() || is_own(&file) {
            return false;
        }
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        if WRITTEN.contains(&&name[..]) {
            return false;
        }
        if let Some((_, start)) = MARKED.iter().find(|(one, _)| *one == name) {
            return crate::files::content(&file, start.len() as u64).is_none_or(|head| head != start.as_bytes());
        }
        let built = match file.extension().map(|end| end.to_string_lossy().to_lowercase()) {
            // the version of a library
            Some(end) if end.bytes().all(|b| b.is_ascii_digit()) => name.contains(".so."),
            Some(end) if end == "mo" => crate::files::content(&file, 4).is_some_and(|head| TRANSLATIONS.contains(&&head[..])),
            Some(end) => BUILT.split_whitespace().any(|one| one == end),
            // a program. What one has written often has no ending, either
            None => crate::files::content(&file, 4).is_some_and(|head| head == b"\x7fELF"),
        };
        // some file systems only keep whole seconds
        st.mtime < first - 2.0 || !built
    })
}

/// Something of the user's own can be in it: a repository, such as of a library that a build has fetched, and that somebody then has worked on.
fn holds_repository(pc: &Pc, path: &Path) -> bool {
    entries(pc, path, 0.0).any(|(path, _)| path.file_name() == Some(OsStr::new(".git")))
}

/// Godot has the passwords of an export in there, and no other copy of them.
fn has_passwords(path: &Path, kind: Made) -> bool {
    kind == Made::Godot && path.join("export_credentials.cfg").symlink_metadata().is_ok()
}

/// Somebody has put it into the repository of the project, so it isn't only built.
fn is_kept(pc: &Pc, path: &Path) -> bool {
    let (Some(beside), Some(name)) = (path.parent(), path.file_name()) else { return true };
    let in_repository = beside.ancestors().take_while(|above| *above != pc.home).any(|above| has(above, ".git"));
    if !in_repository {
        return false;
    }
    // the settings of a repository that was only downloaded can name programs that git starts
    let env =
        [("GIT_ALLOW_PROTOCOL", "none"), ("GIT_NO_LAZY_FETCH", "1"), ("GIT_OPTIONAL_LOCKS", "0")].map(|(name, value)| (name, OsStr::new(value)));
    let quiet = ["git", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-C"].map(OsStr::new);
    let said = pc.ask(20.0, &env, quiet.into_iter().chain([beside.as_os_str(), "ls-files".as_ref(), "-z".as_ref(), "--".as_ref(), name]));
    said.code != 0 || !said.out.is_empty()
}

/// All of them below the home folder. Hidden folders, links and other disks are left out. stop: somebody has pressed Stop.
fn builds(pc: &Pc, stop: &dyn Fn() -> bool) -> Vec<(PathBuf, Made)> {
    let (mounted, disk) = (mounts(pc), Stat::of(&pc.home).map_or(0, |st| st.dev));
    let (mut found, mut todo) = (vec![], vec![(pc.home.clone(), 0)]);
    while let Some((folder, depth)) = todo.pop() {
        if stop() {
            return vec![];
        }
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let is_there = Stat::of(&path).is_ok_and(|st| st.is_dir() && st.dev == disk) && !mounted.contains(&path);
            if !is_there {
                continue;
            }
            if let Some(kind) = made(pc, &path) {
                found.push((path, kind));
            } else if depth < DEEPEST && !entry.file_name().to_string_lossy().starts_with('.') && entry.file_name() != "node_modules" {
                todo.push((path, depth + 1));
            }
        }
    }
    found
}

/// Which program works in this project right now, or has a file open or runs from one in these folders.
fn works_in(pc: &Pc, project: Option<&Path>, folders: &[PathBuf]) -> Option<String> {
    let real: Vec<PathBuf> = folders.iter().map(|folder| crate::files::real_path(folder)).collect();
    let project = project.map(crate::files::real_path);
    let inside = |path: &Path| real.iter().any(|folder| path.starts_with(folder));
    pc.list("/proc").into_iter().find_map(|p| {
        let names = names_of(pc, &p, false);
        let is_shell = names.is_empty() || names.iter().any(|name| SHELLS.contains(&&name[..]));
        let stands = || project.as_ref().is_some_and(|project| fs::read_link(p.join("cwd")).is_ok_and(|cwd| cwd.starts_with(project)));
        let opens = || cleanup::opens(&p).iter().any(|path| inside(path));
        (!names.is_empty() && (!is_shell && stands() || opens())).then(|| names.into_iter().min()).flatten()
    })
}

/// Tools that are only a script for another program, which then is what runs.
const RUNNERS: [&str; 4] = ["node", "nodejs", "java", "php"];

/// Does one of these tools run right now, under the name of the program that it is written for?
fn runs(pc: &Pc, tools: &[&str]) -> bool {
    pc.list("/proc").into_iter().filter(|p| names_of(pc, p, false).iter().any(|name| RUNNERS.contains(&&name[..]))).any(|p| {
        let said = fs::read(p.join("cmdline")).unwrap_or_default();
        let said = String::from_utf8_lossy(&said).into_owned();
        said.split(['\0', ' ']).filter(|word| !word.is_empty()).any(|word| {
            let name = word.rsplit('/').next().unwrap_or(word);
            let name = [".cjs", ".mjs", ".js", ".phar", "-cli"].iter().fold(name, |name, end| name.strip_suffix(end).unwrap_or(name));
            let named = |what: &str| tools.contains(&what);
            named(name)
                || named("gradle") && word.contains("org.gradle.")
                || named("mvn") && (word.contains("plexus.classworlds") || word.contains("mvndaemon"))
        })
    })
}

/// Its owner can take the write protection off, which Go puts on what it downloads.
fn loosen(pc: &Pc, path: &Path) {
    let Ok(never) = keep::guard(pc) else { return }; // then nothing is deleted either
    for (folder, st) in entries(pc, path, 0.0).filter_map(|(path, st)| Some((path, st.filter(Stat::is_dir)?))) {
        if st.mode & 0o300 != 0o300 && !never.covers(&folder) {
            let _ = fs::set_permissions(&folder, fs::Permissions::from_mode(st.mode & 0o7777 | 0o700));
        }
    }
}

/// When it was last built: the newest thing right in it.
fn last(path: &Path) -> f64 {
    let inside = fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path());
    inside.chain([path.into()]).filter_map(|p| Stat::of(&p).ok()).map(|st| st.mtime).fold(0.0, f64::max)
}

fn age(pc: &Pc, at: f64) -> String {
    match ((pc.now() - at) / 86400.0).max(0.0) as usize {
        0 => tr!("last built today"),
        n => crate::trn!("last built {n} day ago", "last built {n} days ago", n),
    }
}

// ---------- the list ------------------------------------------------------------------------

#[derive(Default)]
pub struct Found {
    pub fixes: Vec<Fix>,
    /// Bytes of all of them.
    pub size: u64,
    /// So many aren't offered, because there can be work of the user in them.
    pub kept: usize,
    /// So many small or further ones aren't listed.
    pub more: usize,
}

/// The group of what was built in projects.
pub const BUILDS: &str = "builds";

/// The step with one more question before anything goes. ask: why it stays.
fn guarded(fix: Fix, ask: impl Fn(&Pc) -> Option<String> + Send + Sync + 'static, before: impl Fn(&Pc) + Send + Sync + 'static) -> Fix {
    let Some(work) = fix.job.clone() else { return fix };
    let act = std::sync::Arc::new(move |pc: &Pc, emit: &mut dyn crate::pc::Emit| {
        if let Some(why) = ask(pc) {
            emit.line(&why);
            return ended::BLOCKED.into();
        }
        before(pc);
        work(pc, emit)
    });
    Fix { job: Some(act), ..fix }
}

/// stop: somebody has pressed Stop.
pub fn look(pc: &Pc, stop: &dyn Fn() -> bool) -> Result<Found, Unreadable> {
    let (now, never) = (Programs::now(pc), keep::guard(pc)?);
    let mut found = Found::default();
    for store in STORES.iter().chain([&MAVEN]) {
        if stop() {
            return Ok(found);
        }
        let choice = store.choice(pc);
        let Some(size) = measure(pc, &choice, &now)?.filter(|size| *size >= LEAST) else { continue };
        let (patterns, places) = (choice.patterns.clone(), choice.patterns.clone());
        let mut fix = as_fix(pc, &choice, size, Some(&now))?;
        let why = move |pc: &Pc| {
            let folders: Vec<PathBuf> = places.iter().flat_map(|p| cleanup::find(pc, p)).collect();
            if runs(pc, store.processes) {
                return Some(tr!("Close {program} first", program = store.name));
            }
            works_in(pc, None, &folders).map(|program| tr!("{program} uses it right now", program))
        };
        if fix.blocked.is_empty() {
            fix.blocked = why(pc).unwrap_or_default();
        }
        let ease = move |pc: &Pc| patterns.iter().flat_map(|p| cleanup::find(pc, p)).for_each(|path| loosen(pc, &path));
        found.fixes.push(guarded(fix, why, ease));
    }
    let mut all: Vec<Fix> = vec![];
    for (path, kind) in builds(pc, stop) {
        if stop() {
            return Ok(found);
        }
        if never.near(&path) {
            continue;
        }
        let project = path.parent().unwrap_or(&path).to_path_buf();
        let choice = Choice {
            id: format!("dev-build {}", path.display()),
            title: format!("{} ({})", cleanup::shown(pc, &path), kind.name()),
            note: format!("{} {}", kind.note(), tr!("It was {age}.", age = age(pc, last(&path)))),
            patterns: vec![Pattern::inside(pc, &path)],
            ..Choice::default()
        };
        let Some(size) = measure(pc, &choice, &now)? else { continue };
        if size < LEAST {
            found.more += 1;
            continue;
        }
        if is_kept(pc, &path) || holds_repository(pc, &path) || has_company(pc, &path, kind) || has_passwords(&path, kind) {
            found.kept += 1;
            continue;
        }
        let mut fix = as_fix(pc, &choice, size, Some(&now))?;
        fix.group = BUILDS.into();
        if let Some(program) = works_in(pc, Some(&project), std::slice::from_ref(&path)).filter(|_| fix.blocked.is_empty()) {
            fix.blocked = tr!("{program} works in this project right now", program);
        }
        let (at, mine) = (path.clone(), path.clone());
        let why = move |pc: &Pc| {
            let is_same = made(pc, &at) == Some(kind) && !has_company(pc, &at, kind) && !has_passwords(&at, kind);
            if !is_same || is_kept(pc, &at) || holds_repository(pc, &at) {
                return Some(tr!("{path} isn't what it was when it was listed, so it stays.", path = cleanup::shown(pc, &at)));
            }
            works_in(pc, Some(&project), std::slice::from_ref(&at))
                .map(|program| tr!("{program} works in this project right now, so nothing was deleted.", program))
        };
        all.push(guarded(fix, why, move |pc| loosen(pc, &mine)));
    }
    all.sort_by_key(|fix| std::cmp::Reverse(fix.size));
    found.more += all.len().saturating_sub(MOST);
    all.truncate(MOST);
    found.fixes.extend(all);
    found.size = found.fixes.iter().map(|fix| fix.size).sum();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::{Home, act, list};

    fn big(home: &Home, name: &str) {
        home.put(name, [b"\x7fELF".to_vec(), vec![7u8; 2 << 20]].concat());
    }

    fn titles(found: &Found) -> Vec<String> {
        found.fixes.iter().map(|fix| fix.title.clone()).collect()
    }

    #[test]
    fn only_what_a_tool_has_made() {
        let home = Home::new();
        let yes = [
            ("code/a/target/debug/a", &["code/a/Cargo.toml", "code/a/target/CACHEDIR.TAG"][..]),
            ("code/web/node_modules/x/x.js", &["code/web/package.json", "code/web/package-lock.json"]),
            ("code/web/.next/cache/x", &[]),
            ("code/jar/target/classes/x", &["code/jar/pom.xml"]),
            ("code/mix/_build/dev/x", &["code/mix/mix.exs"]),
            ("code/mix/deps/a/x", &[]),
            ("code/app/build/intermediates/x", &["code/app/build.gradle.kts"]),
            ("code/c/out/x.o", &["code/c/CMakeLists.txt", "code/c/out/CMakeFiles/a"]),
            ("code/m/out/x.o", &["code/m/meson.build", "code/m/out/meson-private/a", "code/m/out/meson-info/a", "code/m/out/build.ninja"]),
            ("games/mine/.godot/imported/x", &["games/mine/project.godot"]),
        ];
        // the same names, but nothing says that a tool made them
        let no = [
            ("code/b/target/x", &["code/b/Cargo.toml"][..]),
            ("photos/target/x", &[]),
            ("apps/chat/resources/app/node_modules/x", &["apps/chat/resources/app/package.json", "apps/chat/resources/app/package-lock.json"]),
            ("apps/tool/node_modules/x", &["apps/tool/package.json"]),
            ("music/build/x", &[]),
            ("code/insource/x.o", &["code/insource/CMakeLists.txt", "code/insource/CMakeCache.txt", "code/insource/CMakeFiles/a"]),
            (".hidden/a/target/x", &[".hidden/a/Cargo.toml", ".hidden/a/target/CACHEDIR.TAG"]),
        ];
        for (file, more) in yes.iter().chain(&no) {
            big(&home, file);
            more.iter().for_each(|name| drop(home.put(name, "x")));
        }
        let source = format!("CMAKE_HOME_DIRECTORY:INTERNAL={}\n", home.path("code/c").display());
        home.put("code/c/out/CMakeCache.txt", source);
        let found = look(&home.pc, &|| false).unwrap();
        let mut all: Vec<String> = titles(&found);
        all.sort();
        assert_eq!(
            all,
            [
                "~/code/a/target (Rust)",
                "~/code/app/build (Gradle)",
                "~/code/c/out (CMake)",
                "~/code/jar/target (Maven)",
                "~/code/m/out (Meson)",
                "~/code/mix/_build (Elixir)",
                "~/code/mix/deps (Elixir)",
                "~/code/web/.next (JavaScript)",
                "~/code/web/node_modules (JavaScript)",
                "~/games/mine/.godot (Godot)"
            ]
        );
        for (name, says) in [("mix/_build", "The next build makes it again."), ("mix/deps", "mix deps.get"), ("web/node_modules", "npm install")] {
            assert!(found.fixes.iter().any(|fix| fix.title.contains(name) && fix.note.contains(says)), "{name}");
        }
        assert!(found.fixes.iter().all(|fix| fix.group == BUILDS && fix.deletes && fix.blocked.is_empty()) && found.size >= 16 << 20);
        assert!(titles(&look(&home.pc, &|| true).unwrap()).is_empty());
    }

    /// The editor can't make these again.
    #[test]
    fn passwords_of_an_export() {
        let home = Home::new();
        home.put("games/mine/project.godot", "");
        big(&home, "games/mine/.godot/imported/x");
        let found = look(&home.pc, &|| false).unwrap();
        assert_eq!(titles(&found), ["~/games/mine/.godot (Godot)"]);
        home.put("games/mine/.godot/export_credentials.cfg", "[preset.0]");
        let (code, said) = act(&home.pc, &found.fixes[0]);
        assert!(
            code != 0 && said.iter().any(|line| line.contains("isn't what it was")) && home.path("games/mine/.godot/imported/x").exists(),
            "{said:?}"
        );
        let found = look(&home.pc, &|| false).unwrap();
        assert_eq!((titles(&found).len(), found.kept), (0, 1));
    }

    #[test]
    fn a_build_goes_and_the_code_stays() {
        let home = Home::new();
        big(&home, "code/a/target/debug/a");
        ["code/a/Cargo.toml", "code/a/src/main.rs", "code/a/target/CACHEDIR.TAG"].iter().for_each(|name| drop(home.put(name, "x")));
        let fix = look(&home.pc, &|| false).unwrap().fixes.remove(0);
        assert!(fix.note.contains("The next build makes it again.") && fix.note.contains("last built today"), "{}", fix.note);
        let (code, lines) = list(&home.pc, &fix);
        assert!(code == ended::DONE && lines[0].starts_with("~/code/a/target  2"), "{lines:?}");
        // it isn't a build any more
        let tag = home.path("code/a/target/CACHEDIR.TAG");
        fs::remove_file(&tag).unwrap();
        assert_eq!(act(&home.pc, &fix).0, ended::BLOCKED);
        assert!(home.path("code/a/target/debug/a").exists());
        home.put("code/a/target/CACHEDIR.TAG", "x");
        let (code, lines) = act(&home.pc, &fix);
        assert_eq!(code, ended::DONE, "{lines:?}");
        assert!(!home.path("code/a/target").exists() && home.path("code/a/src/main.rs").exists() && home.path("code/a/Cargo.toml").exists());
    }

    #[test]
    fn what_can_hold_work_of_the_user_stays() {
        let home = Home::new();
        for name in ["one", "two", "three"] {
            big(&home, &format!("code/{name}/target/debug/a"));
            [format!("code/{name}/Cargo.toml"), format!("code/{name}/target/CACHEDIR.TAG")].iter().for_each(|name| drop(home.put(name, "x")));
        }
        home.put("code/one/target/debug/library/.git/HEAD", "x");
        home.keep(&["code/two"]);
        let found = look(&home.pc, &|| false).unwrap();
        assert_eq!((titles(&found), found.kept), (vec!["~/code/three/target (Rust)".to_string()], 1));
        // in the repository, and this PC has no git that could say what is kept there
        home.put("code/three/.git/HEAD", "x");
        assert_eq!(look(&home.pc, &|| false).unwrap().kept, 2);
    }

    #[test]
    fn downloaded_packages() {
        let home = Home::new();
        assert!(!any(&home.pc));
        big(&home, ".cargo/registry/cache/index/a.crate");
        big(&home, ".cargo/bin/tool");
        big(&home, "go/pkg/mod/example.org/x@v1/x.go");
        big(&home, "go/src/mine/x.go");
        big(&home, ".m2/repository/org/x.jar");
        home.put(".cache/pip/small", "x");
        assert!(any(&home.pc));
        let mode = |name: &str, mode: u32| fs::set_permissions(home.path(name), fs::Permissions::from_mode(mode)).unwrap();
        mode("go/pkg/mod/example.org/x@v1/x.go", 0o444);
        mode("go/pkg/mod/example.org/x@v1", 0o555);
        let found = look(&home.pc, &|| false).unwrap();
        assert_eq!(titles(&found), ["Packages of Cargo (Rust)", "Packages of Go", "Packages of Maven (Java)"]);
        assert_eq!(found.fixes.iter().map(|fix| &fix.group[..]).collect::<Vec<_>>(), [Group::default().word(), Group::default().word(), "permanent"]);
        for fix in &found.fixes[..2] {
            assert_eq!(list(&home.pc, fix).0, ended::DONE);
            let (code, lines) = act(&home.pc, fix);
            assert_eq!(code, ended::DONE, "{lines:?}");
        }
        assert!(!home.path(".cargo/registry/cache").exists() && !home.path("go/pkg/mod").exists());
        assert!(home.path(".cargo/bin/tool").exists() && home.path("go/src/mine/x.go").exists() && home.path(".m2/repository/org/x.jar").exists());
    }

    #[test]
    fn a_project_that_is_worked_on() {
        let home = Home::new();
        big(&home, "code/a/target/debug/a");
        ["code/a/Cargo.toml", "code/a/target/CACHEDIR.TAG"].iter().for_each(|name| drop(home.put(name, "x")));
        let process = home.process("server", &[], &[]);
        std::os::unix::fs::symlink(home.path("code/a"), process.join("cwd")).unwrap();
        assert_eq!(look(&home.pc, &|| false).unwrap().fixes[0].blocked, "server works in this project right now");
        let _ = fs::remove_dir_all(process);
        let shell = home.process("bash", &[], &[]);
        std::os::unix::fs::symlink(home.path("code/a"), shell.join("cwd")).unwrap();
        assert!(look(&home.pc, &|| false).unwrap().fixes[0].blocked.is_empty());
    }

    /// What cmake leaves in the folder that it is started in.
    fn configure(home: &Home, folder: &str) {
        home.put("code/c/CMakeLists.txt", "x");
        home.put(&format!("{folder}/CMakeFiles/a.o"), "x");
        home.put(&format!("{folder}/CMakeCache.txt"), format!("CMAKE_HOME_DIRECTORY:INTERNAL={}\n", home.path("code/c").display()));
    }

    #[test]
    fn cmake_in_a_folder_with_work_in_it() {
        let home = Home::new();
        // started in the folder of the source code, right in the home folder, and in the user's own folder for documents
        big(&home, "code/c/src/tool");
        home.put("code/c/src/main.cpp", "x");
        big(&home, "Documents/thesis");
        big(&home, "data/papers/thesis");
        home.put(".config/user-dirs.dirs", "# a comment\nXDG_DOCUMENTS_DIR=\"$HOME/data/papers\"\nXDG_MUSIC_DIR=\"$HOME/\"\n");
        big(&home, "code/old/binary");
        home.age(&home.path("code/old/binary"), 2.0);
        ["code/c/src", "Documents", "data/papers", "code/old"].iter().for_each(|folder| configure(&home, folder));
        let found = look(&home.pc, &|| false).unwrap();
        assert_eq!((titles(&found), found.kept), (vec![], 2));
        // what it has written itself doesn't count
        big(&home, "code/c/out/tool");
        ["CMakeFiles/a/a.cpp", "_deps/x-src/x.cpp", "a_autogen/moc.cpp", "compile_commands.json", "TargetDirectories.txt"]
            .iter()
            .for_each(|name| drop(home.put(&format!("code/c/out/{name}"), "x")));
        let makefile = "# CMAKE generated file: DO NOT EDIT!\n# Generated by \"Unix Makefiles\" Generator\n";
        ["Makefile", "sub/Makefile"].iter().for_each(|name| drop(home.put(&format!("code/c/out/{name}"), makefile)));
        configure(&home, "code/c/out");
        let found = look(&home.pc, &|| false).unwrap();
        assert_eq!(titles(&found), ["~/code/c/out (CMake)"]);
        // what a program has made that was started there
        for result in [
            "result.h5",
            "data.sqlite",
            "out.json",
            "x.xyz",
            "results",
            "dump.5000",
            "density.0001",
            "beam.res",
            "Makefile",
            ".gitignore",
            "mesh.obj",
            "run.pdb",
            "density.map",
            "Pump.mo",
        ] {
            let file = home.put(&format!("code/c/out/runs/{result}"), "x");
            let found = look(&home.pc, &|| false).unwrap();
            assert_eq!((titles(&found), found.kept), (vec![], 3), "{result}");
            fs::remove_file(file).unwrap();
        }
        ["libx.so.1.2", "a.o", "b.a", ".ninja_log"].iter().for_each(|name| drop(home.put(&format!("code/c/out/{name}"), "x")));
        home.put("code/c/out/tests/run", b"\x7fELF2");
        home.put("code/c/out/po/de.mo", b"\xde\x12\x04\x95\0");
        home.put("code/c/out/.cmake/api/v1/reply/index-x.json", "{}");
        assert_eq!(titles(&look(&home.pc, &|| false).unwrap()), ["~/code/c/out (CMake)"]);
        // somebody has put something there since
        home.put("code/c/out/notes.md", "x");
        assert_eq!(act(&home.pc, &found.fixes[0]).0, ended::BLOCKED);
        assert!(home.path("code/c/out/tool").exists());
    }

    /// Meson puts two files for repositories into every new folder.
    #[test]
    fn meson_with_its_own_files() {
        let home = Home::new();
        big(&home, "code/m/out/tool.p/x.o");
        let own = "# This file is autogenerated by Meson. If you change or delete it, it won't be recreated.\n";
        for (name, text) in [
            ("meson.build", "x"),
            ("out/meson-private/a", "x"),
            ("out/meson-info/a", "x"),
            ("out/build.ninja", "x"),
            ("out/.gitignore", &format!("{own}*\n")),
            ("out/.hgignore", &format!("{own}syntax: glob\n**/*\n")),
        ] {
            home.put(&format!("code/m/{name}"), text);
        }
        assert_eq!(titles(&look(&home.pc, &|| false).unwrap()), ["~/code/m/out (Meson)"]);
        for name in ["out/.gitignore", "out/Makefile"] {
            home.put(&format!("code/m/{name}"), "flash:\n\tninja flash\n");
            assert_eq!(titles(&look(&home.pc, &|| false).unwrap()), Vec::<String>::new(), "{name}");
            fs::remove_file(home.path(&format!("code/m/{name}"))).unwrap();
        }
    }

    #[test]
    fn the_folder_of_gradle_in_the_home_folder_is_no_build() {
        let home = Home::new();
        home.put("settings.gradle", "x");
        home.put(".gradle/gradle.properties", "signingPassword=x");
        big(&home, ".gradle/caches/x");
        assert_eq!(titles(&look(&home.pc, &|| false).unwrap()), ["Packages of Gradle (Java, Android)"]);
    }

    #[test]
    fn a_downloaded_repository_starts_nothing() {
        let home = Home::new();
        let git = Path::new("/usr/bin/git");
        if !git.exists() {
            return;
        }
        big(&home, "Downloads/x/target/debug/a");
        ["Cargo.toml", "target/CACHEDIR.TAG", ".git/objects/a", ".git/refs/a"].iter().for_each(|n| drop(home.put(&format!("Downloads/x/{n}"), "x")));
        home.put("Downloads/x/.git/HEAD", "ref: refs/heads/main\n");
        let proof = home.path("it ran");
        home.put("Downloads/x/.git/config", format!("[core]\n\trepositoryformatversion = 0\n\tfsmonitor = \"touch '{}'; false\"\n", proof.display()));
        fs::create_dir_all(home.pc.path("/usr/bin")).unwrap();
        std::os::unix::fs::symlink(git, home.pc.path("/usr/bin/git")).unwrap();
        let pc = home.pc.clone().with_env("PATH", format!("{}:/usr/bin:/bin", home.pc.path("/usr/bin").display()));
        let found = look(&pc, &|| false).unwrap();
        assert!(!proof.exists());
        assert_eq!((titles(&found), found.kept), (vec!["~/Downloads/x/target (Rust)".to_string()], 0), "git answered");
    }

    #[test]
    fn nothing_goes_under_a_program_that_uses_it() {
        let home = Home::new();
        big(&home, "code/a/target/debug/server");
        ["code/a/Cargo.toml", "code/a/target/CACHEDIR.TAG"].iter().for_each(|name| drop(home.put(name, "x")));
        big(&home, ".gradle/caches/a.jar");
        big(&home, ".npm/_cacache/a");
        let blocked = || look(&home.pc, &|| false).unwrap().fixes.iter().map(|fix| fix.blocked.clone()).collect::<Vec<_>>();
        assert_eq!(blocked(), ["", "", ""]);
        // started from another folder, a daemon with an open file, and a script with the name of the program that runs it
        let server = home.process("server", &[], &[]);
        std::os::unix::fs::symlink(home.path("code/a/target/debug/server"), server.join("exe")).unwrap();
        home.process("java", &[&home.path(".gradle/caches/a.jar")], &[]);
        let node = home.process("node", &[], &[]);
        fs::write(node.join("cmdline"), "node\0/usr/lib/node_modules/npm/bin/npm-cli.js\0install\0").unwrap();
        assert_eq!(blocked(), ["Close npm (JavaScript) first", "java uses it right now", "server works in this project right now"]);
        for (said, busy) in [("npm install express\0", true), ("node\0/home/a/npm/server.js\0", false)] {
            fs::write(node.join("cmdline"), said).unwrap();
            assert_eq!(!blocked()[0].is_empty(), busy, "{said}");
        }
        fs::write(node.join("cmdline"), "node\0x").unwrap();
        let java = home.process("java", &[], &[]);
        fs::write(java.join("cmdline"), "java\0-cp\0/opt/maven/boot/plexus-classworlds-2.8.jar\0org.codehaus.plexus.classworlds.launcher.Launcher\0")
            .unwrap();
        assert!(runs(&home.pc, MAVEN.processes) && !runs(&home.pc, &["gradle"]));
    }

    #[test]
    fn what_scripts_for_deno_keep_stays() {
        let home = Home::new();
        big(&home, ".cache/deno/npm/x");
        home.put(".cache/deno/location_data/a/kv.sqlite3", "x");
        let fix = look(&home.pc, &|| false).unwrap().fixes.remove(0);
        assert_eq!((list(&home.pc, &fix).0, act(&home.pc, &fix).0), (ended::DONE, ended::DONE));
        assert!(!home.path(".cache/deno/npm").exists() && home.path(".cache/deno/location_data/a/kv.sqlite3").exists());
        assert!(cleanup::only_copy(&home.path(".cache/deno/location_data")));
    }

    #[test]
    fn write_protection_on_the_never_touch_list_stays() {
        let home = Home::new();
        big(&home, "go/pkg/mod/mine/x.go");
        big(&home, "go/pkg/mod/other/x.go");
        let mode = |name: &str| fs::metadata(home.path(name)).unwrap().permissions().mode() & 0o777;
        fs::set_permissions(home.path("go/pkg/mod/mine"), fs::Permissions::from_mode(0o555)).unwrap();
        home.keep(&["go/pkg/mod/mine"]);
        let fix = look(&home.pc, &|| false).unwrap().fixes.remove(0);
        list(&home.pc, &fix);
        act(&home.pc, &fix);
        assert!(!home.path("go/pkg/mod/other").exists());
        assert_eq!(mode("go/pkg/mod/mine"), 0o555);
    }
}
