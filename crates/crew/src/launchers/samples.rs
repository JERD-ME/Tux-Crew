// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Made-up games of Lutris, Heroic and Bottles for tests, also for those of the window.

use serde_json::json;

use crate::pc::Pc;
use crate::sqlite;

pub const LUTRIS: &str = ".local/share/lutris";
pub const HEROIC: &str = ".config/heroic";
pub const BOTTLES: &str = ".var/app/com.usebottles.bottles/data/bottles";

pub fn lutris(pc: &Pc) {
    let own = |rest: &str| format!("{}/{LUTRIS}/{rest}", pc.shown(&pc.home).display());
    let prefix = pc.shown(&pc.home).join("Games/lake");
    pc.put(&own("games/red-lake-1.yml"), format!("game:\n  args: -windowed\n  exe: {0}/drive_c/lake.exe\n  prefix: {0}\nsystem:\n  env:\n    LANG: C\n    NOTE: two words\nwine:\n  version: wine-ge-8-26-x86_64\n", prefix.display()));
    pc.put(&own("games/small-boat-2.yml"), "game:\n  exe: /home/alex/Games/boat/run.sh\nsystem: {}\n");
    pc.put(&own("lutris.conf"), "[lutris]\nmigration_version = 21\n");
    pc.put("/usr/share/umu/umu-run", "x");
    pc.put(&own("system.yml"), "system:\n  gamemode: true\n");
    pc.put(&own("runners/wine.yml"), "wine:\n  dxvk: true\n");
    pc.put(&own("runners/wine/wine-ge-8-26-x86_64/bin/wine"), "x");
    pc.put(&own("runners/wine/broken/readme"), "x");
    let database = pc.home.join(LUTRIS).join("pga.db");
    let _ = std::fs::remove_file(&database);
    sqlite::make(
        &database,
        "CREATE TABLE games (id INTEGER PRIMARY KEY, name TEXT, slug TEXT, runner TEXT, configpath TEXT, installed INTEGER, directory TEXT);
         INSERT INTO games VALUES (1, 'Red Lake', 'red-lake', 'wine', 'red-lake-1', 1, '/home/alex/Games/lake'),
         (2, 'Small Boat', 'small-boat', 'linux', 'small-boat-2', 1, '/home/alex/Downloads'), (3, 'Gone', 'gone', 'wine', 'gone-3', 0, '/home/alex/Games/gone'),
         (4, 'Not Set Up', 'not', 'wine', NULL, 1, NULL), (5, 'Odd', 'odd', 'wine', '../../odd', 1, 'odd');",
    );
}

pub fn heroic(pc: &Pc) {
    let own = |rest: &str| format!("{}/{HEROIC}/{rest}", pc.shown(&pc.home).display());
    let put = |rest: &str, value: serde_json::Value| pc.put(&own(rest), serde_json::to_string_pretty(&value).unwrap());
    let game = |id: &str, name: &str| json!({"app_name": id, "title": name, "is_installed": true, "install": {"platform": "windows"}});
    put("store_cache/legendary_library.json", json!({"library": [game("Quail", "Quiet Hills"), game("Heron", "Not Here")]}));
    put(
        "legendaryConfig/legendary/installed.json",
        json!({"Quail": {"app_name": "Quail", "platform": "Windows", "install_path": "/mnt/games/Quail", "install_size": 5_000_000_000_u64}}),
    );
    put("store_cache/gog_library.json", json!({"games": [game("1207", "Old Mill"), game("1208", "Extra Songs")]}));
    put(
        "gog_store/installed.json",
        json!({"installed": [{"appName": "1207", "platform": "linux", "install_size": "1.2 GiB"}, {"appName": "1208", "platform": "windows", "is_dlc": true}]}),
    );
    put(
        "sideload_apps/library.json",
        json!({"games": [{"app_name": "side1", "title": "Own Game", "is_installed": true, "install": {"platform": "Windows"}}, {"app_name": "side2", "title": "Away", "is_installed": false}]}),
    );
    put(
        "config.json",
        json!({"defaultSettings": {"winePrefix": "~/Games/Heroic/Prefixes/default", "useGameMode": false, "enviromentOptions": [], "wrapperOptions": [], "wineVersion": {"bin": "/usr/bin/wine", "name": "Wine Default - 11.0", "type": "wine"}}, "version": "v0"}),
    );
    let quail = json!({"winePrefix": "/home/alex/Games/Heroic/Prefixes/Quail", "launcherArgs": "-nosplash", "enviromentOptions": [{"key": "PROTON_LOG", "value": "1"}],
        "wrapperOptions": [{"exe": "nice", "args": "-n 5"}], "wineVersion": {"bin": "/old/proton", "name": "GE-Proton9-20", "type": "proton"}, "language": "en"});
    put("GamesConfig/Quail.json", json!({"Quail": quail, "version": "v0", "explicit": true}));
    pc.put(&own("tools/proton/GE-Proton10-4/proton"), "x");
    pc.put(&own("tools/proton/GE-Proton9-20/proton"), "x");
    pc.put(&own("tools/wine/Wine-GE-8-26/bin/wine"), "x");
    pc.put(&own("tools/wine/Wine-GE-8-26/bin/wineserver"), "x");
    pc.put(&own("tools/wine/Wine-GE-8-26/lib/x"), "x");
}

pub fn bottles(pc: &Pc) {
    let own = |rest: &str| format!("{}/{BOTTLES}/{rest}", pc.shown(&pc.home).display());
    pc.put(
        &own("bottles/Games/bottle.yml"),
        "Arch: win64\nExternal_Programs:\n    11-aa:\n        arguments: ''\n        executable: tower.exe\n        id: 11-aa\n        name: 'Tower: One'\n        path: /x/tower.exe\n    22-bb:\n        arguments: -dx11\n        executable: field.exe\n        gamemode: true\n        name: Field\n    33-cc:\n        name: Old\n        removed: true\nName: My Games\nParameters:\n    dxvk: true\n    gamemode: false\n    mangohud: false\nRunner: soda-9.0-1\nWindows: win10\n",
    );
    pc.put(&own("bottles/Empty/bottle.yml"), "Name: Empty\nExternal_Programs: {}\n");
    pc.put(&own("runners/soda-9.0-1/bin/wine"), "x");
    pc.put(&own("runners/GE-Proton10-4/proton"), "x");
}
