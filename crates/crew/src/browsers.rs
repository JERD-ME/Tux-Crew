// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Browsers: where they keep their data, and which files each option on the Privacy page means.
//!
//! Chrome, Firefox and their many relatives are found by the files that every one of them makes, so a browser that this app has never
//! heard of is found as well: the lists of names here only make the texts nicer. The smaller browsers each have their own layout and are
//! listed one by one. Everything is looked for in the home folder itself and in the folders of all Flatpak and Snap apps.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde_json::Value;

use crate::cleanup::{Choice, Edit, Group, Keys, Pattern, below_home, dig, find, json_edit, line_edit, table_edit, user_folder, with_sqlite};
use crate::keep::{self, Unreadable};
use crate::pc::{Pc, in_folder};
use crate::{tr, trn};

/// What can be deleted, in the order of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Cache,
    History,
    Cookies,
    Forms,
    Tabs,
    Crashes,
    Passwords,
    Autofill,
    Bookmarks,
    Containers,
    Sites,
    Permissions,
}

/// The name of an option, its group and what is lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    pub title: String,
    pub group: Group,
    pub note: String,
}

fn words(title: impl Into<String>, group: Group, note: impl Into<String>) -> Words {
    Words { title: title.into(), group, note: note.into() }
}

impl Kind {
    /// The end of the id of its option.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Cache => "cache",
            Kind::History => "history",
            Kind::Cookies => "cookies",
            Kind::Forms => "forms",
            Kind::Tabs => "tabs",
            Kind::Crashes => "crashes",
            Kind::Passwords => "passwords",
            Kind::Autofill => "autofill",
            Kind::Bookmarks => "bookmarks",
            Kind::Containers => "containers",
            Kind::Sites => "sites",
            Kind::Permissions => "permissions",
        }
    }

    fn usual(self) -> Words {
        use Group::{Browsers, Permanent};
        match self {
            Kind::Cache => words("cache", Browsers, tr!("Copies of pages and pictures. Sites load a little slower the first time")),
            Kind::History => words(
                tr!("browsing and download history"),
                Browsers,
                tr!("Visited pages, downloads and address bar suggestions. Your bookmarks and files stay"),
            ),
            Kind::Cookies => words("cookies", Browsers, tr!("SIGNS YOU OUT of every website")),
            Kind::Forms => words(tr!("form and search entries"), Browsers, tr!("Suggestions from what you typed before")),
            Kind::Tabs => words(tr!("open tabs and windows"), Browsers, tr!("The tabs you had open can't be restored, pinned ones included")),
            Kind::Crashes => words(tr!("crash reports"), Browsers, ""),
            Kind::Passwords => words(
                tr!("saved passwords"),
                Permanent,
                tr!("Every password saved in this browser. If sync is on, they may be deleted on your other devices or come back"),
            ),
            Kind::Autofill => words(tr!("saved form data"), Permanent, tr!("Saved addresses, payment cards, form entries and custom search engines")),
            Kind::Bookmarks => words("bookmarks", Permanent, tr!("All bookmarks and their backups")),
            Kind::Containers => words("Multi-Account Containers", Permanent, tr!("Your containers and which sites belong to them")),
            Kind::Sites => words(
                tr!("data stored by websites"),
                Permanent,
                tr!("Offline files, drafts and settings of websites and of some extensions. Some web apps keep your only copy here"),
            ),
            Kind::Permissions => words(tr!("site settings"), Permanent, tr!("Permissions that you gave or refused, and zoom levels")),
        }
    }
}

fn both() -> Words {
    words(tr!("bookmarks and history"), Group::Permanent, tr!("All bookmarks, their backups and the history. This browser keeps them in one place"))
}

type Names = Vec<(Kind, Vec<String>)>;

#[derive(Clone, Default)]
pub struct Browser {
    pub id: String,
    pub name: String,
    pub processes: Vec<String>,
    /// While it runs, it has files in these open.
    pub profiles: Vec<PathBuf>,
    pub files: BTreeMap<Kind, Vec<Pattern>>,
    pub edits: BTreeMap<Kind, Vec<Edit>>,
    /// Where the usual ones don't fit.
    pub words: BTreeMap<Kind, Words>,
    /// Its folder is a link to somewhere else.
    pub linked: bool,
    /// Where it keeps its files, for one that isn't in the lists below.
    pub folder: String,
}

impl Browser {
    fn add<S: AsRef<str>>(&mut self, folder: &Pattern, kind: Kind, names: &[S]) {
        self.files.entry(kind).or_default().extend(names.iter().map(|name| folder.join(name.as_ref())));
    }

    fn add_all(&mut self, folder: &Pattern, kinds: &Names) {
        for (kind, names) in kinds {
            self.add(folder, *kind, names);
        }
    }

    pub fn options(&self) -> Vec<Choice> {
        let kinds: std::collections::BTreeSet<Kind> = self.files.keys().chain(self.edits.keys()).copied().collect();
        let option = |kind: Kind| {
            let Words { title, group, note } = self.words.get(&kind).cloned().unwrap_or_else(|| kind.usual());
            Choice {
                id: format!("{}-{}", self.id, kind.word()),
                group,
                title: format!("{}: {title}", self.name),
                note,
                patterns: self.files.get(&kind).cloned().unwrap_or_default(),
                program: self.name.clone(),
                processes: self.processes.clone(),
                folders: self.profiles.clone(),
                edits: self.edits.get(&kind).cloned().unwrap_or_default(),
                app: self.name.clone(),
                ..Choice::default()
            }
        };
        let link = self.linked.then(|| Choice {
            id: format!("{}-link", self.id),
            group: Group::Browsers,
            title: self.name.clone(),
            blocked: tr!("Its folder is a link, so it is left alone"),
            app: self.name.clone(),
            ..Choice::default()
        });
        kinds.into_iter().map(option).chain(link).collect()
    }
}

// ---------- where to look --------------------------------------------------------

/// Folders where programs keep their files: those of the user, or those of one Flatpak or Snap app. All as paths below the home folder.
#[derive(Default)]
struct Place {
    home: PathBuf,
    config: Vec<PathBuf>,
    data: Vec<PathBuf>,
    cache: Vec<PathBuf>,
}

/// The path below the home folder.
fn below(pc: &Pc, path: &Path) -> PathBuf {
    path.strip_prefix(&pc.home).unwrap_or(path).into()
}

fn places(pc: &Pc) -> Vec<Place> {
    let also = |name: &str, usual: &str| {
        let own = pc.env(name).and_then(|p| below_home(pc, Path::new(&p))).filter(|p| p != Path::new("") && p != Path::new(usual));
        [Some(usual.into()), own].into_iter().flatten().collect()
    };
    let user = Place {
        home: PathBuf::new(),
        config: also("XDG_CONFIG_HOME", ".config"),
        data: also("XDG_DATA_HOME", ".local/share"),
        cache: also("XDG_CACHE_HOME", ".cache"),
    };
    let flatpak = |app: PathBuf| {
        let app = below(pc, &app);
        Place { config: vec![app.join("config")], data: vec![app.join("data")], cache: vec![app.join("cache")], home: app }
    };
    let snap = |part: PathBuf| {
        let part = below(pc, &part); // one folder for each version, and "common"
        let common = part.with_file_name("common");
        Place {
            config: vec![part.join(".config"), part.clone()],
            data: vec![part.join(".local/share")],
            cache: vec![part.join(".cache"), common.join(".cache")],
            home: part,
        }
    };
    let apps = find(pc, ".var/app/*").into_iter().map(flatpak);
    [user].into_iter().chain(apps).chain(find(pc, "snap/*/*").into_iter().map(snap)).collect()
}

/// "pale-moon" as "Pale moon"
pub fn nice(name: &str) -> String {
    let words: Vec<&str> = name.trim_start_matches('.').split(['-', '_']).filter(|w| !w.is_empty()).collect();
    let text = words.join(" ");
    let mut letters = text.trim().chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

fn short(name: &str) -> String {
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit())).filter(|w| !w.is_empty()).collect();
    if words.is_empty() { "browser".into() } else { words.join("-") }
}

