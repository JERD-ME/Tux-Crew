// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The licenses of every library that is inside the app and its helper, as they came with its source.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::{Result, root};

/// What stands between two texts, and between the title of a text and the text itself. The app reads it like this.
const TEXT: char = '\x1e';
const TITLE: char = '\x1f';
const NAMES: [&str; 7] = ["license", "licence", "copying", "copyright", "notice", "unlicense", "patents"];

struct Library {
    name: String,
    version: String,
    license: String,
    /// Whom the source names.
    people: Vec<String>,
    page: String,
    folder: PathBuf,
}

/// All libraries of the two programs for this target, without those that only help to build or test them.
fn libraries(target: &str) -> Result<Vec<Library>> {
    let mut command = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    command.current_dir(root()).args(["metadata", "--format-version", "1", "--locked", "--filter-platform", target]);
    let told: Value = serde_json::from_slice(&command.output()?.stdout)?;
    let word = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let nodes: BTreeMap<String, Value> = list(&told["resolve"]["nodes"]).into_iter().map(|node| (word(&node["id"]), node)).collect();
    let packages: BTreeMap<String, Value> = list(&told["packages"]).into_iter().map(|p| (word(&p["id"]), p)).collect();
    let is_ours = |id: &str| packages.get(id).is_some_and(|p| p["source"].is_null());
    let ours = packages.iter().filter(|(id, p)| is_ours(id) && ["tux-crew", "crew-helper"].contains(&word(&p["name"]).as_str()));
    let mut open: Vec<String> = ours.map(|(id, _)| id.clone()).collect();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    while let Some(id) = open.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for dep in nodes.get(&id).map(|node| list(&node["deps"])).unwrap_or_default() {
            if list(&dep["dep_kinds"]).iter().any(|kind| kind["kind"].is_null()) {
                open.push(word(&dep["pkg"]));
            }
        }
    }
    let found = seen.iter().filter(|id| !is_ours(id)).filter_map(|id| packages.get(id)).map(|p| Library {
        name: word(&p["name"]),
        version: word(&p["version"]),
        license: word(&p["license"]),
        people: list(&p["authors"]).iter().map(|one| word(one).split(" <").next().unwrap_or_default().to_string()).collect(),
        page: word(&p["repository"]),
        folder: Path::new(&word(&p["manifest_path"])).parent().map(Path::to_path_buf).unwrap_or_default(),
    });
    let mut found: Vec<Library> = found.collect();
    found.sort_by_key(|l| (l.name.to_lowercase(), l.version.clone()));
    if found.len() < 50 { Err("cargo named hardly any library".into()) } else { Ok(found) }
}

/// "LICENSE-MIT", "MIT-LICENSE" and "third_party_licenses.txt", in small letters.
fn is_notice(name: &str) -> bool {
    name.split(['-', '_', '.']).any(|part| NAMES.iter().any(|n| part.starts_with(n)))
}

fn texts_of(folder: &Path) -> Result<Vec<String>> {
    let mut files: Vec<PathBuf> = vec![];
    for one in fs::read_dir(folder)? {
        let path = one?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if !is_notice(&name) || [".rs", ".toml"].iter().any(|end| name.ends_with(end)) {
            continue;
        }
        if path.is_dir() { files.extend(fs::read_dir(&path)?.flatten().map(|f| f.path()).filter(|p| p.is_file())) } else { files.push(path) }
    }
    files.sort();
    files.iter().map(|file| Ok(String::from_utf8_lossy(&fs::read(file)?).replace("\r\n", "\n").trim_matches('\n').to_string())).collect()
}

/// The notices for Rust's own library, which every program in Rust has inside. They come with the compiler, as a web page.
fn of_rust() -> Result<String> {
    let folder = String::from_utf8(Command::new("rustc").current_dir(root()).args(["--print", "sysroot"]).output()?.stdout)?;
    let page = Path::new(folder.trim()).join("share/doc/rust/COPYRIGHT-library.html");
    let page = fs::read_to_string(&page).map_err(|e| format!("{}: {e}", page.display()))?;
    let text = plain(&page);
    if text.contains("The Rust Project Developers") { Ok(text) } else { Err("The notices of Rust look different now".into()) }
}

