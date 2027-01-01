// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a program would show on the screen of a terminal of the kind VT100. Some only draw there, and never print a line that could be passed on.

use std::io::Read;

pub const WIDE: usize = 80;
pub const HIGH: usize = 24;

pub struct Board {
    cells: [[u8; WIDE]; HIGH],
    row: usize,
    column: usize,
    /// The start of a command that hasn't come to its end yet.
    open: Vec<u8>,
}

impl Board {
    pub fn new() -> Board {
        Board { cells: [[b' '; WIDE]; HIGH], row: 0, column: 0, open: vec![] }
    }

    pub fn lines(&self) -> impl Iterator<Item = String> + '_ {
        // the names of files on it can have any letter, but nothing that matters here has another one than those of English
        self.cells.iter().map(|row| String::from_utf8_lossy(row).split_whitespace().collect::<Vec<_>>().join(" "))
    }

    /// The first line with this in it.
    pub fn find(&self, text: &str) -> Option<String> {
        self.lines().find(|line| line.contains(text))
    }

    fn down(&mut self) {
        if self.row + 1 < HIGH {
            self.row += 1;
        } else {
            self.cells.rotate_left(1);
            self.cells[HIGH - 1] = [b' '; WIDE];
        }
    }

    fn put(&mut self, byte: u8) {
        if self.column == WIDE {
            self.column = 0;
            self.down();
        }
        self.cells[self.row][self.column] = byte;
        self.column += 1;
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        for byte in bytes {
            if !self.open.is_empty() {
                self.open.push(*byte);
                self.command();
                continue;
            }
            match byte {
                0x1b => self.open.push(*byte),
                b'\r' => self.column = 0,
                b'\n' => {
                    self.column = 0; // a terminal does that, too, with what a program sends to it
                    self.down();
                }
                8 => self.column = self.column.saturating_sub(1),
                b' '..=b'~' => self.put(*byte),
                0x80.. => self.put(b'?'),
                _ => {}
            }
        }
    }

    /// Does what the open command says, if it is whole now.
    fn command(&mut self) {
        const LONGEST: usize = 40;
        let (words, last) = match self.open[1..] {
            [b'[', ref words @ .., last] if (0x40..0x7f).contains(&last) => (String::from_utf8_lossy(words).into_owned(), last),
            [b'[' | b'(' | b')'] => return,
            [b'[', ..] if self.open.len() < LONGEST => return,
            _ => return self.open.clear(), // about letters and keys
        };
        self.open.clear();
        let number = |n: usize| words.split(';').nth(n).and_then(|word| word.parse::<usize>().ok());
        let steps = number(0).unwrap_or(1).max(1);
        let place = |n: usize, most: usize| number(n).unwrap_or(1).clamp(1, most) - 1;
        let (row, column) = (self.row, self.column.min(WIDE - 1));
        match last {
            b'A' => self.row = row.saturating_sub(steps),
            b'B' => self.row = (row + steps).min(HIGH - 1),
            b'C' => self.column = (column + steps).min(WIDE - 1),
            b'D' => self.column = column.saturating_sub(steps),
            b'H' | b'f' => (self.row, self.column) = (place(0, HIGH), place(1, WIDE)),
            b'J' | b'K' => {
                let all = number(0).unwrap_or(0);
                let place = row * WIDE + column;
                let line = row * WIDE..(row + 1) * WIDE;
                let within = if last == b'J' { 0..HIGH * WIDE } else { line };
                let gone = match all {
                    0 => place..within.end,
                    1 => within.start..place + 1,
                    _ => within,
                };
                gone.for_each(|n| self.cells[n / WIDE][n % WIDE] = b' ');
            }
            _ => {} // about colors, or about how the terminal works
        }
    }
}

/// Reads until the program closes its end.
pub fn follow(mut from: impl Read, board: &std::sync::Mutex<Board>) {
    let mut piece = [0; 4096];
    loop {
        match from.read(&mut piece) {
            Ok(0) => return,
            Ok(n) => board.lock().unwrap_or_else(|e| e.into_inner()).feed(&piece[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(board: &Board) -> Vec<String> {
        board.lines().filter(|line| !line.is_empty()).collect()
    }

    /// What PhotoRec 7.2 sends, a little shortened.
    #[test]
    fn a_program_that_only_draws() {
        let mut board = Board::new();
        let text = "PhotoRec 7.2\n\x1b(B\x1b)0\x1b[1;24r\x1b[m\x0f\x1b[?7h\x1b[?1h\x1b=\x1b[H\x1b[JPhotoRec 7.2, Data Recovery Utility\r\x1b[5BPass 1 - Reading \
                    sector    5439488/12582912, 0 files found\r\x1b[1BElapsed time 0h00m03s - Estimated time to completion 0h00m03\x1b[6;28H9176310";
        // it can be cut anywhere
        text.as_bytes().chunks(3).for_each(|piece| board.feed(piece));
        assert_eq!(board.find("Pass ").unwrap(), "Pass 1 - Reading sector 9176310/12582912, 0 files found");
        assert_eq!(lines(&board).len(), 3);
        board.feed(b"\r\x1b[1B\x1b[H\x1b[J\x1b[24;1H\r\x1b[?1l\x1b>syntax error\nx");
        assert_eq!(lines(&board), ["syntax error", "x"]);
    }

    #[test]
    fn nothing_it_gets_can_lead_out_of_it() {
        let mut board = Board::new();
        board.feed("\x1b[99;99Hab\x1b[900Bc\x1b[0;0Hd\x1b[5De\x1b[99A\x1b[2;3Hxyz\x1b[2D\x1b[Kö\x1b[1K\x1b[99999999999999999999Cq".as_bytes());
        board.feed(&[0x1b, b'[']);
        board.feed(&[b'1'; 100]);
        for n in 0..=255u8 {
            board.feed(&[n, 0x1b, n, b'[', n, b';', n, b'H', 0x1b, b'[', b'9', n]);
        }
        board.feed(&vec![b'x'; WIDE * (HIGH + 1) + 1]);
        assert_eq!(board.lines().filter(|line| line.len() == WIDE).count(), HIGH - 1);
    }
}