/// Where a browser keeps its files, in small letters, and its id and name here.
type Known = [(&'static str, &'static str, &'static str)];

// ---------- Chrome and its relatives ---------------------------------------------

/// Only those whose folder doesn't already say it well.
const CHROMIUMS: &Known = &[
    ("google-chrome", "chrome", "Google Chrome"),
    ("google-chrome-beta", "chrome-beta", "Google Chrome Beta"),
    ("google-chrome-unstable", "chrome-dev", "Google Chrome Dev"),
    ("google-chrome-canary", "chrome-canary", "Google Chrome Canary"),
    ("google-chrome-for-testing", "chrome-testing", "Chrome for Testing"),
    ("bravesoftware/brave-browser", "brave", "Brave"),
    ("bravesoftware/brave-browser-beta", "brave-beta", "Brave Beta"),
    ("bravesoftware/brave-browser-dev", "brave-dev", "Brave Dev"),
    ("bravesoftware/brave-browser-nightly", "brave-nightly", "Brave Nightly"),
    ("microsoft-edge", "edge", "Microsoft Edge"),
    ("microsoft-edge-beta", "edge-beta", "Microsoft Edge Beta"),
    ("microsoft-edge-dev", "edge-dev", "Microsoft Edge Dev"),
    ("microsoft-edge-canary", "edge-canary", "Microsoft Edge Canary"),
    ("opera-gx", "opera-gx", "Opera GX"),
    ("yandex-browser", "yandex", "Yandex Browser"),
    ("yandex-browser-beta", "yandex-beta", "Yandex Browser Beta"),
    ("net.imput.helium", "helium", "Helium"),
    ("naver-whale", "whale", "Naver Whale"),
];

/// Their folder is a hidden one in the home folder.
const MOZILLAS: &Known = &[
    ("mozilla/firefox", "firefox", "Firefox"),
    ("mozilla/firefox-trunk", "firefox-nightly", "Firefox Nightly"),
    ("mozilla/seamonkey", "seamonkey", "SeaMonkey"),
    ("mozilla/icecat", "icecat", "IceCat"),
    ("librewolf", "librewolf", "LibreWolf"),
    ("librewolf/librewolf", "librewolf", "LibreWolf"),
    ("tor project/firefox", "tor", "Tor Browser"),
    ("mullvad/mullvadbrowser", "mullvad", "Mullvad Browser"),
    ("moonchild productions/pale moon", "palemoon", "Pale Moon"),
    ("moonchild productions/basilisk", "basilisk", "Basilisk"),
    ("waterfox", "waterfox", "Waterfox"),
    ("zen", "zen", "Zen"),
    ("floorp", "floorp", "Floorp"),
    ("firedragon", "firedragon", "FireDragon"),
];

/// These keep their profiles in Firefox's folder.
const FIREFOXES: [&str; 7] = [
    "firefox-esr",
    "firefox-beta",
    "firefox-aurora",
    "firefox-nightly",
    "firefox-devedition",
    "firefox-developer-edition",
    "firefoxdeveloperedition",
];
const LAUNCHERS: [&str; 3] = ["torbrowser-launcher", "org.torproject.torbrowser-launcher", "start-tor-browser"];

fn called(id: &str, processes: &[String]) -> HashSet<String> {
    let mut found: HashSet<String> = processes.iter().map(|p| p.to_lowercase()).chain([id.to_lowercase()]).collect();
    for (folder, owner, _) in CHROMIUMS.iter().chain(MOZILLAS) {
        let last = folder.rsplit('/').next().unwrap_or_default();
        // Tor Browser has a folder with that name too
        if *owner == id && (last != "firefox" || id == "firefox") {
            found.insert(last.into());
        }
    }
    found = found.iter().flat_map(|n| ["", "-stable", "-browser", "browser"].map(|end| format!("{n}{end}"))).collect();
    let more: &[&str] = match id {
        "firefox" => &FIREFOXES,
        "tor" => &LAUNCHERS,
        _ => &[],
    };
    found.extend(more.iter().map(|n| n.to_string()));
    found
}

/// What its programs, packages and entries in the menu can be called, in small letters.
pub fn names(browser: &Browser) -> HashSet<String> {
    called(&browser.id, &browser.processes)
}

/// Where the browsers with one of these names keep their profiles, also before their first start. Asks nothing of the disk.
pub fn own_places(pc: &Pc, words: &HashSet<String>) -> Vec<PathBuf> {
    let theirs = |known: &'static Known| known.iter().filter(|(_, id, _)| !words.is_disjoint(&called(id, &[]))).map(|(folder, ..)| *folder);
    let written = |folder: &str| match folder.strip_prefix("bravesoftware/") {
        Some(own) => format!("BraveSoftware/{}", own.split('-').map(crate::words::capital).collect::<Vec<_>>().join("-")),
        None => folder.into(),
    };
    let config = pc.home.join(".config");
    let chromiums = theirs(CHROMIUMS).map(|folder| config.join(written(folder)));
    // new versions of Firefox have moved to .config
    chromiums.chain(theirs(MOZILLAS).flat_map(|folder| [pc.home.join(format!(".{folder}")), config.join(folder)])).collect()
}

fn texts(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// These are in the profile itself in older versions, and in a folder of their own in newer ones.
fn in_network(names: &[String]) -> impl Iterator<Item = String> {
    names.iter().flat_map(|n| [n.clone(), format!("Network/{n}")])
}

/// Chrome's engine names its files the same in every program, also in the browsers made with Qt.
static ENGINE: LazyLock<Names> = LazyLock::new(|| {
    let mut history = with_sqlite(&[
        "History",
        "Favicons",
        "Top Sites",
        "Shortcuts",
        "Network Action Predictor",
        "DIPS",
        "heavy_ad_intervention_opt_out.db",
        "load_statistics.db",
        "annotated_page_contents_db",
    ]);
    history.extend(texts(&[
        "Visited Links",
        "History Provider Cache",
        "Site Characteristics Database",
        "optimization_guide_hint_cache_store",
        "BrowsingTopicsState",
        "BrowsingTopicsSiteData*",
        "chrome_cart_db",
        "discounts_db",
        "discount_infos_db",
        "VideoDecodeStats",
        "Preferences.bak",
        ".org.chromium.Chromium.*",
    ]));
    let reports = [with_sqlite(&["Reporting and NEL"]), texts(&["Network Persistent State", "TransportSecurity"])].concat();
    history.extend(in_network(&reports));
    let mut cookies: Vec<String> = in_network(&with_sqlite(&["Cookies", "Trust Tokens", "Device Bound Sessions"])).collect();
    cookies.extend(with_sqlite(&["Safe Browsing Cookies"]));
    cookies.push("Safe Browsing Network/*".into());
    // extensions keep their own data in "IndexedDB/chrome-extension*" and "Local Extension Settings", which stay
    let mut sites = with_sqlite(&["LocalStorage", "SharedStorage", "QuotaManager", "BudgetDatabase", "declarative_performance_observer.db"]);
    sites.extend(texts(&[
        "Local Storage",
        "IndexedDB/http*",
        "IndexedDB/file*",
        "Service Worker",
        "WebStorage",
        "File System",
        "databases",
        "Application Cache",
        "Platform Notifications",
        "PersistentOriginTrials",
    ]));
    vec![
        (Kind::Cache, texts(ENGINE_CACHE)),
        (Kind::History, history),
        (Kind::Cookies, cookies),
        (Kind::Tabs, [with_sqlite(&["SessionStorage"]), texts(&["Session Storage"])].concat()),
        (Kind::Sites, sites),
    ]
});
const ENGINE_CACHE: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "GPUPersistentCache",
    "Shared Dictionary",
    "Media Cache",
    "blob_storage",
];

static IN_PROFILE: LazyLock<Names> = LazyLock::new(|| {
    vec![
        (
            Kind::Tabs,
            texts(&[
                // only the browser's own files: Vivaldi keeps the sessions that you saved yourself in the same folder
                "Sessions/Session_*",
                "Sessions/Tabs_*",
                "Sessions/Apps_*",
                "Sessions_Encrypted/Session_*",
                "Sessions_Encrypted/Tabs_*",
                "Sessions_Encrypted/Apps_*",
                "Current Session",
                "Current Tabs",
                "Last Session",
                "Last Tabs",
            ]),
        ),
        (Kind::Passwords, with_sqlite(&["Login Data", "Login Data For Account", "Affiliation Database"])),
        (Kind::Autofill, [with_sqlite(&["Web Data", "Account Web Data"]), texts(&["AutofillStrikeDatabase", "AutofillAiModelCache"])].concat()),
        (
            Kind::Bookmarks,
            texts(&["Bookmarks", "Bookmarks.bak", "Bookmarks.msbak", "AccountBookmarks", "AccountBookmarks.bak", "BookmarkMergedSurfaceOrdering"]),
        ),
    ]
});

static IN_ROOT: LazyLock<Names> = LazyLock::new(|| {
    vec![
        (
            Kind::Cache,
            texts(&["ShaderCache", "GrShaderCache", "GraphiteDawnCache", "GPUPersistentCache", "component_crx_cache", "extensions_crx_cache"]),
        ),
        (Kind::History, texts(&["segmentation_platform/ukm_db*"])),
        (Kind::Cookies, with_sqlite(&["Safe Browsing Cookies"])),
        (Kind::Crashes, texts(&["Crash Reports/*/*", "Crashpad/*/*", "BrowserMetrics/*", "BrowserMetrics-spare.pma"])),
    ]
});

/// Apps made with the same engine have none of these.
const A_BROWSER: [&str; 5] = ["History", "Login Data", "Web Data", "Bookmarks", "Top Sites"];

/// Lists that the browser writes for itself while you visit sites. The other lists in the same place are what you allowed or refused.
const VISITED: [&str; 30] = [
    "site_engagement",
    "media_engagement",
    "app_banner",
    "formfill_metadata",
    "cookie_controls_metadata",
    "client_hints",
    "important_site_info",
    "intent_picker_auto_display",
    "permission_autoblocking_data",
    "permission_autorevocation_data",
    "permission_actions_history",
    "notification_interactions",
    "notification_permission_review",
    "unused_site_permissions",
    "abusive_notification_permissions",
    "disruptive_notification_permissions",
    "suspicious_notification_ids",
    "suspicious_site_warning_data",
    "file_system_last_picked_directory",
    "initialized_translations",
    "password_protection",
    "safe_browsing_url_check_data",
    "subresource_filter_data",
    "ssl_cert_decisions",
    "http_allowed",
    "https_enforced",
    "fedcm_idp_signin",
    "fedcm_share",
    "webauthn_ambient_signin_data",
    "braveShieldsMetadata",
];

fn keys(names: &[&str]) -> Keys {
    texts(names)
}

/// The lists about websites in the settings of Chrome: those that the browser writes, or the others.
fn lists(data: &Value, written_by_browser: bool) -> Vec<Keys> {
    let place = ["profile", "content_settings", "exceptions"];
    let Some(all) = dig(data, &place) else { return vec![] };
    let wanted = |(name, list): &(&String, &Value)| list.is_object() && VISITED.contains(&name.as_str()) == written_by_browser;
    all.iter().filter(wanted).map(|(name, _)| keys(&[&place[..], &[name]].concat())).collect()
}

fn visited(data: &Value) -> Vec<Keys> {
    lists(data, true)
}

fn chosen(data: &Value) -> Vec<Keys> {
    let zoom = ["partition", "profile"].map(|part| keys(&[part, "per_host_zoom_levels"]));
    lists(data, false).into_iter().chain(zoom.into_iter().filter(|z| dig(data, z).is_some())).collect()
}

fn chromiums(pc: &Pc, found: &mut Vec<Browser>, place: &Place) {
    let mut done = HashSet::new();
    for base in &place.config {
        let config = Pattern::exact(base);
        for state in ["*/Local State", "*/*/Local State"].into_iter().flat_map(|p| find(pc, config.join(p))) {
            let Some(root) = state.parent() else { continue };
            let folder = Pattern::inside(pc, root);
            let settings = ["Preferences", "*/Preferences"].into_iter().flat_map(|p| find(pc, folder.join(p)));
            let profiles: Vec<PathBuf> = settings.filter_map(|p| p.parent().map(PathBuf::from)).collect();
            if done.contains(root) || !a_chrome_browser(root, &profiles) {
                continue;
            }
            done.insert(root.to_path_buf());
            let name = root.strip_prefix(pc.home.join(base)).unwrap_or(root);
            let browser = add(found, &name.to_string_lossy(), CHROMIUMS);
            browser.profiles.push(root.into());
            browser.profiles.extend(profiles.iter().cloned());
            let note =
                tr!("Saved addresses, payment cards, form entries and custom search engines. It can also sign you out of the browser's own account");
            browser.words.insert(Kind::Autofill, Words { note, ..Kind::Autofill.usual() });
            browser.add_all(&folder, &IN_ROOT);
            for cache in &place.cache {
                browser.add(&Pattern::exact(&cache.join(name)), Kind::Cache, &["*"]);
            }
            for profile in profiles.iter().map(|p| Pattern::inside(pc, p)) {
                browser.add_all(&profile, &ENGINE);
                browser.add_all(&profile, &IN_PROFILE);
                let settings = profile.join("Preferences");
                browser.edits.entry(Kind::History).or_default().push(json_edit(settings.clone(), visited_sites, visited));
                browser.edits.entry(Kind::Permissions).or_default().push(json_edit(settings, site_settings, chosen));
            }
        }
    }
}

/// And not one of the many apps that are built on Chrome. Only a browser has a list of profiles, or files for browsing.
fn a_chrome_browser(root: &Path, profiles: &[PathBuf]) -> bool {
    let state: Option<Value> = fs::read(root.join("Local State")).ok().and_then(|text| serde_json::from_slice(&text).ok());
    let has_list = state.is_some_and(|s| dig(&s, &["profile"]).is_some_and(|p| p.contains_key("info_cache")));
    has_list || profiles.iter().any(|p| A_BROWSER.iter().any(|name| p.join(name).exists()))
}

// How many of them are in a file, for the preview

fn visited_sites(n: usize) -> String {
    trn!("{n:,} visited site", "{n:,} visited sites", n)
}

fn site_settings(n: usize) -> String {
    trn!("{n:,} site setting", "{n:,} site settings", n)
}

fn visited_pages(n: usize) -> String {
    trn!("{n:,} visited page", "{n:,} visited pages", n)
}

fn last_pages(n: usize) -> String {
    trn!("{n:,} last visited page", "{n:,} last visited pages", n)
}

fn websites(n: usize) -> String {
    trn!("{n:,} website record", "{n:,} website records", n)
}

fn saved_passwords(n: usize) -> String {
    trn!("{n:,} saved password", "{n:,} saved passwords", n)
}

fn saved_pages(n: usize) -> String {
    trn!("{n:,} bookmark", "{n:,} bookmarks", n)
}

/// The browser with this id, which can be new.
fn entry<'a>(found: &'a mut Vec<Browser>, id: &str, name: &str, folder: &str) -> &'a mut Browser {
    let at = found.iter().position(|b| b.id == id).unwrap_or_else(|| {
        found.push(Browser { id: id.into(), name: name.into(), folder: folder.into(), ..Browser::default() });
        found.len() - 1
    });
    &mut found[at]
}

/// The browser with this folder, which can have more than one: as a package, a Flatpak and a Snap.
fn add<'a>(found: &'a mut Vec<Browser>, folder: &str, known: &Known) -> &'a mut Browser {
    let key = folder.to_lowercase().trim_start_matches('.').to_string();
    if let Some((_, id, name)) = known.iter().find(|(place, ..)| *place == key) {
        return entry(found, id, name, "");
    }
    let last = folder.rsplit('/').next().unwrap_or_default();
    let id = short(last);
    // two that have nothing to do with each other can have a folder with the same name, below those of their makers
    let taken = CHROMIUMS.iter().chain(MOZILLAS).any(|(_, own, _)| *own == id) || found.iter().any(|b| b.id == id && b.folder != key);
    if taken { entry(found, &format!("in-{}", short(folder)), &nice(&folder.replace('/', " ")), &key) } else { entry(found, &id, &nice(last), &key) }
}

// ---------- Firefox and its relatives --------------------------------------------

