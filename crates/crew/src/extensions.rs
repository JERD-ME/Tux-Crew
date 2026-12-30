// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The extensions of the browsers: in which profile, whether they are on, what they may do, and where they came from. Only read. What belongs to
//! the browser itself isn't listed.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use serde_json::Value;

use crate::browsers;
use crate::pc::Pc;
use crate::text::printable;
use crate::tr;

/// Larger than any of these files is.
const MOST: u64 = 64 << 20;
/// Letters of a name.
const LONG: usize = 120;
/// Who hosts the add-ons that a browser offers by itself.
const STORES: [&str; 5] =
    ["clients2.google.com", "clients2.googleusercontent.com", "edge.microsoft.com", "extension-updates.opera.com", "addons.mozilla.org"];

/// Where it came from, as far as that is worth a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    Store,
    /// Somewhere else in the web, or a file.
    Elsewhere,
    /// Loaded from a folder, as developers do.
    Folder,
    /// Put there by an administrator, a package or another program.
    Program,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Extension {
    pub browser: String,
    /// Empty if the browser has only one.
    pub profile: String,
    pub id: String,
    pub name: String,
    pub version: String,
    pub on: bool,
    pub from: From,
    /// Of Firefox: Mozilla has never checked it.
    pub unsigned: bool,
    /// It can see and change every website.
    pub everywhere: bool,
    /// The websites it can see and change, if not all.
    pub sites: Vec<String>,
    /// Its other rights, as the browser calls them.
    pub rights: BTreeSet<String>,
}

fn read(file: &Path) -> Option<Value> {
    let mut text = vec![];
    File::open(file).ok()?.take(MOST).read_to_end(&mut text).ok()?;
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&text);
    serde_json::from_slice(text).ok()
}

fn texts(value: Option<&Value>) -> impl Iterator<Item = &str> {
    // some are written as {"name": {…}}
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|one| one.as_str().or_else(|| one.as_object()?.keys().next().map(String::as_str)))
}

fn is_site(right: &str) -> bool {
    right.contains("://") || right == "<all_urls>"
}

fn is_every_site(site: &str) -> bool {
    let Some((_, rest)) = site.split_once("://") else { return site == "<all_urls>" };
    ["*", ""].contains(&rest.split('/').next().unwrap_or_default()) && !site.starts_with("file") && !site.starts_with("chrome")
}

impl Extension {
    /// Sorts what a browser wrote down as its rights.
    fn may<'a>(&mut self, rights: impl IntoIterator<Item = &'a str>) {
        let mut sites: BTreeSet<String> = std::mem::take(&mut self.sites).into_iter().collect();
        for right in rights {
            if !is_site(right) {
                self.rights.insert(printable(right, LONG));
            } else if is_every_site(right) {
                self.everywhere = true;
            } else if !right.starts_with("chrome://") {
                let place = right.split_once("://").map_or(right, |(_, rest)| rest).split('/').next().unwrap_or_default();
                sites.insert(printable(if place.is_empty() { right } else { place }, LONG));
            }
        }
        self.sites = if self.everywhere { vec![] } else { sites.into_iter().collect() };
    }

    /// Something that somebody should look at.
    pub fn stands_out(&self) -> bool {
        self.on && (self.from != From::Store || self.unsigned)
    }

    pub fn from_words(&self) -> String {
        match self.from {
            From::Store => tr!("official store"),
            From::Elsewhere => tr!("not from the official store"),
            From::Folder => tr!("loaded from a folder"),
            From::Program => tr!("put there by a program or administrator"),
        }
    }

    /// What it may do, the most far-reaching first.
    pub fn may_words(&self) -> Vec<String> {
        let mut found = vec![];
        if self.everywhere {
            found.push(tr!("Can read and change everything on every website, also what you type there."));
        } else if !self.sites.is_empty() {
            let more = if self.sites.len() > 6 { tr!(" and {n} more", n = self.sites.len() - 6) } else { String::new() };
            let sites = self.sites.iter().take(6).cloned().collect::<Vec<_>>().join(", ") + &more;
            found.push(tr!("Can read and change these websites: {sites}.", sites));
        }
        let mut small = vec![];
        for right in &self.rights {
            match right_words(right) {
                Some(words) if !found.contains(&words) => found.push(words),
                Some(_) => {}
                None => small.push(right.as_str()),
            }
        }
        if found.is_empty() && small.is_empty() {
            found.push(tr!("It doesn't ask for anything that touches your data."));
        }
        if !small.is_empty() {
            found.push(tr!("Other rights, as the browser calls them: {rights}.", rights = small.join(", ")));
        }
        found
    }
}

