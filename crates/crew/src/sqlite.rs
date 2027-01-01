// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Databases of other programs, read and changed with the SQLite that is built into the app: that of the system can be missing or old.

use std::ffi::{CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use libsqlite3_sys as ffi;

/// No link anywhere on the way to the file.
const NO_LINKS: i32 = 0x0100_0000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    Read,
    /// Leaves no trace next to the file, but doesn't see what still waits in its -wal file.
    ReadAlone,
    Change,
}

pub struct Database {
    handle: *mut ffi::sqlite3,
    copy: Option<Copied>,
}

/// What SQLite looks at while it reads a copy. The time is in a box of its own, so that it stays at one place in memory.
struct Copied {
    data: Vec<u8>,
    until: Box<Instant>,
}

/// SQLite asks this again and again. Anything but 0 ends the question.
unsafe extern "C" fn too_late(until: *mut std::ffi::c_void) -> i32 {
    // SAFETY: only `Database::copy` hands this over, with the time that lives as long as the handle
    i32::from(Instant::now() > unsafe { *until.cast::<Instant>() })
}

impl Database {
    /// The file must be there, and nothing on the way to it may be a link.
    pub fn open(path: &Path, how: How) -> Result<Database, String> {
        let mut address = String::from("file:");
        for byte in path.as_os_str().as_bytes() {
            match byte {
                b'/' | b'.' | b'-' | b'_' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => address.push(*byte as char),
                _ => address += &format!("%{byte:02X}"),
            }
        }
        let (mode, flags, patience) = match how {
            How::Read => ("?mode=ro", ffi::SQLITE_OPEN_READONLY, 1000),
            How::ReadAlone => ("?immutable=1", ffi::SQLITE_OPEN_READONLY, 1000),
            How::Change => ("?mode=rw", ffi::SQLITE_OPEN_READWRITE, 5000),
        };
        let address = CString::new(address + mode).map_err(|e| e.to_string())?;
        let mut database = Database { handle: null_mut(), copy: None };
        // SAFETY: the text ends with a zero byte, and the handle is closed when `database` is dropped, also after a mistake
        let code = unsafe { ffi::sqlite3_open_v2(address.as_ptr(), &mut database.handle, flags | ffi::SQLITE_OPEN_URI | NO_LINKS, std::ptr::null()) };
        if code != 0 {
            return Err(database.message());
        }
        // SAFETY: the handle is open
        unsafe { ffi::sqlite3_busy_timeout(database.handle, patience) };
        Ok(database)
    }

    /// The content of a database file, in memory and only to read. Opening the file itself could leave files next to it, or get in the way of
    /// the program that it belongs to. No question is answered after the limit. An empty content is a database without tables.
    pub fn copy(mut data: Vec<u8>, limit: Duration) -> Result<Database, String> {
        // says: there is no extra file with changes, which memory can't have
        if let Some(versions) = data.get_mut(18..20) {
            versions.fill(1);
        }
        let mut database = Database { handle: null_mut(), copy: None };
        // SAFETY: the name ends with a zero byte, and the handle is closed when `database` is dropped, also after a mistake
        let code = unsafe { ffi::sqlite3_open_v2(c":memory:".as_ptr(), &mut database.handle, ffi::SQLITE_OPEN_READWRITE, std::ptr::null()) };
        if code != 0 {
            return Err(database.message());
        }
        if data.is_empty() {
            return Ok(database);
        }
        let size = i64::try_from(data.len()).map_err(|e| e.to_string())?;
        let copy = database.copy.insert(Copied { data, until: Box::new(Instant::now() + limit) });
        // SAFETY: the data and the time belong to `database`, don't move in memory, and are let go only after the handle is closed. SQLite neither
        // changes nor frees what is marked as read-only
        let code = unsafe {
            ffi::sqlite3_progress_handler(database.handle, 10_000, Some(too_late), (&raw mut *copy.until).cast());
            ffi::sqlite3_deserialize(database.handle, c"main".as_ptr(), copy.data.as_mut_ptr(), size, size, ffi::SQLITE_DESERIALIZE_READONLY)
        };
        if code == 0 { Ok(database) } else { Err(database.message()) }
    }

    fn message(&self) -> String {
        // SAFETY: SQLite takes any handle here, also none, and the text is copied before anything else happens with it
        unsafe {
            let text = ffi::sqlite3_errmsg(self.handle);
            if text.is_null() { String::new() } else { CStr::from_ptr(text).to_string_lossy().into_owned() }
        }
    }