static MOZILLA: LazyLock<Names> = LazyLock::new(|| {
    // the icons of bookmarks are in the same file as all others. They come back
    let mut history =
        with_sqlite(&["favicons.sqlite", "places_semantic.sqlite", "downloads.sqlite", "bounce-tracking-protection.sqlite", "protections.sqlite"]);
    history.extend(texts(&["downloads.rdf", "downloads.json", "favicons.sqlite.corrupt*", "SiteSecurityServiceState.*", "AlternateServices.*"]));
    // extensions keep their own data in "storage/default/moz-extension*", which stays
    let mut sites = with_sqlite(&["webappsstore.sqlite"]);
    sites.extend(texts(&[
        "storage/default/http*",
        "storage/default/file*",
        "storage/temporary/*",
        "storage/private/*",
        "storage/to-be-removed/*",
        "storage/ls-archive.sqlite*",
        "serviceworker.txt",
        "notificationstore.json",
    ]));
    let tabs = [
        "sessionstore.js*",
        "sessionstore.bak",
        "sessionstore-backups/*",
        "workspaces/backup/*",
        "zen-sessions.jsonlz4",
        "zen-live-folders.jsonlz4",
        "zen-sessions-backup/*",
    ];
    let bookmarks = texts(&["places.sqlite.corrupt*", "bookmarkbackups/*", "bookmarks.html"]);
    vec![
        (Kind::Cache, texts(&["cache2", "startupCache", "OfflineCache", "thumbnails", "shader-cache", "safebrowsing"])),
        (Kind::History, history),
        (Kind::Cookies, with_sqlite(&["cookies.sqlite"])),
        (Kind::Forms, with_sqlite(&["formhistory.sqlite"])),
        (Kind::Tabs, texts(&tabs)),
        (Kind::Crashes, texts(&["crashes/*", "minidumps/*"])),
        (Kind::Passwords, [texts(&["logins.json", "logins-backup.json", "signons.sqlite"]), with_sqlite(&["logins.db"])].concat()),
        (Kind::Autofill, texts(&["autofill-profiles.json"])),
        (Kind::Bookmarks, [with_sqlite(&["places.sqlite", "favicons.sqlite"]), bookmarks].concat()),
        (Kind::Containers, texts(&["containers.json"])),
        (Kind::Sites, sites),
        (Kind::Permissions, with_sqlite(&["permissions.sqlite", "content-prefs.sqlite"])),
    ]
});
const MAIL: [&str; 5] = ["global-messages-db.sqlite", "abook.sqlite", "abook.mab", "ImapMail", "Mail"];

/// The same as when Firefox clears its own history.
const PLACES: &[(&str, &str)] = &[
    ("moz_places_metadata", "DELETE FROM moz_places_metadata"),
    ("moz_places_metadata_search_queries", "DELETE FROM moz_places_metadata_search_queries"),
    ("moz_historyvisits", "DELETE FROM moz_historyvisits"),
    ("moz_inputhistory", "DELETE FROM moz_inputhistory"),
    // what is left are the bookmarks. Looked up as well, because the count can be wrong after a crash
    ("moz_bookmarks.fk", "DELETE FROM moz_places WHERE foreign_count = 0 AND id NOT IN (SELECT fk FROM moz_bookmarks WHERE fk IS NOT NULL)"),
    ("moz_places", "UPDATE moz_places SET visit_count = 0, typed = 0, last_visit_date = NULL"),
    ("moz_places.recalc_frecency", "UPDATE moz_places SET recalc_frecency = 1"),
    ("moz_annos", "DELETE FROM moz_annos WHERE place_id NOT IN (SELECT id FROM moz_places)"),
    ("moz_places.origin_id", "DELETE FROM moz_origins WHERE id NOT IN (SELECT origin_id FROM moz_places WHERE origin_id IS NOT NULL)"),
    ("moz_hosts", "DELETE FROM moz_hosts"),
];

/// A group of an .ini file: its name, and its lines with small letters in front of the "=". A line without one has no value.
pub type Section = (String, Vec<(String, Option<OsString>)>);

/// The groups of an .ini file. None: it is something else.
pub fn ini(text: &[u8]) -> Option<Vec<Section>> {
    let mut found: Vec<Section> = vec![];
    for line in text.split(|b| *b == b'\n').map(<[u8]>::trim_ascii).filter(|l| !matches!(l.first(), None | Some(b'#' | b';'))) {
        if let Some(name) = line.strip_prefix(b"[") {
            let end = name.iter().rposition(|b| *b == b']').filter(|end| *end > 0)?;
            found.push((String::from_utf8_lossy(&name[..end]).into_owned(), vec![]));
            continue;
        }
        let at = line.iter().position(|b| matches!(b, b'=' | b':'));
        let key = String::from_utf8_lossy(line[..at.unwrap_or(line.len())].trim_ascii_end()).to_lowercase();
        found.last_mut()?.1.push((key, at.map(|at| OsString::from_vec(line[at + 1..].trim_ascii().to_vec()))));
    }
    Some(found)
}

/// The profiles in a profiles.ini that are below the home folder.
pub fn listed_profiles(pc: &Pc, file: &Path) -> Vec<PathBuf> {
    let sections = fs::read(file).ok().and_then(|text| ini(&text)).unwrap_or_default();
    let path = |(name, lines): Section| {
        let mut path = lines.into_iter().filter(|(key, _)| key == "path").filter_map(|(_, value)| value).filter(|v| !v.is_empty());
        name.to_lowercase().starts_with("profile").then(|| path.next_back()).flatten()
    };
    let whole = |path: OsString| below_home(pc, &file.parent()?.join(path)).filter(|p| p != Path::new("")).map(|rest| pc.home.join(rest));
    sections.into_iter().filter_map(path).filter_map(whole).collect()
}

fn mozillas(pc: &Pc, found: &mut Vec<Browser>, place: &Place) {
    let mut lists: Vec<(PathBuf, PathBuf)> = vec![];
    let mut look = |base: &Path, patterns: [&str; 2]| {
        for ini in patterns.into_iter().flat_map(|p| find(pc, Pattern::exact(base).join(p))) {
            let name = ini.parent().and_then(|root| root.strip_prefix(pc.home.join(base)).ok()).map(PathBuf::from);
            lists.extend(name.filter(|_| !lists.iter().any(|(known, _)| *known == ini)).map(|name| (ini, name)));
        }
    };
    place.config.iter().for_each(|base| look(base, ["*/profiles.ini", "*/*/profiles.ini"]));
    look(&place.home, [".*/profiles.ini", ".*/*/profiles.ini"]);
    for (ini, name) in lists {
        if ![".config", ".local", ".cache", ".var"].iter().any(|shared| name.starts_with(shared)) {
            mozilla(pc, found, place, &ini, &name.to_string_lossy());
        }
    }
}

/// Tor Browser and Mullvad Browser are usually only unpacked somewhere and keep everything in that folder.
fn tor_bundles(pc: &Pc) -> Vec<PathBuf> {
    let usual = ["", ".local/share", ".local/opt", "opt", "Applications", "Apps"].map(PathBuf::from);
    let own = [("DOWNLOAD", "Downloads"), ("DESKTOP", "Desktop")].map(|(kind, usual)| user_folder(pc, kind, usual));
    let unpacked = usual.iter().chain(&own).map(|folder| Pattern::exact(folder).join("*[Bb]rowser*/Browser"));
    let data: Vec<PathBuf> = places(pc).into_iter().flat_map(|p| p.data).collect();
    let launched = data.iter().map(|folder| Pattern::exact(folder).join("torbrowser/tbb/*/*/Browser"));
    let mut seen = HashSet::new();
    let lists =
        unpacked.chain(launched).flat_map(|p| [p.join("*/Data/Browser/profiles.ini"), p.join("Data/Browser/profiles.ini")]).flat_map(|p| find(pc, p));
    lists.filter(|ini| seen.insert(ini.clone())).collect()
}

/// The profiles of a profiles.ini, also folders that are not listed any more: their data is still there.
fn profiles_of(pc: &Pc, ini: &Path, root: &Path) -> Vec<PathBuf> {
    let inside = Pattern::inside(pc, root);
    let mut all = listed_profiles(pc, ini);
    all.extend(find(pc, inside.join("*/prefs.js")).iter().filter_map(|p| p.parent()).map(PathBuf::from));
    all.extend(find(pc, inside.join("*")).into_iter().filter(|p| p.is_symlink()));
    let mut seen = HashSet::new();
    all.into_iter().filter(|p| seen.insert(p.clone()) && p.join("prefs.js").exists()).collect()
}

fn mozilla(pc: &Pc, found: &mut Vec<Browser>, place: &Place, ini: &Path, name: &str) {
    let Some(root) = ini.parent() else { return };
    let folder_name = root.file_name().unwrap_or_default().to_string_lossy().trim_start_matches('.').to_lowercase();
    let is_known = MOZILLAS.iter().any(|(folder, ..)| *folder == name.to_lowercase().trim_start_matches('.'));
    for profile in profiles_of(pc, ini, root) {
        if !(is_known || a_mozilla_browser(&profile)) {
            continue;
        }
        let browser = add(found, name, MOZILLAS);
        let folder = Pattern::inside(pc, &profile);
        if find(pc, folder.join("prefs.js")).is_empty() {
            browser.linked = true;
            continue;
        }
        browser.profiles.push(profile.clone());
        browser.add_all(&folder, &MOZILLA);
        let mut tabs =
            (tr!("open tabs and tab groups"), tr!("Also your pinned tabs and the tab groups that you saved: they are kept in the same file"));
        if browser.id == "zen" {
            tabs = (tr!("open tabs and workspaces"), tr!("Also your pinned tabs, essentials and workspaces: Zen keeps them in one place"));
        }
        browser.words.insert(Kind::Tabs, words(tabs.0, Group::Permanent, tabs.1));
        browser.words.insert(Kind::Bookmarks, both());
        browser.words.insert(Kind::Autofill, Words { note: tr!("Saved addresses and payment cards"), ..Kind::Autofill.usual() });
        let (inside, own) = (Pattern::inside(pc, root), profile.file_name().unwrap_or_default());
        browser.add(&inside.join("Caches").with(own), Kind::Cache, &["*"]);
        browser.add(&inside, Kind::Crashes, &["Crash Reports/*"]);
        for cache in &place.cache {
            let cache = Pattern::exact(cache);
            for p in ["*", "*/*"].into_iter().flat_map(|between| find(pc, cache.join(between).with(own))) {
                // not that of another browser whose profile has the same name
                if below(pc, &p).parent().is_some_and(|up| up.iter().any(|part| part.to_string_lossy().to_lowercase() == folder_name)) {
                    browser.add(&Pattern::inside(pc, &p), Kind::Cache, &["*"]);
                }
            }
        }
        let pages = table_edit(folder.join("places.sqlite"), visited_pages, &[("moz_places", "foreign_count = 0 OR visit_count > 0")], PLACES);
        let last = line_edit(folder.join("prefs.js"), last_pages, r#"user_pref\("browser\.history\.last_page_visited""#);
        browser.edits.entry(Kind::History).or_default().extend([pages, last]);
        // the list of the folders in "storage". Firefox makes it again when it is empty
        let sites = table_edit(
            folder.join("storage.sqlite"),
            websites,
            &[("origin", "origin LIKE 'http%'")],
            &[("origin", "DELETE FROM origin"), ("cache", "UPDATE cache SET valid = 0")],
        );
        browser.edits.entry(Kind::Sites).or_default().push(sites);
    }
}

/// And not a mail program or another app that is built on Firefox.
fn a_mozilla_browser(profile: &Path) -> bool {
    let has = |names: &[&str]| names.iter().any(|name| profile.join(name).exists());
    let about = fs::read(profile.join("compatibility.ini")).unwrap_or_default();
    let is_browser = |line: &str| line.strip_prefix("LastAppDir=").is_some_and(|p| p.strip_suffix('/').unwrap_or(p).ends_with("/browser"));
    String::from_utf8_lossy(&about).lines().any(is_browser)
        || has(&["places.sqlite"]) && !has(&MAIL) && has(&["sessionstore-backups", "sessionstore.jsonlz4", "sessionstore.js", "bookmarkbackups"])
}

// ---------- the smaller ones -----------------------------------------------------

/// Something in a database of a smaller browser: where, words for it, which tables are counted, and what is done.
type Table = (Kind, &'static str, fn(usize) -> String, &'static [(&'static str, &'static str)], &'static [(&'static str, &'static str)]);

/// All paths begin with {home}, {config}, {data} or {cache}.
#[derive(Default)]
struct Small {
    id: &'static str,
    name: &'static str,
    processes: &'static [&'static str],
    /// Its own, as patterns.
    folders: &'static [&'static str],
    files: Names,
    /// Where a browser made with Qt has the folder of Chrome's engine.
    engine: &'static str,
    tables: &'static [Table],
    words: BTreeMap<Kind, Words>,
}