/// None: it says little to anybody who doesn't write extensions.
fn right_words(right: &str) -> Option<String> {
    Some(match right {
        "nativeMessaging" => tr!("Can talk to programs on this PC."),
        "debugger" | "devtools" => tr!("Can control other tabs like the tools for developers do."),
        "management" => tr!("Can see your other extensions and turn them off."),
        "proxy" => tr!("Can send all you do in the web through another computer."),
        "history" | "topSites" => tr!("Can read your history."),
        "webNavigation" | "tabs" | "sessions" => tr!("Can see which pages you visit."),
        "cookies" => tr!("Can use the sign-ins that websites keep in cookies, for the websites above."),
        "webRequest" | "webRequestBlocking" => tr!("Can see what the browser asks the websites above for."),
        "bookmarks" => tr!("Can read and change your bookmarks."),
        "downloads" | "downloads.open" => tr!("Can see and start downloads."),
        "clipboardRead" => tr!("Can read what you have copied."),
        "geolocation" => tr!("Can find out where you are."),
        "desktopCapture" | "tabCapture" | "pageCapture" => tr!("Can record what is on the screen or in a tab."),
        "privacy" | "browserSettings" | "contentSettings" | "settingsPrivate" => tr!("Can change settings of the browser."),
        "browsingData" => tr!("Can delete your history, cookies and other data."),
        "passwordsPrivate" => tr!("Can reach the saved passwords."),
        _ => return None,
    })
}

// ---------- browsers that are built on Chrome --------------------------------------------

/// The text behind "__MSG_name__", in English or in the language that the extension names as its own.
fn local(folder: &Path, manifest: &Value, text: &str) -> String {
    let Some(key) = text.strip_prefix("__MSG_").and_then(|t| t.strip_suffix("__")) else { return text.into() };
    let usual = manifest["default_locale"].as_str().filter(|l| !l.contains(['/', '.'])).unwrap_or("en");
    let of = |language: &str| {
        let all = read(&folder.join("_locales").join(language).join("messages.json"))?;
        let one = all.as_object()?.iter().find(|(name, _)| name.eq_ignore_ascii_case(key))?.1;
        Some(one["message"].as_str()?.to_string())
    };
    ["en", "en_US", usual].into_iter().find_map(of).unwrap_or_else(|| text.into())
}

/// Numbers that Chrome writes down as the way an extension came in.
fn came(browser: &str, settings: &Value, manifest: &Value) -> Option<From> {
    let host = |url: &str| url.split("://").nth(1).unwrap_or_default().split('/').next().unwrap_or_default().to_string();
    let store = || {
        // the extension itself names this address, and the browser knows better whether it came from there
        let named = |url: &str| match &host(url)[..] {
            // these two stores don't count as Google's
            "edge.microsoft.com" => browser.contains("Edge"),
            // the Yandex Browser has no store of its own, and sends people to this one
            "extension-updates.opera.com" => ["Opera", "Yandex"].iter().any(|name| browser.contains(name)),
            host => STORES.contains(&host) && settings["from_webstore"].as_bool() != Some(false),
        };
        let known = manifest["update_url"].as_str().is_some_and(named);
        if known || settings["from_webstore"].as_bool() == Some(true) { From::Store } else { From::Elsewhere }
    };
    Some(match settings["location"].as_i64().unwrap_or(1) {
        4 | 8 => From::Folder,
        5 | 10 => return None, // a part of the browser
        2 | 3 | 6 | 7 | 9 => From::Program,
        _ => store(),
    })
}