    /// Runs one statement or several, and gives back the rows of all of them as text.
    pub fn run(&self, statements: &str) -> Result<Vec<Vec<Option<String>>>, String> {
        let text = CString::new(statements).map_err(|e| e.to_string())?;
        let (mut rest, mut rows) = (text.as_ptr(), Vec::new());
        // SAFETY: `rest` always points into `text`, which ends with a zero byte. Each statement is finished before the next one begins, and a
        // text from SQLite is copied before the next step
        unsafe {
            while *rest != 0 {
                let mut statement = null_mut();
                if ffi::sqlite3_prepare_v2(self.handle, rest, -1, &mut statement, &mut rest) != 0 {
                    return Err(self.message());
                }
                if statement.is_null() {
                    continue; // only spaces
                }
                let mut code = ffi::sqlite3_step(statement);
                while code == ffi::SQLITE_ROW {
                    let cell = |n| {
                        let text = ffi::sqlite3_column_text(statement, n);
                        (!text.is_null()).then(|| CStr::from_ptr(text.cast()).to_string_lossy().into_owned())
                    };
                    rows.push((0..ffi::sqlite3_column_count(statement)).map(cell).collect());
                    code = ffi::sqlite3_step(statement);
                }
                let message = if code == ffi::SQLITE_DONE { None } else { Some(self.message()) };
                ffi::sqlite3_finalize(statement);
                if let Some(message) = message {
                    return Err(message);
                }
            }
        }
        Ok(rows)
    }

    /// The number in the only row.
    pub fn number(&self, statement: &str) -> Result<usize, String> {
        let rows = self.run(statement)?;
        rows.first().and_then(|r| r.first()?.as_ref()?.parse().ok()).ok_or_else(|| "no number".into())
    }

    /// Is there such a table, or such a column if it is "table.column"?
    pub fn has(&self, needed: &str) -> Result<bool, String> {
        let (table, column) = needed.split_once('.').map_or((needed, None), |(t, c)| (t, Some(c)));
        let columns = self.run(&format!("PRAGMA table_info(\"{table}\")"))?;
        Ok(columns.iter().any(|row| column.is_none_or(|c| row.get(1).is_some_and(|name| name.as_deref() == Some(c)))))
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        // SAFETY: no statement is left, and nobody else has this handle. This also undoes what wasn't finished
        unsafe { ffi::sqlite3_close(self.handle) };
    }
}

/// Makes a database for a test.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn make(path: &Path, statements: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "").unwrap();
    Database::open(path, How::Change).unwrap().run(statements).unwrap();
}

/// The same as one text: "1,x|2,y".
#[cfg(test)]
pub(crate) fn answer(path: &Path, statement: &str) -> String {
    let word = |column: Option<String>| column.unwrap_or_else(|| "NULL".into());
    let rows = ask(path, statement).into_iter().map(|row| row.into_iter().map(word).collect::<Vec<_>>().join(","));
    rows.collect::<Vec<_>>().join("|")
}

#[cfg(test)]
pub(crate) fn ask(path: &Path, statement: &str) -> Vec<Vec<Option<String>>> {
    Database::open(path, How::Read).unwrap().run(statement).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_changes() {
        let folder = tempfile::tempdir().unwrap();
        let folder = std::fs::canonicalize(folder.path()).unwrap();
        let path = folder.join("odd %41 #?é.db");
        make(&path, "CREATE TABLE a (n INTEGER, word TEXT); INSERT INTO a VALUES (1, 'one'), (2, NULL);");
        for how in [How::Read, How::ReadAlone] {
            let db = Database::open(&path, how).unwrap();
            assert_eq!(db.run("SELECT * FROM a ORDER BY n").unwrap(), [[Some("1".into()), Some("one".into())], [Some("2".into()), None]]);
            assert_eq!(
                (db.number("SELECT count(*) FROM a"), db.has("a"), db.has("b"), db.has("a.word"), db.has("a.x")),
                (Ok(2), Ok(true), Ok(false), Ok(true), Ok(false))
            );
            assert!(db.run("DELETE FROM a").is_err() && db.run("nonsense").is_err());
        }
        std::os::unix::fs::symlink(&path, folder.join("link.db")).unwrap();
        assert!(Database::open(&folder.join("link.db"), How::Change).is_err());
        assert!(Database::open(&folder.join("none.db"), How::Change).is_err() && !folder.join("none.db").exists());
    }

    #[test]
    fn a_copy_in_memory() {
        let folder = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(folder.path()).unwrap().join("a.db");
        make(&path, "PRAGMA journal_mode=WAL; CREATE TABLE a (n); INSERT INTO a VALUES (1);");
        let data = std::fs::read(&path).unwrap();
        let second = Duration::from_secs(1);
        let db = Database::copy(data.clone(), second).unwrap();
        assert_eq!((db.number("SELECT n FROM a"), db.run("DELETE FROM a").is_err()), (Ok(1), true));
        let endless = "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c) SELECT count(*) FROM c";
        let begun = Instant::now();
        assert!(Database::copy(data, Duration::from_millis(50)).unwrap().run(endless).is_err() && begun.elapsed() < second);
        assert_eq!(Database::copy(vec![], second).unwrap().has("a"), Ok(false));
        assert!(Database::copy(vec![b'x'; 5000], second).is_ok_and(|db| db.run("SELECT n FROM a").is_err()));
    }

    #[test]
    fn a_change_that_isnt_finished_is_undone() {
        let folder = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(folder.path()).unwrap().join("a.db");
        make(&path, "CREATE TABLE a (n); INSERT INTO a VALUES (1);");
        assert!(Database::open(&path, How::Change).unwrap().run("BEGIN IMMEDIATE; DELETE FROM a; DELETE FROM b; COMMIT").is_err());
        assert_eq!(ask(&path, "SELECT n FROM a"), [[Some("1".to_string())]]);
    }
}