/// What websites store in browsers made with WebKitGTK.
const WEBKIT: [&str; 5] = ["storage", "serviceworkers", "localstorage", "databases", "mediakeys"];

/// These names in each of these folders.
fn each<S: AsRef<str>>(folders: &[&str], names: &[S]) -> Vec<String> {
    folders.iter().flat_map(|folder| names.iter().map(move |name| format!("{folder}/{}", name.as_ref()))).collect()
}

fn small() -> Vec<Small> {
    use Kind::{Bookmarks, Cache, Cookies, History, Passwords, Permissions, Sites, Tabs};
    vec![
        epiphany(),
        Small {
            id: "falkon",
            name: "Falkon",
            processes: &["falkon"],
            folders: &["{config}/falkon/profiles/*"],
            files: vec![
                (Cache, texts(&["{cache}/falkon/*"])),
                (Tabs, each(&["{config}/falkon/profiles/*"], &["session.dat", "session.dat.old"])),
                (Bookmarks, each(&["{config}/falkon/profiles/*"], &["bookmarks.json", "bookmarks.json.old"])),
            ],
            engine: "{config}/falkon/profiles/*",
            tables: &[
                (
                    History,
                    "{config}/falkon/profiles/*/browsedata.db",
                    visited_pages,
                    &[("history", "")],
                    &[("history", "DELETE FROM history"), ("icons", "DELETE FROM icons")],
                ),
                (
                    Passwords,
                    "{config}/falkon/profiles/*/browsedata.db",
                    saved_passwords,
                    &[("autofill", ""), ("autofill_encrypted", "")],
                    &[
                        ("autofill", "DELETE FROM autofill"),
                        ("autofill_encrypted", "DELETE FROM autofill_encrypted"),
                        ("autofill_exceptions", "DELETE FROM autofill_exceptions"),
                    ],
                ),
            ],
            ..Small::default()
        },
        Small {
            id: "konqueror",
            name: "Konqueror",
            processes: &["konqueror"],
            folders: &["{data}/konqueror"],
            files: vec![
                (Cache, texts(&["{cache}/konqueror/*", "{cache}/favicons/*"])),
                (History, each(&["{data}/konqueror"], &["konq_history", "closeditems_saved"])),
                (Tabs, texts(&["{data}/konqueror/autosave/*"])),
                (Bookmarks, each(&["{data}/konqueror"], &["bookmarks.xml", "bookmarks.xml.bak"])),
                (Cookies, texts(&["{data}/kcookiejar/cookies"])),
            ],
            engine: "{data}/konqueror/QtWebEngine/*",
            ..Small::default()
        },
        Small {
            id: "qutebrowser",
            name: "qutebrowser",
            processes: &["qutebrowser"],
            folders: &["{data}/qutebrowser"],
            files: vec![
                (Cache, texts(&["{cache}/qutebrowser/*"])),
                (History, each(&["{data}/qutebrowser"], &[with_sqlite(&["history.sqlite"]), texts(&["cmd-history"])].concat())),
                (Tabs, texts(&["{data}/qutebrowser/sessions/_*.yml"])), // the others are sessions that you saved yourself
                (Bookmarks, texts(&["{config}/qutebrowser/bookmarks/urls", "{config}/qutebrowser/quickmarks"])),
            ],
            engine: "{data}/qutebrowser/webengine",
            ..Small::default()
        },
        angelfish(),
        Small {
            id: "midori",
            name: "Midori",
            processes: &["midori"],
            folders: &["{config}/midori"],
            files: vec![
                (Cache, texts(&["{cache}/midori/*"])),
                (History, each(&["{config}/midori"], &with_sqlite(&["history.db"]))),
                (Cookies, each(&["{config}/midori"], &[texts(&["cookies"]), with_sqlite(&["cookies.db"])].concat())),
                (Tabs, each(&["{config}/midori"], &with_sqlite(&["tabby.db"]))),
                (Bookmarks, each(&["{config}/midori"], &with_sqlite(&["bookmarks.db"]))),
                (Sites, each(&["{data}/midori"], &WEBKIT)),
            ],
            ..Small::default()
        },
        Small {
            id: "min",
            name: "Min",
            processes: &["min"],
            folders: &["{config}/Min", "{config}/Min/Partitions/webcontent"],
            files: vec![
                (Cache, each(&["{config}/Min"], ENGINE_CACHE)),
                (Tabs, texts(&["{config}/Min/sessionRestore.json"])),
                (Bookmarks, texts(&["{config}/Min/IndexedDB/file__0.*"])),
                (Passwords, texts(&["{config}/Min/passwordStore"])),
            ],
            engine: "{config}/Min/Partitions/webcontent",
            words: BTreeMap::from([
                (Bookmarks, both()),
                (
                    History,
                    words(
                        tr!("lists of visited sites"),
                        Group::Browsers,
                        tr!("The history itself is under Permanent loss: Min keeps it together with the bookmarks"),
                    ),
                ),
            ]),
            ..Small::default()
        },
        Small {
            id: "luakit",
            name: "luakit",
            processes: &["luakit"],
            folders: &["{data}/luakit"],
            files: vec![
                (Cache, texts(&["{cache}/luakit/*", "{cache}/webkitgtk/icondatabase/*"])),
                (Cookies, each(&["{data}/luakit"], &with_sqlite(&["cookies.db"]))),
                (History, each(&["{data}/luakit"], &[with_sqlite(&["history.db", "downloads.db"]), texts(&["command-history"])].concat())),
                (Tabs, each(&["{data}/luakit"], &["session", "recovery_session"])),
                (Bookmarks, each(&["{data}/luakit"], &with_sqlite(&["bookmarks.db"]))),
                (Sites, each(&["{data}/luakit"], &WEBKIT)),
            ],
            ..Small::default()
        },
        Small {
            id: "nyxt",
            name: "Nyxt",
            processes: &["nyxt"],
            folders: &["{data}/nyxt"],
            files: vec![
                (Cache, texts(&["{cache}/nyxt/*"])),
                (History, each(&["{data}/nyxt"], &["history/*", "nyxt.log"])),
                (Cookies, texts(&["{data}/nyxt/*-cookies"])),
                (Bookmarks, texts(&["{data}/nyxt/bookmarks.lisp"])),
                (Sites, each(&["{data}/nyxt/*-web-context"], &WEBKIT)),
            ],
            ..Small::default()
        },
        Small {
            id: "vimb",
            name: "Vimb",
            processes: &["vimb"],
            folders: &["{data}/vimb", "{config}/vimb"],
            files: vec![
                (Cache, texts(&["{cache}/vimb/*"])),
                (History, each(&["{data}/vimb", "{config}/vimb"], &["history", "closed", "command", "search", "queue"])),
                (Cookies, each(&["{data}/vimb", "{config}/vimb"], &with_sqlite(&["cookies.db"]))),
                (Bookmarks, each(&["{data}/vimb", "{config}/vimb"], &["bookmark"])),
                (Sites, each(&["{data}/vimb", "{config}/vimb"], &WEBKIT)),
            ],
            ..Small::default()
        },
        Small {
            id: "surf",
            name: "surf",
            processes: &["surf"],
            folders: &["{home}/.surf"],
            files: vec![
                (Cache, each(&["{home}/.surf/cache"], &["WebKitCache", "CacheStorage", "hsts-storage.sqlite"])),
                (Cookies, texts(&["{home}/.surf/cookies.txt"])),
                (Sites, each(&["{home}/.surf/cache"], &WEBKIT)),
            ],
            ..Small::default()
        },
        Small {
            id: "dillo",
            name: "Dillo",
            processes: &["dillo"],
            folders: &["{home}/.dillo"],
            files: vec![(Cookies, texts(&["{home}/.dillo/cookies.txt"])), (Bookmarks, texts(&["{home}/.dillo/bm.txt"]))],
            ..Small::default()
        },
        Small {
            id: "netsurf",
            name: "NetSurf",
            processes: &["netsurf", "netsurf-gtk", "netsurf-gtk3", "netsurf-gtk2"],
            folders: &["{config}/netsurf", "{cache}/netsurf"],
            files: vec![
                (Cache, texts(&["{cache}/netsurf/*"])),
                (Cookies, texts(&["{config}/netsurf/Cookies"])),
                (History, texts(&["{config}/netsurf/URLs"])),
                (Bookmarks, texts(&["{config}/netsurf/Hotlist"])),
            ],
            ..Small::default()
        },
        Small {
            id: "ladybird",
            name: "Ladybird",
            processes: &["Ladybird", "ladybird"],
            folders: LADYBIRD,
            files: vec![
                (Cache, texts(&["{cache}/Ladybird/*"])),
                (History, each(LADYBIRD, &with_sqlite(&["History.db"]))),
                (Tabs, each(LADYBIRD, &with_sqlite(&["Sessions.db"]))),
                (Cookies, each(LADYBIRD, &with_sqlite(&["Ladybird.db"]))),
                (Bookmarks, texts(&["{config}/Ladybird/Profiles/*/Bookmarks.json", "{config}/Ladybird/Bookmarks.json"])),
            ],
            words: BTreeMap::from([(
                Cookies,
                words(
                    tr!("cookies and data stored by websites"),
                    Group::Permanent,
                    tr!("SIGNS YOU OUT of every website, and deletes what websites keep on this PC"),
                ),
            )]),
            ..Small::default()
        },
    ]
    .into_iter()
    .inspect(|s| debug_assert!(s.files.iter().all(|(kind, _)| *kind != Permissions || s.id == "epiphany")))
    .collect()
}

const LADYBIRD: &[&str] = &["{data}/Ladybird/Profiles/*", "{data}/Ladybird"];

fn epiphany() -> Small {
    const FOLDERS: &[&str] = &["{data}/epiphany", "{data}/org.gnome.Epiphany.WebApp*"]; // its web apps have the same files
    Small {
        id: "epiphany",
        name: "GNOME Web",
        processes: &["epiphany", "epiphany-browser"],
        folders: FOLDERS,
        files: vec![
            (Kind::Cache, texts(&["{cache}/epiphany/*", "{cache}/org.gnome.Epiphany.WebApp*/*"])),
            (Kind::History, each(FOLDERS, &[with_sqlite(&["ephy-history.db"]), texts(&["itp/*"])].concat())),
            (Kind::Cookies, each(FOLDERS, &with_sqlite(&["cookies.sqlite"]))),
            (Kind::Tabs, each(FOLDERS, &["session_state.xml", "session_state.xml~"])),
            (Kind::Bookmarks, each(FOLDERS, &["bookmarks.gvdb"])),
            (Kind::Sites, each(FOLDERS, &WEBKIT)),
            (Kind::Permissions, each(FOLDERS, &["permissions.ini"])),
        ],
        ..Small::default()
    }
}

fn angelfish() -> Small {
    const PAGES: &[(&str, &str)] =
        &[("history", "DELETE FROM history"), ("icons", "DELETE FROM icons WHERE url NOT IN (SELECT icon FROM bookmarks WHERE icon IS NOT NULL)")];
    const SAVED: &[(&str, &str)] = &[("bookmarks", "DELETE FROM bookmarks")];
    Small {
        id: "angelfish",
        name: "Angelfish",
        processes: &["angelfish"],
        folders: &["{data}/KDE/angelfish", "{data}/angelfish"],
        files: vec![
            (Kind::Cache, texts(&["{cache}/KDE/angelfish/*", "{cache}/angelfish/*"])),
            (Kind::Tabs, texts(&["{config}/angelfish/tabs.json"])),
        ],
        engine: "{data}/*/angelfish/QtWebEngine/*",
        tables: &[
            (Kind::History, "{data}/KDE/angelfish/angelfish.sqlite", visited_pages, &[("history", "")], PAGES),
            (Kind::Bookmarks, "{data}/KDE/angelfish/angelfish.sqlite", saved_pages, &[("bookmarks", "")], SAVED),
            (Kind::History, "{data}/angelfish/angelfish.sqlite", visited_pages, &[("history", "")], PAGES),
            (Kind::Bookmarks, "{data}/angelfish/angelfish.sqlite", saved_pages, &[("bookmarks", "")], SAVED),
        ],
        ..Small::default()
    }
}