fn is_on(settings: &Value) -> bool {
    let reasons = match &settings["disable_reasons"] {
        Value::Array(all) => !all.is_empty(),
        Value::Number(bits) => bits.as_i64() != Some(0),
        _ => false,
    };
    !reasons && settings["state"].as_i64() != Some(0)
}

/// Is there a list that can't be read?
fn is_unread(file: &Path) -> bool {
    file.symlink_metadata().is_ok() && read(file).is_none()
}

fn of_chromium(browser: &str, title: &str, profile: &Path, found: &mut Vec<Extension>) {
    let files = ["Secure Preferences", "Preferences"].map(|name| read(&profile.join(name)));
    let mut seen = BTreeSet::new();
    for all in files.iter().flatten().filter_map(|file| file["extensions"]["settings"].as_object()) {
        for (id, settings) in all {
            if !settings.is_object() || settings["state"].as_i64() == Some(2) {
                continue; // it was taken away, and that is only remembered
            }
            let path = settings["path"].as_str().unwrap_or_default();
            let folder = if path.starts_with('/') { path.into() } else { profile.join("Extensions").join(path) };
            let manifest = Some(&settings["manifest"]).filter(|m| m.is_object()).cloned().or_else(|| read(&folder.join("manifest.json")));
            let Some(manifest) = manifest.filter(|m| m["theme"].is_null()) else { continue };
            let Some(from) = came(browser, settings, &manifest).filter(|_| seen.insert(id.clone())) else { continue };
            let name = local(&folder, &manifest, manifest["name"].as_str().unwrap_or(id));
            let mut one = Extension {
                browser: browser.into(),
                profile: title.into(),
                id: printable(id, LONG),
                name: printable(&name, LONG),
                version: printable(manifest["version"].as_str().unwrap_or_default(), LONG),
                on: is_on(settings),
                from,
                unsigned: false,
                everywhere: false,
                sites: vec![],
                rights: BTreeSet::new(),
            };
            let now = &settings["active_permissions"];
            if now.is_object() {
                // what the user has allowed, which can be less than it asks for
                ["api", "explicit_host", "scriptable_host"].iter().for_each(|part| one.may(texts(now.get(part))));
            } else {
                ["permissions", "host_permissions"].iter().for_each(|part| one.may(texts(manifest.get(part))));
                let scripts = manifest["content_scripts"].as_array();
                scripts.into_iter().flatten().for_each(|script| one.may(texts(script.get("matches"))));
            }
            found.push(one);
        }
    }
}

/// The names that the user gave the profiles, by their folder.
fn titles(root: &Path) -> Value {
    read(&root.join("Local State")).and_then(|mut state| state.get_mut("profile")?.get_mut("info_cache").map(Value::take)).unwrap_or_default()
}

// ---------- browsers that are built on Firefox -----------------------------------------------

fn of_mozilla(browser: &str, title: &str, profile: &Path, found: &mut Vec<Extension>) {
    let Some(all) = read(&profile.join("extensions.json")) else { return };
    // rights that were allowed later on
    let later = read(&profile.join("extension-preferences.json")).unwrap_or_default();
    for one in all["addons"].as_array().into_iter().flatten() {
        let text = |name: &str| one[name].as_str().unwrap_or_default();
        let place = text("location");
        if text("type") != "extension"
            || one["hidden"].as_bool() == Some(true)
            || place.starts_with("app-builtin")
            || place.starts_with("app-system-") && place != "app-system-share" && place != "app-system-local"
        {
            continue;
        }
        let id = text("id");
        let from = match place {
            "app-temporary" => From::Folder,
            "app-global" | "app-system-share" | "app-system-local" => From::Program,
            _ if one["foreignInstall"].as_bool() == Some(true) => From::Program,
            _ => {
                let host = |url: &str| url.split("://").nth(1).unwrap_or_default().split('/').next().unwrap_or_default().to_string();
                let from = [text("sourceURI"), one["installTelemetryInfo"]["sourceURL"].as_str().unwrap_or_default()];
                if from.iter().any(|url| STORES.contains(&&host(url)[..])) { From::Store } else { From::Elsewhere }
            }
        };
        let name = one["defaultLocale"]["name"].as_str().unwrap_or(id);
        let mut extension = Extension {
            browser: browser.into(),
            profile: title.into(),
            id: printable(id, LONG),
            name: printable(name, LONG),
            version: printable(text("version"), LONG),
            on: one["active"].as_bool().unwrap_or(false),
            from,
            unsigned: one["signedState"].as_i64().is_some_and(|state| state <= 0),
            everywhere: false,
            sites: vec![],
            rights: BTreeSet::new(),
        };
        for part in ["permissions", "origins"] {
            extension.may(texts(one["userPermissions"].get(part)));
            extension.may(texts(later[id].get(part)));
        }
        found.push(extension);
    }
}