/// The text of a simple web page.
fn plain(page: &str) -> String {
    let (mut text, mut inside) = (String::new(), false);
    for c in page.split_once("<body>").map_or(page, |(_, body)| body).chars() {
        match c {
            '<' => inside = true,
            '>' if inside => inside = false,
            _ if !inside => text.push(c),
            _ => {}
        }
    }
    for (code, sign) in [("&lt;", "<"), ("&#60;", "<"), ("&gt;", ">"), ("&#62;", ">"), ("&#34;", "\""), ("&#39;", "'"), ("&amp;", "&")] {
        text = text.replace(code, sign);
    }
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    lines.dedup_by(|a, b| a.is_empty() && b.is_empty());
    lines.join("\n").trim_matches('\n').to_string()
}

/// One text for each license, with the names of the libraries that it stands for. The first one lists all libraries.
pub fn collect(target: &str) -> Result<String> {
    let all = libraries(target)?;
    let mut lines = vec![format!("{} libraries are inside this app. The license of each one is among the texts below this one.\n", all.len())];
    let mut texts: Vec<(String, Vec<String>)> = vec![];
    let mut without = vec![];
    for library in &all {
        let own = format!("{} {}", library.name, library.version);
        lines.push(format!("{own}\n  {}\n  {}", library.license, library.page));
        let found = texts_of(&library.folder)?;
        if found.is_empty() {
            if !library.license.contains("Apache-2.0") {
                return Err(format!("{own} has no text of its license ({})", library.license).into());
            }
            without.push(format!("{own}, by {}", library.people.join(", ")));
        }
        for text in found {
            // the same license is often only broken into other lines
            let plain = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
            match texts.iter_mut().find(|(known, _)| plain(known) == plain(&text)) {
                Some((_, names)) if names.contains(&own) => {}
                Some((_, names)) => names.push(own.clone()),
                None => texts.push((text, vec![own.clone()])),
            }
        }
    }
    if !without.is_empty() {
        let words = |text: &str| text.contains("Apache License") && text.contains("Version 2.0, January 2004") && text.contains("END OF TERMS");
        if !texts.iter().any(|(text, _)| words(text)) {
            return Err("The text of the Apache License isn't there".into());
        }
        lines.push(format!(
            "\nThese came without a text of their own. They are used here under the Apache License, Version 2.0, whose text is below:\n  {}",
            without.join("\n  ")
        ));
    }
    let mut out = format!("Libraries{TITLE}{}", lines.join("\n"));
    out += &format!("{TEXT}Rust{TITLE}{}", of_rust()?);
    texts.sort_by_key(|(_, names)| std::cmp::Reverse(names.len()));
    for (text, names) in texts {
        let more = names.len() - 1;
        let title = if more == 0 { names[0].clone() } else { format!("{} and {more} more", names[0]) };
        out += &format!("{TEXT}{title}{TITLE}For: {}\n\n{text}", names.join(", "));
    }
    Ok(out)
}

/// The same for people who read the file itself, with what the app shows from files of its own.
pub fn as_text(all: &str) -> Result<String> {
    let more = [
        ("The DejaVu fonts (Bitstream-Vera)", "fonts/DejaVu.txt"),
        ("musl, in the admin helper (MIT)", "licenses/musl.txt"),
        ("Zig, small parts of its library (MIT)", "licenses/zig.txt"),
        ("LLVM libunwind (Apache-2.0 WITH LLVM-exception)", "licenses/llvm.txt"),
    ];
    let mut all = all.to_string();
    for (title, file) in more {
        all += &format!("{TEXT}{title}{TITLE}{}", fs::read_to_string(root().join("crates/tux-crew").join(file))?);
    }
    Ok(all.replace(TEXT, &format!("\n\n{}\n\n", "=".repeat(80))).replace(TITLE, "\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_by_their_file_names() {
        for name in ["license", "license-mit", "mit-license", "apache-license", "license.txt", "copying"] {
            assert!(is_notice(name), "{name}");
        }
        assert!(!is_notice("cargo.toml") && !is_notice("readme.md"));
    }

    #[test]
    fn a_web_page_as_text() {
        let page = "<html><head><style>x</style></head><body><h1>Of A &amp; B</h1>\n\n\n<pre>&lt;a@b&gt; &amp;lt;</pre>\n</body></html>";
        assert_eq!(plain(page), "Of A & B\n\n<a@b> &lt;");
    }

    #[test]
    fn the_file_for_people_has_all() {
        let all = as_text(&format!("Libraries{TITLE}x 1{TEXT}x 1{TITLE}For: x 1")).unwrap();
        for words in ["Libraries\n\nx 1", "Bitstream Vera Fonts Copyright", "musl", "Zig contributors", "LLVM Exceptions"] {
            assert!(all.contains(words), "{words}");
        }
    }
}