/// One of each kind of folder.
struct Where<'a> {
    home: &'a Path,
    config: &'a Path,
    data: &'a Path,
    cache: &'a Path,
}

impl Where<'_> {
    /// The pattern for "{config}/x".
    fn pattern(&self, text: &str) -> Pattern {
        let (folder, rest) = text.split_once('/').unwrap_or((text, ""));
        let folder = match folder {
            "{home}" => self.home,
            "{config}" => self.config,
            "{data}" => self.data,
            _ => self.cache,
        };
        Pattern::exact(folder).join(rest)
    }
}

fn smalls(pc: &Pc, found: &mut Vec<Browser>, place: &Place, wanted: &[Small]) {
    let home = &place.home;
    let each_data = |config| place.data.iter().flat_map(move |data| place.cache.iter().map(move |cache| Where { home, config, data, cache }));
    let combinations: Vec<Where> = place.config.iter().flat_map(|config| each_data(config.as_path())).collect();
    for one in wanted {
        for at in &combinations {
            let folders: Vec<PathBuf> = one.folders.iter().flat_map(|f| find(pc, at.pattern(f))).filter(|p| p.is_dir() && !p.is_symlink()).collect();
            if folders.is_empty() {
                continue;
            }
            let browser = entry(found, one.id, one.name, "");
            if browser.processes.is_empty() {
                (browser.processes, browser.words) = (texts(one.processes), one.words.clone());
            }
            for folder in folders {
                if !browser.profiles.contains(&folder) {
                    browser.profiles.push(folder);
                }
            }
            for (kind, patterns) in &one.files {
                let known = browser.files.entry(*kind).or_default();
                for pattern in patterns.iter().map(|p| at.pattern(p)) {
                    if !known.contains(&pattern) {
                        known.push(pattern);
                    }
                }
            }
            if !one.engine.is_empty() {
                for engine in find(pc, at.pattern(one.engine)) {
                    browser.add_all(&Pattern::inside(pc, &engine), &ENGINE);
                }
            }
            for (kind, file, counted, tables, steps) in one.tables {
                let (pattern, known) = (at.pattern(file), browser.edits.entry(*kind).or_default());
                if !known.iter().any(|e| e.pattern == pattern) {
                    known.push(table_edit(pattern, *counted, tables, steps));
                }
            }
        }
    }
}

// ---------- all of them ----------------------------------------------------------

/// A browser whose folder is a link to somewhere else is left alone, which has to be said.
fn links(pc: &Pc, found: &mut Vec<Browser>, place: &Place) {
    let is_mozilla = |name: &str| MOZILLAS.iter().any(|(folder, ..)| *folder == name.to_lowercase().trim_start_matches('.'));
    let linked = |base: &Path, patterns: [&str; 2]| -> Vec<(PathBuf, String)> {
        let all = patterns.into_iter().flat_map(|p| find(pc, Pattern::exact(base).join(p))).filter(|p| p.is_symlink());
        all.map(|p| (p.clone(), p.strip_prefix(pc.home.join(base)).unwrap_or(&p).to_string_lossy().into_owned())).collect()
    };
    for (p, name) in place.config.iter().flat_map(|base| linked(base, ["*", "*/*"])) {
        let folders: Vec<PathBuf> = [p.clone()].into_iter().chain(in_folder(&p)).collect();
        if p.join("Local State").exists() && a_chrome_browser(&p, &folders) {
            add(found, &name, CHROMIUMS).linked = true;
        } else if p.join("profiles.ini").exists() && is_mozilla(&name) {
            add(found, &name, MOZILLAS).linked = true;
        }
    }
    for (p, name) in linked(&place.home, [".*", ".*/*"]) {
        if is_mozilla(&name) && p.join("profiles.ini").exists() {
            add(found, &name, MOZILLAS).linked = true;
        }
    }
}

pub fn find_all(pc: &Pc) -> Vec<Browser> {
    let (mut found, wanted) = (vec![], small());
    for place in places(pc) {
        chromiums(pc, &mut found, &place);
        mozillas(pc, &mut found, &place);
        smalls(pc, &mut found, &place, &wanted);
        links(pc, &mut found, &place);
    }
    for ini in tor_bundles(pc) {
        let is_mullvad = below(pc, &ini).as_os_str().to_ascii_lowercase().as_bytes().windows(7).any(|w| w == b"mullvad");
        mozilla(pc, &mut found, &Place::default(), &ini, if is_mullvad { "mullvad/mullvadbrowser" } else { "tor project/firefox" });
    }
    found
}