// ---------- all of them -------------------------------------------------------------------------

/// Which browsers were looked at, and what is in them.
#[derive(Default)]
pub struct All {
    pub browsers: usize,
    /// Browsers with a list that couldn't be read, so more than those below can be there.
    pub unread: BTreeSet<String>,
    pub extensions: Vec<Extension>,
}

pub fn all(pc: &Pc) -> All {
    let mut found = All::default();
    for browser in browsers::find_all(pc) {
        let mut done = BTreeSet::new();
        // the same folder can be listed twice, as a link
        let profiles: Vec<&std::path::PathBuf> =
            browser.profiles.iter().filter(|p| done.insert(fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))).collect();
        let is_chromium = |p: &Path| p.join("Preferences").exists();
        let count = profiles.iter().filter(|p| is_chromium(p) || p.join("prefs.js").exists()).count();
        found.browsers += usize::from(count > 0);
        for profile in profiles {
            let own = profile.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if ["Secure Preferences", "Preferences", "extensions.json"].iter().any(|name| is_unread(&profile.join(name))) {
                found.unread.insert(browser.name.clone());
            }
            if is_chromium(profile) {
                let title = profile.parent().map(titles).and_then(|all| Some(all[&own]["name"].as_str()?.to_string())).unwrap_or(own);
                let title = if count > 1 { printable(&title, LONG) } else { String::new() };
                of_chromium(&browser.name, &title, profile, &mut found.extensions);
            } else {
                // "x7k2.default-release"
                let title = own.split_once('.').map_or(&own[..], |(_, name)| name);
                let title = if count > 1 { printable(title, LONG) } else { String::new() };
                of_mozilla(&browser.name, &title, profile, &mut found.extensions);
            }
        }
    }
    found.extensions.sort_by_cached_key(|e| (e.browser.to_lowercase(), e.profile.to_lowercase(), !e.on, e.name.to_lowercase()));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn those_of_chromium_and_its_relatives() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let base = "/home/alex/.config/BraveSoftware/Brave-Browser";
        pc.put(
            &format!("{base}/Local State"),
            json!({"profile": {"info_cache": {"Default": {"name": "Me"}, "Profile 1": {"name": "Work"}}}}).to_string(),
        );
        let settings = json!({"extensions": {"settings": {
            "aaaa": {"path": "aaaa/1.2_0", "location": 1, "from_webstore": true, "active_permissions": {"api": ["storage", "history", "webNavigation", "tabs"], "explicit_host": ["<all_urls>"], "scriptable_host": ["https://a.example/*"]}},
            "bbbb": {"path": "/home/alex/code/mine", "location": 4, "manifest": null, "disable_reasons": [1]},
            "cccc": {"path": "cccc/3_0", "location": 1, "state": 1, "manifest": {"name": "From a file", "version": "3", "permissions": ["cookies", {"fileSystem": ["write"]}, "https://*.shop.example/*", "http://bank.example/"]}},
            "dddd": {"location": 5, "manifest": {"name": "A part of the browser", "version": "1"}},
            "eeee": {"location": 1, "manifest": {"name": "A theme", "version": "1", "theme": {}}},
            "ffff": {"location": 1, "state": 2},
            "gggg": {"location": 7, "from_webstore": true, "state": 0, "manifest": {"name": "By the boss", "version": "2"}},
            "hhhh": {"last": 1}
        }}});
        pc.put(&format!("{base}/Default/Secure Preferences"), settings.to_string());
        pc.put(&format!("{base}/Default/Preferences"), "{\"extensions\": {\"settings\": {\"aaaa\": {\"path\": \"aaaa/1.2_0\"}}}}");
        pc.put(
            &format!("{base}/Default/Extensions/aaaa/1.2_0/manifest.json"),
            "\u{feff}{\"name\": \"__MSG_appName__\", \"version\": \"1.2\", \"default_locale\": \"de\"}",
        );
        pc.put(
            &format!("{base}/Default/Extensions/aaaa/1.2_0/_locales/de/messages.json"),
            json!({"appname": {"message": "Notizen\u{202e}"}}).to_string(),
        );
        pc.put(
            "/home/alex/code/mine/manifest.json",
            json!({"name": "Mine", "version": "0.1", "content_scripts": [{"matches": ["*://*/*"]}]}).to_string(),
        );
        pc.put(&format!("{base}/Profile 1/Preferences"), "{}");
        // the folder of an unpacked one is an outer path
        let text = fs::read_to_string(pc.path(format!("{base}/Default/Secure Preferences"))).unwrap();
        let mine = pc.path("/home/alex/code/mine");
        pc.put(&format!("{base}/Default/Secure Preferences"), text.replace("/home/alex/code/mine", &mine.to_string_lossy()));

        let all = all(&pc);
        assert_eq!(all.browsers, 1);
        let short: Vec<(&str, &str, bool, From)> = all.extensions.iter().map(|e| (&e.name[..], &e.version[..], e.on, e.from)).collect();
        assert_eq!(
            short,
            [
                ("From a file", "3", true, From::Elsewhere),
                ("Notizen", "1.2", true, From::Store),
                ("By the boss", "2", false, From::Program),
                ("Mine", "0.1", false, From::Folder)
            ]
        );
        let [file, notes, _, mine] = &all.extensions[..] else { panic!() };
        assert!(notes.everywhere && notes.sites.is_empty() && !notes.stands_out() && notes.browser == "Brave" && notes.profile == "Me");
        assert_eq!(
            notes.may_words(),
            [
                "Can read and change everything on every website, also what you type there.",
                "Can read your history.",
                "Can see which pages you visit.",
                "Other rights, as the browser calls them: storage."
            ]
        );
        assert!(!file.everywhere && file.stands_out() && file.sites == ["*.shop.example", "bank.example"]);
        assert!(file.may_words()[2].contains("fileSystem"), "{:?}", file.may_words());
        assert!(mine.everywhere && !mine.stands_out(), "it is turned off");
    }

    /// An extension writes the address for its updates itself. The browser knows where it came from.
    #[test]
    fn one_that_only_says_it_is_from_the_store_and_a_list_that_cant_be_read() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let base = "/home/alex/.config/BraveSoftware/Brave-Browser";
        let one = |name: &str, more: Value| {
            let mut one =
                json!({"location": 1, "manifest": {"name": name, "version": "1", "update_url": "https://clients2.google.com/service/update2/crx"}});
            one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            one
        };
        pc.put(&format!("{base}/Local State"), json!({"profile": {"info_cache": {"Default": {"name": "Me"}}}}).to_string());
        let list = json!({"extensions": {"settings": {"a": one("Says so", json!({"from_webstore": false})), "b": one("Older", json!({}))}}});
        pc.put(&format!("{base}/Default/Preferences"), list.to_string());
        let found = all(&pc);
        assert_eq!(
            found.extensions.iter().map(|e| (&e.name[..], e.from)).collect::<Vec<_>>(),
            [("Older", From::Store), ("Says so", From::Elsewhere)]
        );
        assert!(found.unread.is_empty());
        // the store of another browser is none of this one
        for (address, base, from) in [
            ("edge.microsoft.com", ".config/BraveSoftware/Brave-Browser", From::Elsewhere),
            ("edge.microsoft.com", ".config/microsoft-edge", From::Store),
            ("extension-updates.opera.com", ".config/microsoft-edge", From::Elsewhere),
            ("extension-updates.opera.com", ".config/yandex-browser", From::Store), // it has none of its own
        ] {
            let folder = tempfile::tempdir().unwrap();
            let pc = Pc::pretend(folder.path());
            let more = json!({"from_webstore": false, "manifest": {"name": "X", "version": "1", "update_url": format!("https://{address}/x")}});
            pc.put(&format!("/home/alex/{base}/Local State"), json!({"profile": {"info_cache": {"Default": {"name": "Me"}}}}).to_string());
            pc.put(&format!("/home/alex/{base}/Default/Preferences"), json!({"extensions": {"settings": {"a": one("X", more)}}}).to_string());
            assert_eq!(all(&pc).extensions.iter().map(|e| e.from).collect::<Vec<_>>(), [from], "{address} {base}");
        }
        pc.put(&format!("{base}/Default/Preferences"), "{\"extensions\": {");
        let found = all(&pc);
        assert_eq!((found.extensions.len(), found.unread.iter().map(String::as_str).collect::<Vec<_>>()), (0, vec!["Brave"]));
    }

    #[test]
    fn those_of_firefox() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let base = "/home/alex/.mozilla/firefox";
        pc.put(&format!("{base}/profiles.ini"), "[Profile0]\nName=x\nIsRelative=1\nPath=ab12.default-release\n");
        pc.put(&format!("{base}/ab12.default-release/prefs.js"), "");
        let addon = |id: &str, more: Value| {
            let mut one = json!({"id": id, "type": "extension", "location": "app-profile", "active": true, "version": "1", "signedState": 2, "defaultLocale": {"name": id}});
            one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            one
        };
        let list = json!({"addons": [
            addon("blocker", json!({"sourceURI": "https://addons.mozilla.org/firefox/downloads/file/1/x.xpi", "userPermissions": {"permissions": ["webRequest"], "origins": ["<all_urls>"]}})),
            addon("own", json!({"sourceURI": "file:///home/alex/x.xpi", "signedState": 0, "userPermissions": {"permissions": [], "origins": []}})),
            addon("packaged", json!({"location": "app-system-share", "sourceURI": null, "active": false})),
            addon("part", json!({"location": "app-builtin-addons"})),
            addon("part2", json!({"location": "app-system-defaults"})),
            addon("dark", json!({"type": "theme"})),
        ]});
        pc.put(&format!("{base}/ab12.default-release/extensions.json"), list.to_string());
        pc.put(
            &format!("{base}/ab12.default-release/extension-preferences.json"),
            json!({"own": {"permissions": ["downloads"], "origins": ["*://mail.example/*"]}}).to_string(),
        );
        let all = all(&pc).extensions;
        let short: Vec<(&str, bool, From, bool)> = all.iter().map(|e| (&e.name[..], e.on, e.from, e.unsigned)).collect();
        assert_eq!(short, [("blocker", true, From::Store, false), ("own", true, From::Elsewhere, true), ("packaged", false, From::Program, false)]);
        assert!(all[0].everywhere && all[0].profile.is_empty() && all[1].sites == ["mail.example"] && all[1].rights.contains("downloads"));
        assert_eq!(all[2].may_words(), ["It doesn't ask for anything that touches your data."]);
    }

    #[test]
    fn what_every_website_is() {
        for site in ["<all_urls>", "*://*/*", "https://*/*", "http://*/*"] {
            assert!(is_every_site(site), "{site}");
        }
        for site in ["https://*.example.com/*", "https://example.com/*", "file:///*", "tabs", "chrome://favicon/*"] {
            assert!(!is_every_site(site), "{site}");
        }
    }
}