/// The options of all browsers that aren't on the never-touch list.
pub fn options(pc: &Pc) -> Result<Vec<Choice>, Unreadable> {
    let never = keep::guard(pc)?;
    let goes = |b: &Browser| !never.browsers.contains(&b.id) && never.apps.is_disjoint(&names(b));
    Ok(find_all(pc).iter().filter(|b| goes(b)).flat_map(Browser::options).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::{Home, act, list};
    use crate::cleanup::{as_fix, normal, targets};
    use crate::sqlite;
    use crate::step::ended;
    use std::collections::BTreeSet;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const BIG: [u8; 5000] = [b'x'; 5000];

    /// What each option must delete, for each kind of browser, with the file names that real browsers wrote. "~" stands for the folder with
    /// the cache.
    type Wanted = BTreeMap<String, Vec<String>>;

    #[rustfmt::skip]
    const CHROMIUM: &[(&str, &[&str])] = &[
        ("cache", &["Default/Cache/Cache_Data/f_1", "Default/Code Cache/js/x", "Default/GPUCache/data_0", "Default/DawnWebGPUCache/data_0",
            "Default/Shared Dictionary/db", "ShaderCache/data_0", "GPUPersistentCache/GPUCache/x/cache.db", "component_crx_cache/a", "~/Default/Cache/Cache_Data/f_2"]),
        ("history", &["Default/History", "Default/History-wal", "Default/Favicons", "Default/Top Sites", "Default/Visited Links", "Default/Shortcuts",
            "Default/DIPS-wal", "Default/Site Characteristics Database/000003.log", "Default/load_statistics.db", "Default/Preferences.bak",
            "Default/Network Persistent State", "Default/Network/Reporting and NEL", "Default/annotated_page_contents_db",
            "Default/.org.chromium.Chromium.Network Persistent State.x1", "segmentation_platform/ukm_db"]),
        ("cookies", &["Default/Cookies", "Default/Network/Cookies", "Default/Network/Cookies-journal", "Default/Trust Tokens", "Safe Browsing Cookies"]),
        ("tabs", &["Default/Sessions/Session_1", "Default/Sessions/Tabs_1", "Default/Sessions_Encrypted/Session_2", "Default/Last Tabs",
            "Default/Session Storage/000003.log", "Default/SessionStorage-wal"]),
        ("crashes", &["Crash Reports/completed/a.dmp", "BrowserMetrics/a.pma"]),
        ("passwords", &["Default/Login Data", "Default/Login Data For Account", "Default/Affiliation Database"]),
        ("autofill", &["Default/Web Data", "Default/Account Web Data-journal"]),
        ("bookmarks", &["Default/Bookmarks", "Default/Bookmarks.bak", "Default/AccountBookmarks"]),
        ("sites", &["Default/Local Storage/leveldb/000003.log", "Default/LocalStorage", "Default/LocalStorage-wal",
            "Default/IndexedDB/https_shop.example_0.indexeddb.leveldb/000003.log", "Default/IndexedDB/http_shop.example_80/x",
            "Default/Service Worker/Database/000003.log", "Default/WebStorage/QuotaManager", "Default/File System/Origins/000003.log"]),
    ];
    #[rustfmt::skip]
    const CHROMIUM_KEEPS: &[&str] = &["Local State", "Default/Secure Preferences", "Default/Extensions/x/1/manifest.json", "Default/Local Extension Settings/x/1.log",
        "Default/IndexedDB/chrome-extension_x_0.indexeddb.leveldb/000003.log", "Default/Sync Data/LevelDB/1.log", "Default/Sessions/my trip.bin",
        "Default/Notes", "Default/BraveWallet/x", "NativeMessagingHosts/x.json"];
    #[rustfmt::skip]
    const MOZILLA_FILES: &[(&str, &[&str])] = &[
        ("cache", &["~/cache2/entries/x", "~/startupCache/x", "~/thumbnails/x.png", "startupCache/x", "cache2/entries/x"]),
        ("history", &["favicons.sqlite", "favicons.sqlite-wal", "places_semantic.sqlite", "SiteSecurityServiceState.bin", "bounce-tracking-protection.sqlite"]),
        ("cookies", &["cookies.sqlite", "cookies.sqlite-wal"]),
        ("forms", &["formhistory.sqlite"]),
        ("tabs", &["sessionstore.jsonlz4", "sessionstore-backups/recovery.jsonlz4"]),
        ("crashes", &["crashes/events/e", "minidumps/x.dmp", "../Crash Reports/pending/p"]),
        ("passwords", &["logins.json", "logins-backup.json", "logins.db", "logins.db-wal"]),
        ("autofill", &["autofill-profiles.json"]),
        ("containers", &["containers.json"]),
        ("sites", &["storage/default/https+++shop.example/ls/data.sqlite", "storage/temporary/https+++shop.example/x", "storage/ls-archive.sqlite",
            "webappsstore.sqlite", "serviceworker.txt"]),
        ("permissions", &["permissions.sqlite", "content-prefs.sqlite"]),
    ];
    #[rustfmt::skip]
    const MOZILLA_KEEPS: &[&str] = &["prefs.js", "key4.db", "cert9.db", "extensions.json", "extensions/x.xpi", "handlers.json", "search.json.mozlz4",
        "storage/default/moz-extension+++1/idb/x.sqlite", "storage/permanent/chrome/idb/x.sqlite", "../profiles.ini", "../installs.ini"];
    const PROFILE: &str = "abcd1234.default";

    const SETTINGS: &str = r#"{"homepage": "https://start.example/", "profile": {"name": "Me", "content_settings": {"exceptions": {
        "site_engagement": {"https://shop.example:443,*": {"setting": {"rawScore": 4.5}}, "https://b.example:443,*": {}},
        "notifications": {"https://news.example:443,*": {"setting": 1}}, "has_migrated": true}}},
        "partition": {"per_host_zoom_levels": {"x": {"read.example": {"zoom_level": 1.5}}}}}"#;

    impl Home {
        /// Makes these files, and says which ones each option must delete. at: where a file is.
        fn browser(&self, files: &[(&str, &[&str])], keeps: &[&str], at: impl Fn(&str) -> Option<String>) -> Wanted {
            let real = |f: &&str| at(f).map(|f| normal(Path::new(&f)).to_str().unwrap().to_string());
            let want: Wanted = files.iter().map(|(kind, files)| (kind.to_string(), files.iter().filter_map(real).collect())).collect();
            want.values().flatten().cloned().chain(keeps.iter().filter_map(real)).for_each(|f| drop(self.put(&f, BIG)));
            want
        }

        fn chromium_in(&self, root: &str, cache: &str, profile: &str) -> Wanted {
            let want = self.browser(CHROMIUM, CHROMIUM_KEEPS, |f| match f.strip_prefix('~') {
                Some(f) => (!cache.is_empty()).then(|| format!("{cache}{f}")),
                None => Some(format!("{root}/{f}").replace("Default/", &format!("{profile}/"))),
            });
            self.put(&format!("{root}/Local State"), r#"{"profile": {"info_cache": {"Default": {"name": "Me"}}}}"#);
            self.put(&format!("{root}/{profile}/Preferences"), SETTINGS);
            want
        }

        fn chromium(&self, root: &str) -> Wanted {
            self.chromium_in(root, "", "Default")
        }

        fn mozilla_in(&self, root: &str, cache: &str, profile: &str) -> Wanted {
            let want = self.browser(MOZILLA_FILES, MOZILLA_KEEPS, |f| match f.strip_prefix('~') {
                Some(f) => (!cache.is_empty()).then(|| format!("{cache}{f}")),
                None => Some(format!("{root}/{profile}/{f}")),
            });
            self.put(&format!("{root}/profiles.ini"), format!("[General]\nVersion=2\n\n[Profile0]\nName=default\nIsRelative=1\nPath={profile}\n"));
            sqlite::make(&self.path(&format!("{root}/{profile}/places.sqlite")), PAGES);
            want
        }

        fn mozilla(&self, root: &str) -> Wanted {
            self.mozilla_in(root, "", PROFILE)
        }

        fn option(&self, id: &str) -> Choice {
            options(&self.pc).unwrap().into_iter().find(|o| o.id == id).expect(id)
        }

        fn use_it(&self, id: &str) -> (i32, Vec<String>, Vec<String>) {
            self.run(&self.option(id))
        }

        fn found(&self) -> BTreeMap<String, String> {
            options(&self.pc).unwrap().into_iter().map(|o| (o.id.rsplit_once('-').unwrap().0.to_string(), o.program)).collect()
        }

        fn having(&self, part: &str) -> Vec<String> {
            self.files().into_iter().filter(|f| f.contains(part)).collect()
        }

        /// Every option deletes exactly its own files. Those that aren't in the list.
        fn check_all(&self, browser: &str, want: &Wanted) -> Vec<String> {
            let kinds: BTreeSet<String> = options(&self.pc)
                .unwrap()
                .iter()
                .filter_map(|o| o.id.rsplit_once('-').filter(|(id, _)| *id == browser).map(|(_, kind)| kind.to_string()))
                .collect();
            for (kind, files) in want {
                let before = self.files();
                let (code, shown, said) = self.use_it(&format!("{browser}-{kind}"));
                assert_eq!(code, 0, "{browser}-{kind}: {said:?}");
                assert!(!shown.is_empty());
                let after = self.files();
                assert_eq!(before.difference(&after).collect::<BTreeSet<_>>(), files.iter().collect(), "{browser}-{kind}");
            }
            kinds.into_iter().filter(|kind| !want.contains_key(kind)).collect()
        }
    }

    const PAGES: &str = "
        CREATE TABLE moz_origins (id INTEGER PRIMARY KEY, prefix TEXT, host TEXT, frecency INTEGER);
        CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url LONGVARCHAR, title LONGVARCHAR, visit_count INTEGER DEFAULT 0,
          typed INTEGER DEFAULT 0, frecency INTEGER DEFAULT -1, last_visit_date INTEGER, foreign_count INTEGER DEFAULT 0,
          origin_id INTEGER REFERENCES moz_origins(id), recalc_frecency INTEGER DEFAULT 0);
        CREATE TABLE moz_historyvisits (id INTEGER PRIMARY KEY, place_id INTEGER, visit_date INTEGER);
        CREATE TABLE moz_inputhistory (place_id INTEGER, input LONGVARCHAR, use_count INTEGER);
        CREATE TABLE moz_places_metadata (id INTEGER PRIMARY KEY, place_id INTEGER REFERENCES moz_places(id) ON DELETE CASCADE);
        CREATE TABLE moz_places_metadata_search_queries (id INTEGER PRIMARY KEY, terms TEXT);
        CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, fk INTEGER, title LONGVARCHAR);
        CREATE TABLE moz_annos (id INTEGER PRIMARY KEY, place_id INTEGER, content LONGVARCHAR);
        INSERT INTO moz_origins VALUES (1, 'https://', 'shop.example', 9), (2, 'https://', 'keep.example', 9);
        INSERT INTO moz_places VALUES (1, 'https://shop.example/secret', 'Secret page', 3, 1, 50, 99, 0, 1, 0),
          (2, 'https://keep.example/', 'My bookmark', 7, 1, 80, 99, 1, 2, 0), (3, 'https://shop.example/two', 'Two', 1, 0, 5, 99, 0, 1, 0);
        INSERT INTO moz_historyvisits VALUES (1, 1, 99), (2, 2, 99), (3, 3, 99);
        INSERT INTO moz_inputhistory VALUES (1, 'secr', 1), (2, 'kee', 2);
        INSERT INTO moz_places_metadata VALUES (1, 1), (2, 2);
        INSERT INTO moz_places_metadata_search_queries VALUES (1, 'secret words');
        INSERT INTO moz_bookmarks VALUES (1, 2, 'My bookmark');
        INSERT INTO moz_annos VALUES (1, 1, 'secret note'), (2, 2, 'kept note');";

    fn names_are(home: &Home, names: &[(&str, &str)]) {
        assert_eq!(home.found(), names.iter().map(|(id, name)| (id.to_string(), name.to_string())).collect());
    }

    // ---- finding them ----

    #[test]
    fn chromium_relatives_are_found_in_every_place() {
        let home = Home::new();
        for root in [
            ".config/BraveSoftware/Brave-Browser",
            ".config/google-chrome-beta",
            ".config/microsoft-edge-dev",
            ".config/vivaldi",
            ".var/app/com.google.Chrome/config/google-chrome",
            "snap/chromium/common/chromium",
            "snap/opera/217/.config/opera",
            ".config/opera-gx",
            ".config/thorium",
            ".config/yandex-browser",
            ".config/net.imput.helium",
        ] {
            home.chromium(root);
        }
        names_are(
            &home,
            &[
                ("brave", "Brave"),
                ("chrome-beta", "Google Chrome Beta"),
                ("edge-dev", "Microsoft Edge Dev"),
                ("vivaldi", "Vivaldi"),
                ("chrome", "Google Chrome"),
                ("chromium", "Chromium"),
                ("opera", "Opera"),
                ("opera-gx", "Opera GX"),
                ("thorium", "Thorium"),
                ("yandex", "Yandex Browser"),
                ("helium", "Helium"),
            ],
        );
    }

    #[test]
    fn firefox_relatives_are_found_in_every_place() {
        let home = Home::new();
        for root in [
            ".mozilla/firefox",
            ".config/librewolf/librewolf",
            ".waterfox",
            ".var/app/app.zen_browser.zen/.zen",
            ".config/floorp",
            ".tor project/firefox",
            ".mullvad/mullvadbrowser",
            ".moonchild productions/pale moon",
            ".mozilla/seamonkey",
            "snap/firefox/common/.mozilla/firefox",
        ] {
            home.mozilla(root);
        }
        names_are(
            &home,
            &[
                ("firefox", "Firefox"),
                ("librewolf", "LibreWolf"),
                ("waterfox", "Waterfox"),
                ("zen", "Zen"),
                ("floorp", "Floorp"),
                ("tor", "Tor Browser"),
                ("mullvad", "Mullvad Browser"),
                ("palemoon", "Pale Moon"),
                ("seamonkey", "SeaMonkey"),
            ],
        );
    }

    #[test]
    fn unlisted_browsers_are_found_by_their_files() {
        let home = Home::new();
        home.chromium(".config/Acme/Super Browser");
        home.mozilla(".config/acmefox");
        home.mozilla(".cherry-pie");
        home.put(".config/acmefox/abcd1234.default/compatibility.ini", "[Compatibility]\nLastAppDir=/opt/acmefox/browser\n");
        let names = [("super-browser", "Super Browser"), ("acmefox", "Acmefox"), ("cherry-pie", "Cherry pie")];
        names_are(&home, &names);
        // still found when everything that can be deleted is gone, except the one that only its history gave away
        options(&home.pc).unwrap().iter().for_each(|o| drop(home.run(o)));
        names_are(&home, &names[..2]);
    }

    #[test]
    fn a_chrome_relative_without_a_list_of_profiles() {
        let home = Home::new();
        home.chromium(".config/opera");
        home.put(".config/opera/Local State", "{}");
        names_are(&home, &[("opera", "Opera")]);
    }

    #[test]
    fn a_tor_browser_that_was_only_unpacked() {
        let home = Home::new();
        for place in ["Downloads/tor-browser", ".local/share/torbrowser/tbb/x86_64/tor-browser"] {
            let data = format!("{place}/Browser/TorBrowser/Data/Browser");
            home.mozilla_in(&data, &format!("{data}/Caches/{PROFILE}"), PROFILE);
        }
        names_are(&home, &[("tor", "Tor Browser")]);
        assert_eq!((home.use_it("tor-cookies").0, home.having("cookies").len()), (0, 0));
        assert_eq!((home.use_it("tor-cache").0, home.having("/Caches/").len()), (0, 0));
    }

    /// It is made like Tor Browser, and has the same folders inside.
    #[test]
    fn a_mullvad_browser_that_was_only_unpacked() {
        let home = Home::new();
        for place in ["Downloads/mullvad-browser", "tor-browser"] {
            home.mozilla(&format!("{place}/Browser/TorBrowser/Data/Browser"));
        }
        names_are(&home, &[("tor", "Tor Browser"), ("mullvad", "Mullvad Browser")]);
        assert_eq!(home.use_it("mullvad-cookies").0, 0);
        assert!(!home.having("cookies").is_empty() && home.having("cookies").iter().all(|f| f.starts_with("tor-browser/")));
    }

    /// Firefox has form entries and search engines in files of their own, and they stay.
    #[test]
    fn the_words_say_what_goes() {
        let home = Home::new();
        home.mozilla(".mozilla/firefox");
        home.chromium(".config/chromium");
        home.chromium(".config/google-chrome");
        assert_eq!(home.option("firefox-autofill").note, "Saved addresses and payment cards");
        assert!(home.option("chromium-autofill").note.contains("search engines"));
        assert!(home.option("chrome-autofill").note.contains("sign you out")); // it holds Chrome's own sign-in as well
        let tabs = home.option("firefox-tabs");
        assert!(tabs.group == Group::Permanent && tabs.note.contains("tab groups"));
    }

    #[test]
    fn other_apps_with_the_same_engine_are_not_browsers() {
        let home = Home::new();
        for name in ["Local State", "Preferences", "Cookies", "Local Storage/leveldb/1.log"] {
            home.put(&format!(".config/Chatty/{name}"), BIG);
        }
        for root in [".thunderbird", ".zotero/zotero", ".config/mailbird"] {
            home.mozilla(root);
            home.put(&format!("{root}/{PROFILE}/global-messages-db.sqlite"), BIG);
        }
        fs::remove_file(home.path(".zotero/zotero/abcd1234.default/places.sqlite")).unwrap();
        fs::remove_dir_all(home.path(".zotero/zotero/abcd1234.default/sessionstore-backups")).unwrap();
        names_are(&home, &[]);
    }

    /// Listed in profiles.ini in both ways, or left behind. Odd names must not reach into another folder.
    #[test]
    fn profiles() {
        let (home, root) = (Home::new(), ".mozilla/firefox");
        for name in [PROFILE, "work [old] *", "work [old] 2"] {
            home.mozilla_in(root, "", name);
        }
        home.mozilla_in("Documents", "", "my profile");
        home.mozilla_in("elsewhere", "", "outside");
        fs::remove_file(home.path("elsewhere/profiles.ini")).unwrap();
        fs::remove_file(home.path("Documents/profiles.ini")).unwrap();
        let mine = home.path("Documents/my profile");
        let text = format!(
            "[Profile0]\nIsRelative=1\nPath={PROFILE}\n[Profile1]\nIsRelative=1\nPath=work [old] *\n[Profile2]\nIsRelative=0\nPath={}\n[Profile3]\nIsRelative=0\nPath=/srv/elsewhere\n%broken\n",
            mine.display()
        );
        home.put(".mozilla/firefox/profiles.ini", text);
        assert_eq!(find_all(&home.pc).iter().map(|b| b.profiles.len()).collect::<Vec<_>>(), [4]);
        assert_eq!(home.use_it("firefox-cookies").0, 0);
        assert_eq!(home.having("cookies.sqlite"), ["elsewhere/outside/cookies.sqlite", "elsewhere/outside/cookies.sqlite-wal"]);
    }

    #[test]
    fn lists_of_profiles() {
        let text = b"# odd\n[Profile0]\nPath = a b\nnothing\n\n[B]\nX=1=2\npath=\xff\n";
        let word = |w: &[u8]| Some(OsString::from_vec(w.to_vec()));
        assert_eq!(
            ini(text).unwrap(),
            [
                ("Profile0".to_string(), vec![("path".to_string(), word(b"a b")), ("nothing".to_string(), None)]),
                ("B".to_string(), vec![("x".to_string(), word(b"1=2")), ("path".to_string(), word(b"\xff"))]),
            ]
        );
        assert_eq!((ini(b"a=1\n[B]"), ini(b"[B\na=1"), ini(b"")), (None, None, Some(vec![])));
    }

    #[test]
    fn xdg_folders() {
        let mut home = Home::new();
        home.pc = home.pc.clone().with_env("XDG_CONFIG_HOME", home.path("conf")).with_env("XDG_CACHE_HOME", "/srv/cache"); // outside: left alone
        home.chromium("conf/chromium");
        home.chromium(".config/BraveSoftware/Brave-Browser");
        names_are(&home, &[("chromium", "Chromium"), ("brave", "Brave")]);
    }

    #[test]
    fn a_linked_browser_folder_is_left_alone_and_named() {
        let home = Home::new();
        home.chromium("elsewhere/chrome");
        fs::create_dir(home.path(".config")).unwrap();
        symlink(home.path("elsewhere/chrome"), home.path(".config/google-chrome")).unwrap();
        let before = home.files();
        let all = options(&home.pc).unwrap();
        let why = "Its folder is a link, so it is left alone";
        assert_eq!(all.iter().map(|o| (o.title.as_str(), o.blocked.as_str())).collect::<Vec<_>>(), [("Google Chrome", why)]);
        assert_eq!(as_fix(&home.pc, &all[0], 0, None).unwrap().blocked, why);
        assert_eq!(home.files(), before);
    }

    #[test]
    fn two_browsers_with_the_same_last_folder() {
        let home = Home::new();
        for folder in [
            ".config/VendorOne/Browser",
            ".config/VendorTwo/Browser",
            ".config/myrobot/chrome",
            ".config/google-chrome",
            ".var/app/org.v/config/VendorTwo/Browser",
        ] {
            home.chromium(folder);
        }
        let all: Vec<Choice> = options(&home.pc).unwrap().into_iter().filter(|o| o.id.ends_with("passwords")).collect();
        let rows: BTreeMap<&str, Vec<PathBuf>> = all.iter().map(|o| (o.app.as_str(), targets(&home.pc, o).unwrap())).collect();
        let first = |files: &[PathBuf]| files.iter().filter(|f| f.ends_with("Login Data")).count();
        assert!(rows["Google Chrome"].iter().all(|f| f.starts_with(home.path(".config/google-chrome/Default"))));
        assert_eq!((rows.len(), all.iter().map(|o| &o.id).collect::<BTreeSet<_>>().len()), (4, 4));
        let mut counts: Vec<usize> = rows.values().map(|f| first(f)).collect();
        counts.sort();
        assert_eq!(counts, [1, 1, 1, 2]);
    }

    // ---- what they delete ----

    #[test]
    fn chromium_options() {
        let (home, root) = (Home::new(), ".config/BraveSoftware/Brave-Browser");
        let want = home.chromium_in(root, ".cache/BraveSoftware/Brave-Browser", "Default");
        assert_eq!(home.check_all("brave", &want), ["permissions"]);
        assert_eq!(home.having(""), {
            let mut left: Vec<String> = CHROMIUM_KEEPS.iter().chain(&["Default/Preferences"]).map(|f| format!("{root}/{f}")).collect();
            left.sort();
            left
        });
    }

    #[test]
    fn all_profiles_and_places_of_one_browser() {
        let home = Home::new();
        let a = home.chromium(".config/BraveSoftware/Brave-Browser");
        let b = home.chromium_in(".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser", "", "Profile 1");
        let both = ["cookies", "history", "passwords"].map(|kind| (kind.to_string(), [a[kind].clone(), b[kind].clone()].concat()));
        home.check_all("brave", &BTreeMap::from(both));
    }

    #[test]
    fn visited_sites_go_from_the_settings_file_but_permissions_stay() {
        let home = Home::new();
        home.chromium(".config/chromium");
        let prefs = home.path(".config/chromium/Default/Preferences");
        fs::set_permissions(&prefs, fs::Permissions::from_mode(0o600)).unwrap();
        let (code, shown, said) = home.use_it("chromium-history");
        assert_eq!(code, 0, "{said:?}");
        assert!(shown.contains(&"~/.config/chromium/Default/Preferences: 2 visited sites. The rest of the file stays".to_string()));
        let data: Value = serde_json::from_slice(&fs::read(&prefs).unwrap()).unwrap();
        let lists = &data["profile"]["content_settings"]["exceptions"];
        assert_eq!(lists["site_engagement"], serde_json::json!({}));
        assert_eq!(lists["notifications"], serde_json::json!({"https://news.example:443,*": {"setting": 1}}));
        assert_eq!((data["homepage"].as_str(), data["profile"]["name"].as_str()), (Some("https://start.example/"), Some("Me")));
        assert_eq!(prefs.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(home.having("Preferences").iter().all(|f| f.ends_with("Preferences"))); // no half written ones
        // nothing left to do there, so it isn't offered again
        assert!(!home.use_it("chromium-history").1.join(" ").contains("Preferences:"));
    }

    #[test]
    fn site_settings_are_permissions_and_zoom() {
        let home = Home::new();
        home.chromium(".config/chromium");
        assert_eq!(home.use_it("chromium-permissions").0, 0);
        let data: Value = serde_json::from_slice(&fs::read(home.path(".config/chromium/Default/Preferences")).unwrap()).unwrap();
        let lists = &data["profile"]["content_settings"]["exceptions"];
        assert_eq!((&lists["notifications"], &data["partition"]["per_host_zoom_levels"]), (&serde_json::json!({}), &serde_json::json!({})));
        assert_eq!(lists["site_engagement"].as_object().unwrap().len(), 2);
        assert_eq!(data["homepage"], "https://start.example/");
    }

    #[test]
    fn a_settings_file_that_is_not_understood_stays_as_it_is() {
        let home = Home::new();
        home.chromium(".config/chromium");
        let prefs = home.put(".config/chromium/Default/Preferences", "{broken");
        let (code, shown, said) = home.use_it("chromium-history");
        assert_eq!(code, 1, "{said:?}");
        assert!(shown.contains(&"~/.config/chromium/Default/Preferences: can't be read".to_string()));
        assert!(said[0].contains("so it stays as it was"));
        assert_eq!(fs::read(&prefs).unwrap(), b"{broken");
        assert!(!home.path(".config/chromium/Default/History").exists()); // the rest is done
    }

    #[test]
    fn mozilla_options() {
        let (home, root) = (Home::new(), ".config/mozilla/firefox");
        let want = home.mozilla_in(root, ".cache/mozilla/firefox/abcd1234.default", PROFILE);
        assert_eq!(home.check_all("firefox", &want), ["bookmarks"]);
        let kept =
            MOZILLA_KEEPS.iter().chain(&["places.sqlite"]).map(|f| normal(Path::new(&format!("{root}/{PROFILE}/{f}"))).to_str().unwrap().to_string());
        assert_eq!(home.files(), kept.collect());
    }

    #[test]
    fn the_cache_of_another_browser_stays() {
        let home = Home::new();
        home.mozilla_in(".mozilla/firefox", ".cache/mozilla/firefox/abcd1234.default", PROFILE);
        home.mozilla_in(".config/zen", ".cache/zen/abcd1234.default", PROFILE);
        home.use_it("zen-cache");
        assert!(home.path(".cache/mozilla/firefox/abcd1234.default/cache2/entries/x").exists());
        assert!(!home.path(".cache/zen/abcd1234.default/cache2").exists());
    }

    #[test]
    fn history_goes_and_bookmarks_stay() {
        let home = Home::new();
        home.mozilla(".mozilla/firefox");
        let (root, places) = (home.path(".mozilla/firefox/abcd1234.default"), home.path(".mozilla/firefox/abcd1234.default/places.sqlite"));
        let backup = home.put(".mozilla/firefox/abcd1234.default/bookmarkbackups/b.jsonlz4", BIG);
        let (code, shown, said) = home.use_it("firefox-history");
        assert_eq!(code, 0, "{said:?}");
        let line = "~/.mozilla/firefox/abcd1234.default/places.sqlite: 3 visited pages. The rest of the file stays";
        assert!(shown.contains(&line.to_string()), "{shown:?}");
        for (question, answer) in [
            ("SELECT url, title, visit_count, last_visit_date, recalc_frecency FROM moz_places", "https://keep.example/,My bookmark,0,NULL,1"),
            ("SELECT host FROM moz_origins", "keep.example"),
            ("SELECT title FROM moz_bookmarks", "My bookmark"),
            ("SELECT content FROM moz_annos", "kept note"),
            ("SELECT count(*) FROM moz_historyvisits", "0"),
            ("SELECT count(*) FROM moz_inputhistory", "0"),
            ("SELECT count(*) FROM moz_places_metadata", "0"),
            ("SELECT count(*) FROM moz_places_metadata_search_queries", "0"),
            ("PRAGMA integrity_check", "ok"),
        ] {
            assert_eq!(sqlite::answer(&places, question), answer, "{question}");
        }
        // not even in the unused parts of the file
        for file in in_folder(&root).iter().filter(|f| f.to_string_lossy().contains("places.sqlite")) {
            assert!(!fs::read(file).unwrap().windows(5).any(|w| w == b"ecret"), "{file:?}");
        }
        assert!(backup.exists());
    }

    #[test]
    fn bookmarks_survive_a_wrong_count() {
        let home = Home::new();
        home.mozilla(".mozilla/firefox");
        let places = home.path(".mozilla/firefox/abcd1234.default/places.sqlite");
        sqlite::make(
            &places,
            "CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT, foreign_count INTEGER DEFAULT 0, visit_count INTEGER, typed INTEGER, last_visit_date INTEGER);
             CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, fk INTEGER);
             INSERT INTO moz_places VALUES (1, 'kept', 0, 3, 0, 1), (2, 'seen', 0, 1, 0, 1); INSERT INTO moz_bookmarks VALUES (1, 1), (2, NULL);",
        );
        assert_eq!(home.use_it("firefox-history").0, 0);
        assert_eq!(sqlite::answer(&places, "SELECT url FROM moz_places"), "kept");
    }

    #[test]
    fn bookmarks_with_history() {
        let home = Home::new();
        home.mozilla(".mozilla/firefox");
        let copy = home.put(".mozilla/firefox/abcd1234.default/places.sqlite.corrupt", BIG);
        home.put(".mozilla/firefox/abcd1234.default/bookmarkbackups/b.jsonlz4", BIG);
        // a damaged copy of the bookmarks is not history
        assert!(!targets(&home.pc, &home.option("firefox-history")).unwrap().contains(&copy));
        assert_eq!(home.use_it("firefox-bookmarks").0, 0);
        assert_eq!([home.having("places"), home.having("bookmark")].concat(), [".mozilla/firefox/abcd1234.default/places_semantic.sqlite"]);
    }

    #[test]
    fn a_damaged_database_is_reported_and_left() {
        let home = Home::new();
        home.mozilla(".mozilla/firefox");
        let damaged = [&b"SQLite format 3\0"[..], &[1; 5000]].concat();
        let places = home.put(".mozilla/firefox/abcd1234.default/places.sqlite", &damaged);
        let (code, _, said) = home.use_it("firefox-history");
        assert_eq!(code, 1);
        assert!(said.join("\n").contains("places.sqlite"));
        assert_eq!(fs::read(places).unwrap(), damaged);
    }

    #[test]
    fn zen_keeps_its_workspaces_with_the_tabs() {
        let home = Home::new();
        home.mozilla_in(".config/zen", "", "x1.Default (release)");
        home.put(".config/zen/x1.Default (release)/zen-sessions.jsonlz4", BIG);
        let tabs = home.option("zen-tabs");
        assert!(tabs.group == Group::Permanent && tabs.note.contains("pinned"));
        home.use_it("zen-tabs");
        assert_eq!(home.having("session"), [] as [String; 0]);
    }

    #[test]
    #[rustfmt::skip]
    fn smaller_browsers() {
        const WEB: &str = ".local/share/epiphany";
        const QT: &str = ".local/share/qutebrowser";
        const FALKON: &str = ".config/falkon/profiles/default";
        const KONQ: &str = ".local/share/konqueror";
        let of = |kinds: &[(&str, &[&str])]| -> Wanted { kinds.iter().map(|(kind, files)| (kind.to_string(), texts(files))).collect() };
        let qt = |folder: &str, more: &[(&str, &[&str])]| {
            let mut want = of(&[("cookies", &["Cookies"]), ("history", &["History", "Favicons-journal", "Visited Links"]), ("cache", &["GPUCache/data_0"]),
                ("tabs", &["Session Storage/1.log"]), ("sites", &["Local Storage/leveldb/1.log", "IndexedDB/http_a_0.indexeddb.leveldb/1.log"])]);
            want.values_mut().flatten().for_each(|f| *f = format!("{folder}/{f}"));
            for (kind, files) in more {
                want.entry(kind.to_string()).or_default().extend(texts(files));
            }
            want
        };
        let all: Vec<(&str, Wanted, &[&str])> = vec![
            ("epiphany", of(&[("cache", &[".cache/epiphany/WebKitCache/x"]),
                ("history", &[".local/share/epiphany/ephy-history.db", ".local/share/epiphany/ephy-history.db-wal", ".local/share/epiphany/itp/observations.db"]),
                ("cookies", &[".local/share/epiphany/cookies.sqlite"]), ("tabs", &[".local/share/epiphany/session_state.xml"]),
                ("sites", &[".local/share/epiphany/storage/x/origin", ".local/share/epiphany/serviceworkers/x"]),
                ("bookmarks", &[".local/share/epiphany/bookmarks.gvdb"])]), &["permissions"]),
            ("falkon", qt(FALKON, &[("cache", &[".cache/falkon/default/x"]),
                ("tabs", &[".config/falkon/profiles/default/session.dat", ".config/falkon/profiles/default/session.dat.old"]),
                ("bookmarks", &[".config/falkon/profiles/default/bookmarks.json"])]), &["passwords"]),
            ("konqueror", qt(&format!("{KONQ}/QtWebEngine/Default"), &[("cache", &[".cache/konqueror/x"]), ("history", &[".local/share/konqueror/konq_history"]),
                ("tabs", &[".local/share/konqueror/autosave/_1.0"]), ("bookmarks", &[".local/share/konqueror/bookmarks.xml"])]), &[]),
            ("qutebrowser", qt(&format!("{QT}/webengine"), &[("cache", &[".cache/qutebrowser/x"]),
                ("history", &[".local/share/qutebrowser/history.sqlite", ".local/share/qutebrowser/cmd-history"]),
                ("tabs", &[".local/share/qutebrowser/sessions/_autosave.yml"]),
                ("bookmarks", &[".config/qutebrowser/bookmarks/urls", ".config/qutebrowser/quickmarks"])]), &[]),
            ("angelfish", qt(".local/share/KDE/angelfish/QtWebEngine/DefaultProfile", &[("cache", &[".cache/KDE/angelfish/x"]),
                ("tabs", &[".config/angelfish/tabs.json"])]), &["history", "bookmarks"]),
            ("midori", of(&[("cache", &[".cache/midori/x"]), ("history", &[".config/midori/history.db"]), ("cookies", &[".config/midori/cookies"]),
                ("bookmarks", &[".config/midori/bookmarks.db"]), ("tabs", &[".config/midori/tabby.db"]), ("sites", &[".local/share/midori/localstorage/http_a"])]), &[]),
            ("min", of(&[("cache", &[".config/Min/Cache/x", ".config/Min/Partitions/webcontent/Code Cache/x"]), ("tabs", &[".config/Min/sessionRestore.json"]),
                ("cookies", &[".config/Min/Partitions/webcontent/Cookies"]), ("bookmarks", &[".config/Min/IndexedDB/file__0.indexeddb.leveldb/1.log"]),
                ("sites", &[".config/Min/Partitions/webcontent/Local Storage/leveldb/1.log"]), ("passwords", &[".config/Min/passwordStore"]),
                ("history", &[".config/Min/Partitions/webcontent/Network Persistent State"])]), &[]),
            ("luakit", of(&[("cache", &[".cache/luakit/x"]), ("history", &[".local/share/luakit/history.db", ".local/share/luakit/command-history"]),
                ("cookies", &[".local/share/luakit/cookies.db"]), ("bookmarks", &[".local/share/luakit/bookmarks.db"]),
                ("tabs", &[".local/share/luakit/session"]), ("sites", &[".local/share/luakit/localstorage/http_a"])]), &[]),
            ("nyxt", of(&[("cache", &[".cache/nyxt/default-web-context/x"]), ("history", &[".local/share/nyxt/history/default.lisp", ".local/share/nyxt/nyxt.log"]),
                ("cookies", &[".local/share/nyxt/default-cookies"]), ("sites", &[".local/share/nyxt/default-web-context/localstorage/x"]),
                ("bookmarks", &[".local/share/nyxt/bookmarks.lisp"])]), &[]),
            ("vimb", of(&[("cache", &[".cache/vimb/x"]), ("history", &[".local/share/vimb/history", ".config/vimb/closed"]),
                ("cookies", &[".local/share/vimb/cookies.db"]), ("bookmarks", &[".local/share/vimb/bookmark"]), ("sites", &[".local/share/vimb/localstorage/http_a"])]), &[]),
            ("surf", of(&[("cache", &[".surf/cache/WebKitCache/x"]), ("cookies", &[".surf/cookies.txt"]), ("sites", &[".surf/cache/localstorage/x"])]), &[]),
            ("dillo", of(&[("cookies", &[".dillo/cookies.txt"]), ("bookmarks", &[".dillo/bm.txt"])]), &[]),
            ("netsurf", of(&[("cache", &[".cache/netsurf/entries"]), ("cookies", &[".config/netsurf/Cookies"]), ("history", &[".config/netsurf/URLs"]),
                ("bookmarks", &[".config/netsurf/Hotlist"])]), &[]),
            ("ladybird", of(&[("cache", &[".cache/Ladybird/Profiles/default/x"]), ("history", &[".local/share/Ladybird/Profiles/default/History.db"]),
                ("tabs", &[".local/share/Ladybird/Profiles/default/Sessions.db"]), ("cookies", &[".local/share/Ladybird/Profiles/default/Ladybird.db"]),
                ("bookmarks", &[".config/Ladybird/Profiles/default/Bookmarks.json"])]), &[]),
        ];
        let mut keep: Vec<String> = vec![format!("{WEB}/.migrated"), format!("{FALKON}/settings.ini"), format!("{QT}/sessions/mine.yml"), format!("{KONQ}/sessions/mine")];
        keep.extend(texts(&[".config/qutebrowser/config.py", ".config/midori/config", ".config/Min/settings.json", ".local/share/luakit/styles.db", ".surf/script.js",
            ".dillo/dillorc", ".config/netsurf/Choices", ".config/vimb/config", ".config/Ladybird/Settings.json"]));
        let home = Home::new();
        all.iter().flat_map(|(_, want, _)| want.values().flatten()).chain(&keep).for_each(|f| drop(home.put(f, BIG)));
        for (browser, want, in_databases) in &all {
            let left = home.check_all(browser, want);
            assert!(left.iter().all(|kind| in_databases.contains(&kind.as_str())), "{browser}: {left:?}"); // tested below
        }
        assert_eq!(home.files(), keep.into_iter().collect());
    }

    #[test]
    fn databases_that_hold_more_than_one_thing() {
        let home = Home::new();
        let falkon = home.path(".config/falkon/profiles/default/browsedata.db");
        sqlite::make(
            &falkon,
            "CREATE TABLE history (id INTEGER PRIMARY KEY, url TEXT, title TEXT); CREATE TABLE icons (id INTEGER PRIMARY KEY, url TEXT);
             CREATE TABLE autofill (id INTEGER PRIMARY KEY, server TEXT, password TEXT); CREATE TABLE autofill_encrypted (id INTEGER PRIMARY KEY, server TEXT);
             CREATE TABLE search_engines (id INTEGER PRIMARY KEY, name TEXT); INSERT INTO history VALUES (1, 'https://shop.example/', 'Shop');
             INSERT INTO icons VALUES (1, 'https://shop.example/'); INSERT INTO autofill VALUES (1, 'bank.example', 'pass');
             INSERT INTO search_engines VALUES (1, 'Search');",
        );
        let rows = |path: &Path, tables: &[&str]| {
            tables.iter().map(|t| sqlite::answer(path, &format!("SELECT count(*) FROM {t}"))).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(home.use_it("falkon-history").0, 0);
        assert_eq!(rows(&falkon, &["history", "icons", "autofill", "search_engines"]), "0 0 1 1");
        assert_eq!(home.use_it("falkon-passwords").0, 0);
        assert_eq!(rows(&falkon, &["autofill", "search_engines"]), "0 1");
        let fish = home.path(".local/share/KDE/angelfish/angelfish.sqlite");
        sqlite::make(
            &fish,
            "CREATE TABLE bookmarks (url TEXT UNIQUE, title TEXT, icon TEXT, lastVisited INT); CREATE TABLE history (url TEXT UNIQUE, title TEXT,
             icon TEXT, lastVisited INT); CREATE TABLE icons (url TEXT UNIQUE, icon BLOB); INSERT INTO bookmarks VALUES ('https://keep.example/', 'K', 'i1', 5);
             INSERT INTO history VALUES ('https://shop.example/', 'S', 'i2', 6); INSERT INTO icons VALUES ('i1', 'x'), ('i2', 'x');",
        );
        assert_eq!(home.use_it("angelfish-history").0, 0);
        assert_eq!(rows(&fish, &["history", "bookmarks", "icons"]), "0 1 1");
        assert_eq!(home.use_it("angelfish-bookmarks").0, 0);
        assert_eq!(rows(&fish, &["bookmarks"]), "0");
    }

    // ---- while it is open ----

    #[test]
    fn an_open_browser_is_left_alone_and_the_other_channel_is_not() {
        let home = Home::new();
        home.chromium(".config/google-chrome");
        home.chromium(".config/google-chrome-beta");
        let before = home.files();
        let process = home.process("x", &[&home.path(".config/google-chrome/Default/History")], &[]);
        for id in ["chrome-cookies", "chrome-history"] {
            assert_eq!(home.use_it(id), (ended::BLOCKED, vec!["Close Google Chrome first".to_string()], vec![]));
        }
        assert_eq!(home.files(), before);
        assert_eq!(home.use_it("chrome-beta-cookies").0, 0);
        fs::remove_dir_all(process).unwrap();
        assert_eq!(home.use_it("chrome-cookies").0, 0);
    }

    #[test]
    fn opened_after_the_preview() {
        let home = Home::new();
        home.mozilla(".mozilla/firefox");
        let fix = as_fix(&home.pc, &home.option("firefox-history"), 0, None).unwrap();
        assert_eq!(list(&home.pc, &fix).0, 0);
        let before = home.files();
        home.process("x", &[&home.path(".mozilla/firefox/abcd1234.default/places.sqlite")], &[]);
        assert_eq!(act(&home.pc, &fix).0, ended::BLOCKED);
        assert_eq!(home.files(), before);
    }

    #[test]
    fn browsers_that_keep_nothing_open_go_by_their_name() {
        let home = Home::new();
        home.put(".dillo/cookies.txt", BIG);
        home.process("dillo", &[], &[]);
        assert_eq!(home.use_it("dillo-cookies"), (ended::BLOCKED, vec!["Close Dillo first".to_string()], vec![]));
    }

    // ---- all of them ----

    #[test]
    fn nothing_permanent_hides_in_another_group() {
        let home = Home::new();
        home.chromium(".config/vivaldi");
        [".config/zen", ".mozilla/firefox"].iter().for_each(|root| drop(home.mozilla(root)));
        for file in [".local/share/epiphany/bookmarks.gvdb", ".dillo/bm.txt", ".config/Min/Cache/x", ".config/falkon/profiles/default/browsedata.db"]
        {
            home.put(file, BIG);
        }
        let all = options(&home.pc).unwrap();
        assert_eq!(all.iter().map(|o| &o.id).collect::<BTreeSet<_>>().len(), all.len());
        let lost = ["password", "bookmark", "settings", "form data", "containers", "stored by websites", "zen: open tabs", "firefox: open tabs"];
        for o in all {
            let permanent = lost.iter().any(|word| o.title.to_lowercase().contains(word));
            assert_eq!(o.group, if permanent { Group::Permanent } else { Group::Browsers }, "{}", o.title);
        }
    }

    #[test]
    fn names_for_people() {
        assert_eq!([nice("pale-moon"), nice(".a__b "), nice(""), nice("éa")], ["Pale moon", "A b", "", "Éa"]);
        assert_eq!([short("Super Browser!"), short("--")], ["super-browser", "browser"]);
        assert!(called("firefox", &[]).contains("firefox-esr") && !called("tor", &[]).contains("firefox"));
    }
}
